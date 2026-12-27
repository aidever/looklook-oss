//! 个人通知（纯单向 Webhook + 本地提醒缓冲）。
//!
//! 飞书企业应用、群绑定、长连接回调与团队协作通知已整体上云至 `looklook-server/channel/`；
//! 客户端本地只保留纯个人单向通知渠道（企业微信 / 钉钉 / 飞书自定义 Webhook / Server酱 / PushPlus / Bark / ntfy），
//! 配置保存在本机 `notify` 集合，不跨设备同步，也不含任何团队/群绑定逻辑。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::LocalError;
use crate::gateway::App;
use crate::push::{self, Attn, Hook, Info, Line, Msg};
use crate::settings_sync;

pub const COLLECTION: &str = "notify";

/// 进入“等你处理”多久还没处理才发。
const ATTN_DELAY_MS: i64 = 10_000;
/// 一轮至少跑了这么久，做完才发。
const DONE_MIN_MS: i64 = 30_000;
/// 每分钟最多发几条，超出合并。
const PER_MINUTE: usize = 20;
const LOCAL_KEY: &str = "notify.local";
const MAX_LOCAL_NOTICES: usize = 64;

/// 本地提醒（例如 AI 交还浏览器控制权或安全告警时写给前端气泡）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalNotice {
    pub title: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub at: i64,
}

/// 通知规则（`notify/rules`，只在本机）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub done: bool,
    pub failed: bool,
    pub actions: bool,
    pub content: bool,
    pub muted: Vec<String>,
    pub lang: String,
    pub quiet: Option<Quiet>,
    pub done_batch: u32,
    pub stall_min: u32,
    pub fg_quiet: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            done: true,
            failed: true,
            actions: false,
            content: true,
            muted: vec![],
            lang: "zh-CN".into(),
            quiet: None,
            done_batch: 0,
            stall_min: 20,
            fg_quiet: true,
        }
    }
}

/// 勿扰时段：`HH:MM`，支持跨午夜（例如 `23:00`–`08:00`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quiet {
    pub start: String,
    pub end: String,
}

impl Quiet {
    fn minutes(s: &str) -> Option<u32> {
        let (h, m) = s.trim().split_once(':')?;
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    }

    pub fn valid(&self) -> bool {
        matches!((Self::minutes(&self.start), Self::minutes(&self.end)), (Some(a), Some(b)) if a != b)
    }

    pub fn contains(&self, minute: u32) -> bool {
        let (Some(a), Some(b)) = (Self::minutes(&self.start), Self::minutes(&self.end)) else { return false };
        if a == b {
            return false;
        }
        if a < b { (a..b).contains(&minute) } else { minute >= a || minute < b }
    }
}

fn quiet_now(rules: &Rules) -> bool {
    let (_, _, _, h, m, _) = crate::util::local_now();
    rules.quiet.as_ref().is_some_and(|q| q.contains(h * 60 + m))
}

pub fn load_rules(store: &crate::store::Store) -> Rules {
    settings_sync::values(store, COLLECTION)
        .ok()
        .and_then(|mut m| m.remove("rules"))
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

pub(crate) fn save(app: &App, id: &str, v: Option<Value>) -> Result<(), LocalError> {
    settings_sync::write_local(&app.store, app.account.clock.now_ms(), COLLECTION, &[(id, v)])?;
    Ok(())
}

pub fn save_rules(app: &App, r: &Rules) -> Result<(), LocalError> {
    save(app, "rules", Some(serde_json::to_value(r).unwrap_or_default()))
}

pub fn load_hooks(store: &crate::store::Store) -> Vec<Hook> {
    let v = settings_sync::values(store, COLLECTION).ok().and_then(|mut m| m.remove("hooks"));
    v.and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|h| serde_json::from_value::<Hook>(h).ok())
        .filter(|h| h.validate().is_ok())
        .collect()
}

pub fn save_hooks(app: &App, hooks: &[Hook]) -> Result<(), LocalError> {
    save(app, "hooks", (!hooks.is_empty()).then(|| serde_json::to_value(hooks).unwrap_or_default()))
}

/// 清理升级前从别的电脑同步过来的通知记录，只留本机配置。
pub fn localize(app: &App) -> bool {
    let store = &app.store;
    if store.get::<bool>(LOCAL_KEY).ok().flatten() == Some(true) {
        return true;
    }
    let (Ok(recs), Ok(me)) = (settings_sync::records(store, COLLECTION), settings_sync::node_id(store)) else { return false };
    let drop: Vec<String> = recs
        .iter()
        .filter(|r| r.deleted || r.id == "feishu" || r.origin != me)
        .map(|r| r.id.clone())
        .collect();
    if !drop.is_empty() && settings_sync::drop_local(store, COLLECTION, &drop).is_err() {
        return false;
    }
    store.set(LOCAL_KEY, &true).is_ok()
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub connected: bool,
    pub sent: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HookStatus {
    pub ok: Option<bool>,
    pub last_error: Option<String>,
}

#[derive(Default)]
struct State {
    sent_attn: HashMap<String, String>,
    seen_end: HashMap<String, i64>,
    stalled: HashMap<String, i64>,
    quiet_lines: Vec<Line>,
    batch_lines: Vec<Line>,
    batch_since: Option<Instant>,
    was_quiet: bool,
    minute: VecDeque<Instant>,
    dropped: usize,
    last_error: Option<String>,
    hook_status: HashMap<String, HookStatus>,
    notices: VecDeque<LocalNotice>,
}

#[derive(Default)]
pub struct Notifier {
    http: reqwest::Client,
    state: Mutex<State>,
    sent: AtomicUsize,
    fg_at: AtomicI64,
}

impl Notifier {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            http: reqwest::Client::new(),
            state: Mutex::default(),
            sent: AtomicUsize::new(0),
            fg_at: AtomicI64::new(0),
        })
    }

    pub fn foreground(&self) {
        self.fg_at.store(crate::util::system_ms(), Ordering::Relaxed);
    }

    fn is_foreground(&self) -> bool {
        let last = self.fg_at.load(Ordering::Relaxed);
        last > 0 && crate::util::system_ms() - last < 90_000
    }

    pub fn reset(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.last_error = None;
    }

    pub fn status(&self) -> Status {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Status { connected: false, sent: self.sent.load(Ordering::Relaxed), last_error: st.last_error.clone() }
    }

    pub fn hook_status(&self, id: &str) -> HookStatus {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).hook_status.get(id).cloned().unwrap_or_default()
    }

    pub fn push_local_notice(&self, notice: LocalNotice) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.notices.len() >= MAX_LOCAL_NOTICES {
            st.notices.pop_front();
        }
        st.notices.push_back(notice);
    }

    pub fn local_notices(&self) -> Vec<LocalNotice> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).notices.iter().cloned().collect()
    }

    /// 重要安全事件通知本机主人：写入本地提醒并异步广播到已配置的个人 Webhook。
    pub fn alert_owner(&self, app: &App, zh_title: &str, en_title: &str, zh_body: &str, en_body: &str) {
        let rules = load_rules(&app.store);
        let en = rules.lang.starts_with("en");
        let title = if en { en_title } else { zh_title }.to_string();
        let body = if en { en_body } else { zh_body }.to_string();
        self.push_local_notice(LocalNotice {
            title: title.clone(),
            message: body.clone(),
            url: None,
            at: crate::util::system_ms(),
        });
        let hooks = load_hooks(&app.store);
        if hooks.is_empty() {
            return;
        }
        let me = app.notify.clone();
        let msg = Msg { title, lines: vec![body], url: base_url(app), link: if en { "Open Looklook" } else { "打开看看" }.into() };
        tokio::spawn(async move {
            me.send_hooks(&hooks, &msg).await;
        });
    }

    /// 测试一条个人通知渠道。
    pub async fn test_hook(&self, app: &App, id: &str) -> Result<(), LocalError> {
        let hooks = load_hooks(&app.store);
        let hook = hooks.into_iter().find(|h| h.id == id).ok_or_else(LocalError::not_found)?;
        let en = load_rules(&app.store).lang.starts_with("en");
        let url = base_url(app);
        let mut msg = push::test(en, &url);
        if app.account.session().is_none() {
            let reg = format!("{}/register", app.account.platform().base);
            msg = push::remote_hint(msg, en, &reg);
        }
        let res = push::send(&self.http, &hook, &msg).await;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match res {
            Ok(()) => {
                st.hook_status.insert(hook.id, HookStatus { ok: Some(true), last_error: None });
                Ok(())
            }
            Err(e) => {
                let detail = e.to_string();
                st.hook_status.insert(hook.id, HookStatus { ok: Some(false), last_error: Some(detail.clone()) });
                Err(LocalError::new("NOTIFY_HOOK_FAILED").with("msg", detail))
            }
        }
    }

    async fn send_hooks(&self, hooks: &[Hook], msg: &Msg) {
        if !self.take_budget() {
            return;
        }
        for h in hooks {
            match push::send(&self.http, h, msg).await {
                Ok(()) => {
                    self.sent.fetch_add(1, Ordering::Relaxed);
                    self.state.lock().unwrap_or_else(|e| e.into_inner()).hook_status.insert(
                        h.id.clone(),
                        HookStatus { ok: Some(true), last_error: None },
                    );
                }
                Err(e) => {
                    let err = e.to_string();
                    tracing::debug!(hook = %h.id, error = %err, "个人通知发送失败");
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.last_error = Some(err.clone());
                    st.hook_status.insert(h.id.clone(), HookStatus { ok: Some(false), last_error: Some(err) });
                }
            }
        }
    }

    fn take_budget(&self) -> bool {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while st.minute.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60)) {
            st.minute.pop_front();
        }
        if st.minute.len() >= PER_MINUTE {
            st.dropped += 1;
            return false;
        }
        st.minute.push_back(now);
        true
    }

    /// 后台轮询循环：每 2 秒检查会话状态，按规则通过已配置的个人 Webhook 发送提醒。
    pub async fn run(self: Arc<Self>, app: App, shutdown: CancellationToken) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut localized = false;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = tick.tick() => {}
            }
            if !localized {
                localized = localize(&app);
            }
            let hooks = load_hooks(&app.store);
            if hooks.is_empty() {
                continue;
            }
            self.poll_once(&app, &hooks).await;
        }
    }

    async fn poll_once(&self, app: &App, hooks: &[Hook]) {
        let rules = load_rules(&app.store);
        let en = rules.lang.starts_with("en");
        let quiet = quiet_now(&rules);
        let fg = rules.fg_quiet && self.is_foreground();
        let now = crate::util::system_ms();
        let device = crate::settings::Settings::load(&app.store).device_name();
        let root_url = base_url(app);

        // 勿扰时段刚结束：发一条汇总
        let flush_quiet = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let out = if st.was_quiet && !quiet && !st.quiet_lines.is_empty() {
                std::mem::take(&mut st.quiet_lines)
            } else {
                vec![]
            };
            st.was_quiet = quiet;
            out
        };
        if !flush_quiet.is_empty() {
            let msg = push::summary(en, true, &flush_quiet, rules.content, &root_url);
            self.send_hooks(hooks, &msg).await;
        }

        // 合并发送窗口到了
        if rules.done_batch > 0 && !quiet {
            let flush_batch = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let due = st.batch_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(u64::from(rules.done_batch) * 60));
                if due && !st.batch_lines.is_empty() {
                    st.batch_since = None;
                    std::mem::take(&mut st.batch_lines)
                } else {
                    vec![]
                }
            };
            if !flush_batch.is_empty() {
                let msg = push::summary(en, false, &flush_batch, rules.content, &root_url);
                self.send_hooks(hooks, &msg).await;
            }
        }

        let rows = app.store.instances().unwrap_or_default();
        for row in rows {
            if row.archived_at.is_some() || rules.muted.iter().any(|m| m == &row.workdir) {
                continue;
            }
            let Some(brief) = app.chat.brief(&row.id) else { continue };
            let agent = match row.launch.as_str() {
                "codex" => "Codex",
                "agy" => "Antigravity",
                _ => "Claude",
            };
            let project = std::path::Path::new(&row.workdir).file_name().and_then(|s| s.to_str()).unwrap_or(&row.workdir);
            let url = format!("{root_url}/s/{}", row.id);
            let info = Info {
                en,
                agent,
                title: &row.name,
                project,
                device: &device,
                url: &url,
                content: rules.content,
                actions: false,
            };

            // 1. 等你处理
            if brief["board"] == "attn" && !fg && !quiet {
                let a = &brief["attn"];
                let key = match a["pending_id"].as_u64() {
                    Some(id) => format!("p{id}"),
                    None => format!("{}:{}", a["kind"].as_str().unwrap_or("tui"), a["title"].as_str().unwrap_or_default().chars().take(60).collect::<String>()),
                };
                let since = brief["since"].as_i64().unwrap_or(now);
                if now - since >= ATTN_DELAY_MS && brief["watched"] != true {
                    let should_send = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.sent_attn.get(&row.id).map(String::as_str) != Some(key.as_str()) {
                            st.sent_attn.insert(row.id.clone(), key);
                            true
                        } else {
                            false
                        }
                    };
                    if should_send {
                        let opts: Vec<String> = a["options"].as_array().map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                        let attn = Attn {
                            kind: a["kind"].as_str().unwrap_or("dialog"),
                            tool: a["tool"].as_str().unwrap_or(""),
                            detail: a["detail"].as_str().or_else(|| a["title"].as_str()).unwrap_or(""),
                            options: &opts,
                            limit_wait: None,
                        };
                        let msg = push::attn(&info, &attn);
                        self.send_hooks(hooks, &msg).await;
                    }
                }
            } else {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).sent_attn.remove(&row.id);
            }

            // 2. 一轮结束（完成或出错）
            let ended_at = brief["ended_at"].as_i64().unwrap_or(0);
            if ended_at > 0 && !fg {
                let first_or_new = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    match st.seen_end.get(&row.id).copied() {
                        None => {
                            st.seen_end.insert(row.id.clone(), ended_at);
                            false
                        }
                        Some(prev) if ended_at > prev => {
                            st.seen_end.insert(row.id.clone(), ended_at);
                            true
                        }
                        _ => false,
                    }
                };
                if first_or_new {
                    let failed = brief["board"] == "failed";
                    let took = brief["took_ms"].as_i64().unwrap_or(0);
                    let text = brief["summary"].as_str().unwrap_or("");
                    if (failed && rules.failed) || (!failed && rules.done && took >= DONE_MIN_MS) {
                        let line = Line {
                            agent: agent.into(),
                            title: row.name.clone(),
                            project: project.into(),
                            device: device.clone(),
                            failed,
                            text: text.into(),
                        };
                        if quiet {
                            self.state.lock().unwrap_or_else(|e| e.into_inner()).quiet_lines.push(line);
                        } else if !failed && rules.done_batch > 0 {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.batch_since.get_or_insert_with(Instant::now);
                            st.batch_lines.push(line);
                        } else {
                            let msg = push::ended(&info, failed, text, took);
                            self.send_hooks(hooks, &msg).await;
                        }
                    }
                }
            }

            // 3. 卡住提醒
            if rules.stall_min > 0 && brief["board"] == "working" && !fg && !quiet {
                let active_at = brief["active_at"].as_i64().unwrap_or(now);
                if now - active_at >= i64::from(rules.stall_min) * 60_000 {
                    let send = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.stalled.get(&row.id).copied() != Some(active_at) {
                            st.stalled.insert(row.id.clone(), active_at);
                            true
                        } else {
                            false
                        }
                    };
                    if send {
                        let doing = brief["doing"].as_str().unwrap_or("");
                        let msg = push::stalled(&info, doing, now - active_at);
                        self.send_hooks(hooks, &msg).await;
                    }
                }
            }
        }

        // 节流摘要
        let dropped = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let d = st.dropped;
            if d > 0 && st.minute.len() < PER_MINUTE {
                st.dropped = 0;
                d
            } else {
                0
            }
        };
        if dropped > 0 {
            let msg = push::digest(en, dropped, &root_url);
            self.send_hooks(hooks, &msg).await;
        }
    }
}

fn base_url(app: &App) -> String {
    if let Some(s) = app.account.session() {
        if let Some(u) = s.org_host_url.as_deref().filter(|u| !u.is_empty()) {
            return u.trim_end_matches('/').to_string();
        }
        if !s.user_host_url.is_empty() {
            return s.user_host_url.trim_end_matches('/').to_string();
        }
    }
    format!("http://{}", app.ui_addr)
}

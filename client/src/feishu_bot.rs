//! 飞书机器人 = 助理的另一个输入框（docs/FEISHU_BOT.md）。
//!
//! - **收**：绑定的人私聊机器人、或在群里 @ 机器人 → 拼成一句话交给助理（`assistant`），跟在助理页上说的一样；
//!   别人 @ 机器人：对得上助理在等的事（[`assistant::Wait`]）就叫醒助理，对不上就私聊转给用户（[`on_other`]）。引用的那条（谁说的、说了什么）、合并转发的聊天记录、图片和文件一起带上；
//!   1 秒内连发的几条合成一句；收到就加“正在输入”表情，这一轮结束去掉。
//! - **回**：私聊里每一轮一张流式卡片，回复用户那条；群里等这一轮说完，发一条 post 回复用户那条，开头 @ 相关的人（§3）：
//!   被引用的那条的发送人、用户这条里 @ 的人；引用的是机器人自己的回复时，沿用那次 @ 过的人。
//! - 助理派出去的活有了结果，转告推回用户最后说话的地方（`push_assistant`，在 gateway/assistant.rs 里调）。
//! - “停止”停掉助理这一轮；“帮助”回帮助卡片；第一次说话时附一张欢迎卡片。两张卡片上都有飞书 CLI 的下一步（`lark_cli`）。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::assistant::{self, FeishuLink, Who};
use crate::chat::Event;
use crate::error::LocalError;
use crate::feishu::card::{self, Act};
use crate::feishu::{self, Api, Resource};
use crate::gateway::App;
use crate::members::{self, Caller, Members, Perm, Role};
use crate::notify::{self, load_feishu, load_rules, tr, Feishu};
use crate::store::Store;

/// 卡片按钮：停止这一轮、飞书 CLI 的下一步、以及团队协作卡片（任务 / 共享记忆 / ask_human）
pub const STOP: &str = "bot_stop";
pub const LARK: &str = "bot_lark";
pub const TASK_START: &str = "task_start";
pub const TASK_APPROVE: &str = "task_approve";
pub const TASK_REJECT: &str = "task_reject";
pub const MEMORY_APPROVE: &str = "memory_approve";
pub const MEMORY_REJECT: &str = "memory_reject";
pub const ASK_HUMAN_REPLY: &str = "ask_human_reply";

pub fn handles(a: &str) -> bool {
    matches!(a, STOP | LARK | TASK_START | TASK_APPROVE | TASK_REJECT | MEMORY_APPROVE | MEMORY_REJECT | ASK_HUMAN_REPLY)
}

/// 一次最多交给助理多少字
const TEXT_MAX: usize = 4000;
/// 卡片正文最多多少字节（卡片总大小上限 30 KB）
const BODY_BYTES: usize = 18_000;
/// 群里 post 的正文最多多少字节
const POST_BYTES: usize = 12_000;
/// 思考最多带多少字节
const THINK_BYTES: usize = 2_000;
/// 连发的消息隔多久以内算一句
const MERGE_GAP: Duration = Duration::from_millis(1000);
/// 只发了图片、文件时等下一句话等多久
const HOLD: Duration = Duration::from_secs(600);
/// 同一种缺权限的提示多久最多一次
const GRANT_GAP: Duration = Duration::from_secs(12 * 3600);
const TYPING: &str = "Typing";
/// 流式卡片最快多久推一次
const PUSH_GAP: Duration = Duration::from_millis(600);
/// 送进去以后等多久还没跑起来就算了
const START_WAIT_MS: i64 = 120_000;
/// 一轮结束后再等一下（最后的文字可能晚一点到）
const END_SETTLE: Duration = Duration::from_millis(1500);
const FILES_MAX: usize = 9;
const FILE_BYTES: usize = 30 << 20;
const IMAGE_BYTES: u64 = 10 << 20;
/// 一轮最多发回几个产出的文件
const OUTPUTS_MAX: usize = 5;
/// 群里一次最多 @ 几个人
const MENTIONS_MAX: usize = 5;
/// 机器人在群里的回复 → 当时 @ 的人（引用机器人的回复追问时沿用）
const REPLIES_KEY: &str = "feishu_bot.replies";
const REPLIES_MAX: usize = 500;
const REPLY_TTL_MS: i64 = 14 * 24 * 3600 * 1000;
/// 发过欢迎卡片了（换了应用再发一次）
const WELCOMED_KEY: &str = "feishu_bot.welcomed";
/// 绑定群的扩展配置（自动妙记、同步飞书任务、群标签页 id、限流数值）
const GROUP_BINDINGS_KEY: &str = "feishu.group_bindings";
/// 默认限流数值（从旧 `team.rs` 迁过来后保存）
const GROUP_DEFAULTS_KEY: &str = "feishu.group_defaults";
/// 最近见过的群（chat_id + last_at），接口拉不到群列表时兜底显示
const SEEN_GROUPS_KEY: &str = "feishu.seen_groups";
/// 旧 `team.rs` 一次性迁移完成标记
const MIGRATE_TEAM_KEY: &str = "migrate.legacy_team_done";
const HOUR_MS: i64 = 3600 * 1000;
const SEEN_GROUPS_MAX: usize = 50;

/// 一个绑定群的配置（和 `members::ProjectTeam.groups` 配对使用）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupBinding {
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub auto_minutes: bool,
    pub sync_feishu_tasks: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub per_user_hour: u32,
    pub per_group_hour: u32,
}

impl Default for GroupBinding {
    fn default() -> Self {
        Self {
            chat_id: String::new(),
            name: String::new(),
            auto_minutes: false,
            sync_feishu_tasks: false,
            tab_id: None,
            per_user_hour: 10,
            per_group_hour: 30,
        }
    }
}

impl GroupBinding {
    pub fn clamp(mut self) -> Self {
        self.chat_id = self.chat_id.trim().to_string();
        self.name = self.name.trim().chars().take(100).collect();
        self.per_user_hour = self.per_user_hour.clamp(1, 100);
        self.per_group_hour = self.per_group_hour.clamp(1, 500);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeenGroup {
    pub chat_id: String,
    pub last_at: i64,
}

pub fn load_group_bindings(store: &Store) -> HashMap<String, GroupBinding> {
    store.get(GROUP_BINDINGS_KEY).ok().flatten().unwrap_or_default()
}

pub fn get_group_binding(store: &Store, chat_id: &str) -> Option<GroupBinding> {
    load_group_bindings(store).remove(chat_id)
}

pub fn save_group_binding(store: &Store, binding: GroupBinding) -> GroupBinding {
    let binding = binding.clamp();
    let mut all = load_group_bindings(store);
    all.insert(binding.chat_id.clone(), binding.clone());
    if let Err(e) = store.set(GROUP_BINDINGS_KEY, &all) {
        tracing::warn!(error = %e, "飞书群绑定配置没存上");
    }
    binding
}

pub fn remove_group_binding(store: &Store, chat_id: &str) -> Option<GroupBinding> {
    let mut all = load_group_bindings(store);
    let old = all.remove(chat_id);
    if old.is_some() {
        let _ = store.set(GROUP_BINDINGS_KEY, &all);
    }
    old
}

pub fn default_rate_limits(store: &Store) -> (u32, u32) {
    store.get::<(u32, u32)>(GROUP_DEFAULTS_KEY).ok().flatten().unwrap_or((10, 30))
}

pub fn seen_groups(store: &Store) -> Vec<SeenGroup> {
    let mut v: Vec<SeenGroup> = store.get(SEEN_GROUPS_KEY).ok().flatten().unwrap_or_default();
    v.sort_by_key(|g| std::cmp::Reverse(g.last_at));
    v
}

pub fn note_seen_group(store: &Store, chat_id: &str) {
    if chat_id.is_empty() {
        return;
    }
    let now = crate::util::system_ms();
    let mut v = seen_groups(store);
    match v.iter_mut().find(|g| g.chat_id == chat_id) {
        Some(g) if now - g.last_at < 60_000 => return,
        Some(g) => g.last_at = now,
        None => v.push(SeenGroup { chat_id: chat_id.to_string(), last_at: now }),
    }
    v.sort_by_key(|g| std::cmp::Reverse(g.last_at));
    v.truncate(SEEN_GROUPS_MAX);
    let _ = store.set(SEEN_GROUPS_KEY, &v);
}

/// 一次性启动迁移（§13.4）：把旧 `team.rs` 存的 `team.settings` / `team_settings` / `group_ask` 迁成绑定群并保留限流数值
pub fn migrate_legacy_team(store: &Store, members: &Members) -> bool {
    if store.get::<bool>(MIGRATE_TEAM_KEY).ok().flatten() == Some(true) {
        return false;
    }
    let legacy = store
        .get::<Value>("team.settings")
        .ok()
        .flatten()
        .or_else(|| store.get::<Value>("team_settings").ok().flatten())
        .or_else(|| store.get::<Value>("group_ask").ok().flatten());
    let mut migrated = false;
    if let Some(v) = legacy {
        let per_user = v["per_user_hour"].as_u64().map(|n| n as u32).unwrap_or(5).clamp(1, 100);
        let per_group = v["per_group_hour"].as_u64().map(|n| n as u32).unwrap_or(20).clamp(1, 500);
        let _ = store.set(GROUP_DEFAULTS_KEY, &(per_user, per_group));

        if v["group_ask"].as_bool() == Some(true) {
            let workdir = v["workdir"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    let d = crate::settings::Settings::load(store).default_workdir;
                    if d.trim().is_empty() { "/tmp/looklook-docs".to_string() } else { d }
                });
            let mut chats: Vec<String> = v["groups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
            if chats.is_empty() {
                if let Some(seen) = store.get::<Vec<SeenGroup>>("team.groups").ok().flatten() {
                    chats = seen.into_iter().map(|g| g.chat_id).filter(|s| !s.is_empty()).collect();
                }
            }
            for chat_id in chats {
                if members.project_of_group(&chat_id).is_none() {
                    let _ = members.bind_group(&workdir, &chat_id);
                }
                if get_group_binding(store, &chat_id).is_none() {
                    save_group_binding(
                        store,
                        GroupBinding {
                            chat_id: chat_id.clone(),
                            per_user_hour: per_user,
                            per_group_hour: per_group,
                            ..Default::default()
                        },
                    );
                }
                migrated = true;
            }
        }
        // 把旧见过群列表也并进 seen_groups
        if let Some(seen) = store.get::<Vec<SeenGroup>>("team.groups").ok().flatten() {
            for g in seen {
                note_seen_group(store, &g.chat_id);
            }
        }
        tracing::info!(migrated, per_user, per_group, "团队转型：已完成旧 team.rs 设置迁移");
    }
    let _ = store.set(MIGRATE_TEAM_KEY, &true);
    migrated
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 收到的一条（等着跟 1 秒内的下一条合并）
#[derive(Debug, Clone)]
struct In {
    id: String,
    text: String,
    files: Vec<Resource>,
    typing: Option<(String, String)>,
    /// 群里：回复要 @ 的人
    mentions: Vec<Who>,
    group: bool,
    /// 用户说了“别 @”
    no_at: bool,
    at: Instant,
}

#[derive(Default)]
struct Batch {
    gen: u64,
    ins: Vec<In>,
    hinted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Reply {
    m: String,
    at: Vec<Who>,
    t: i64,
}

#[derive(Default)]
struct RateWindows {
    users: HashMap<String, VecDeque<i64>>,
    groups: HashMap<String, VecDeque<i64>>,
}

fn trim_before(q: &mut VecDeque<i64>, since: i64) {
    while q.front().is_some_and(|t| *t <= since) {
        q.pop_front();
    }
}

/// 群里待回的上下文（默认回复管线用，Wave 3 接入共享助理后由 `handle_group_mention` 直接返回答案）
#[derive(Debug, Clone)]
struct PendingReply {
    message_id: String,
    mentions: Vec<Who>,
    typing: Vec<(String, String)>,
}

#[derive(Default)]
pub struct Bot {
    /// 等着合并的消息：会话（私聊 / 群）→ 这一批
    pending: Mutex<HashMap<String, Batch>>,
    /// 这一轮结束时要去掉的“正在输入”表情：大脑 → (消息, 表情 id)
    typing: Mutex<HashMap<String, Vec<(String, String)>>>,
    /// 缺权限的提示上次什么时候发的（按原因）
    asked: Mutex<HashMap<String, Instant>>,
    /// 正在推回复的大脑 → 停止按钮的 nonce
    live: Mutex<HashMap<String, String>>,
    /// 机器人自己的 open_id（应用 id → open_id）
    bot: Mutex<Option<(String, String)>>,
    /// 别人 @ 机器人转给用户：上次转的时间（按人，防刷屏）
    relayed: Mutex<HashMap<String, Instant>>,
    /// 绑定群 @ 机器人滑动窗口限流（每人每小时、每群每小时，迁自旧 `team.rs`）
    rates: Mutex<RateWindows>,
    /// 群话题当前正在处理的消息上下文：`(chat_id, thread_id)` → `PendingReply`
    group_ctx: Mutex<HashMap<(String, String), PendingReply>>,
}

impl Bot {
    /// 检查绑定群 @ 机器人是否超过每小时限流；超限时返回提示文字，未超限时记一笔并返回 None
    pub fn check_rate_limit(&self, chat_id: &str, user_id: &str, per_user_hour: u32, per_group_hour: u32, now: i64, en: bool) -> Option<String> {
        let mut w = lock(&self.rates);
        let user = w.users.entry(user_id.to_string()).or_default();
        trim_before(user, now - HOUR_MS);
        let user_n = user.len();
        let user_first = user.front().copied();
        let group = w.groups.entry(chat_id.to_string()).or_default();
        trim_before(group, now - HOUR_MS);
        let group_n = group.len();
        let group_first = group.front().copied();
        let mins = |first: Option<i64>| (((first.unwrap_or(now) + HOUR_MS - now).max(60_000) + 59_999) / 60_000).to_string();
        if user_n >= per_user_hour.max(1) as usize {
            Some(tr(en, &format!("你这个小时问得有点多了，{} 分钟后再问吧。", mins(user_first)), &format!("You've asked a lot this hour; try again in {} min.", mins(user_first))))
        } else if group_n >= per_group_hour.max(1) as usize {
            Some(tr(en, &format!("这个群这个小时问得有点多了，{} 分钟后再问吧。", mins(group_first)), &format!("This group has asked a lot this hour; try again in {} min.", mins(group_first))))
        } else {
            w.users.entry(user_id.to_string()).or_default().push_back(now);
            w.groups.entry(chat_id.to_string()).or_default().push_back(now);
            w.users.retain(|_, q| q.back().is_some_and(|t| now - t < HOUR_MS));
            w.groups.retain(|_, q| q.back().is_some_and(|t| now - t < HOUR_MS));
            None
        }
    }
    /// 正在推这个会话的回复
    pub fn following(&self, inst: &str) -> bool {
        lock(&self.live).contains_key(inst)
    }

    /// 流式卡片上的“停止”
    pub async fn stop(&self, app: &App, act: &Act, en: bool) -> Value {
        if lock(&self.live).get(&act.inst) != Some(&act.n) {
            return notify::toast("info", &tr(en, "这一轮已经结束了", "This turn has already ended"));
        }
        if let Err(e) = app.chat.interrupt(&act.inst).await {
            return notify::toast("error", &failed(en, &e));
        }
        tracing::info!(inst = %act.inst, "飞书：停止了助理这一轮");
        notify::toast("success", &tr(en, "已停止", "Stopped"))
    }

    fn hold_typing(&self, inst: &str, list: Vec<(String, String)>) {
        if !list.is_empty() {
            lock(&self.typing).entry(inst.into()).or_default().extend(list);
        }
    }

    async fn release_typing(&self, app: &App, inst: &str) {
        let list = lock(&self.typing).remove(inst).unwrap_or_default();
        if let (false, Some(f)) = (list.is_empty(), load_feishu(&app.store)) {
            drop_typing(&app.notify.api(&f), &list).await;
        }
    }

    async fn bot_id(&self, f: &Feishu, api: &Api) -> Option<String> {
        if let Some((app_id, id)) = lock(&self.bot).clone() {
            if app_id == f.app_id {
                return Some(id);
            }
        }
        match api.bot_open_id().await {
            Ok(id) => {
                *lock(&self.bot) = Some((f.app_id.clone(), id.clone()));
                Some(id)
            }
            Err(e) => {
                tracing::warn!(error = %e, "飞书：取不到机器人的 open_id");
                None
            }
        }
    }
}

/// 机器人开着：助理页的“飞书机器人”开关
pub fn enabled(app: &App) -> bool {
    assistant::settings(&app.store).feishu
}

// ---------------- 消息里的东西 ----------------

/// 消息里的文字：纯文本、富文本（post）、卡片
pub fn message_text(msg: &Value) -> String {
    let c = content(msg);
    let s = match msg["message_type"].as_str() {
        Some("text") => c["text"].as_str().unwrap_or_default().to_string(),
        Some("post") => post_text(&c),
        Some("interactive") => card_text(&c),
        _ => String::new(),
    };
    un_html(s.trim()).trim().to_string()
}

/// 有的消息（别的机器人、某些客户端发的）文字是 `<p>…</p>` 这种 HTML：去掉段落标签，换成换行。不像 HTML 的原样留着（别动代码里的 `<`）
fn un_html(s: &str) -> String {
    if !(s.contains("</p>") || s.contains("<br")) {
        return s.to_string();
    }
    let mut t = s.to_string();
    for (a, b) in [("</p><p>", "\n"), ("<br/>", "\n"), ("<br />", "\n"), ("<br>", "\n"), ("<p>", ""), ("</p>", "\n")] {
        t = t.replace(a, b);
    }
    for (a, b) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")] {
        t = t.replace(a, b);
    }
    t
}

/// 卡片消息里的文字（开放接口取回的简化格式，或事件里的完整卡片 JSON）
fn card_text(c: &Value) -> String {
    fn walk(v: &Value, line: &mut String, lines: &mut Vec<String>) {
        match v {
            Value::Array(a) => {
                for x in a {
                    walk(x, line, lines);
                }
            }
            Value::Object(o) => {
                let tag = o.get("tag").and_then(Value::as_str).unwrap_or_default();
                let s = ["text", "content"].iter().find_map(|k| o.get(*k).and_then(Value::as_str));
                match (tag, s) {
                    ("text" | "plain_text" | "lark_md" | "markdown" | "a" | "md", Some(s)) => line.push_str(s),
                    ("at", _) => line.push_str(&format!("@{}", o.get("user_name").and_then(Value::as_str).unwrap_or_default())),
                    _ => {
                        for (k, x) in o {
                            if k != "tag" && (x.is_object() || x.is_array()) {
                                walk(x, line, lines);
                            }
                        }
                    }
                }
                if matches!(tag, "div" | "markdown" | "md" | "note" | "column_set" | "hr") || !line.is_empty() && tag.is_empty() {
                    if !line.trim().is_empty() {
                        lines.push(std::mem::take(line));
                    }
                    line.clear();
                }
            }
            _ => {}
        }
    }
    let mut lines = Vec::new();
    if let Some(t) = c["title"].as_str().or_else(|| c["header"]["title"]["content"].as_str()).filter(|t| !t.trim().is_empty()) {
        lines.push(t.to_string());
    }
    let els = if c["elements"].is_array() { &c["elements"] } else { &c["body"]["elements"] };
    for el in els.as_array().into_iter().flatten() {
        let mut line = String::new();
        walk(el, &mut line, &mut lines);
        if !line.trim().is_empty() {
            lines.push(line);
        }
    }
    lines.iter().map(|l| l.trim_end()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// 认不出文字的消息写成什么
fn placeholder(kind: &str, en: bool) -> Option<String> {
    let (zh, e) = match kind {
        "sticker" => ("[表情]", "[sticker]"),
        "audio" => ("[语音]", "[voice message]"),
        "share_chat" => ("[群名片]", "[group card]"),
        "share_user" => ("[个人名片]", "[contact card]"),
        "location" => ("[位置]", "[location]"),
        "todo" => ("[任务]", "[task]"),
        "vote" => ("[投票]", "[poll]"),
        "hongbao" => ("[红包]", "[red packet]"),
        "calendar" | "share_calendar_event" | "general_calendar" => ("[日程]", "[calendar event]"),
        "video_chat" => ("[视频会议]", "[video meeting]"),
        "system" => return None,
        _ => ("[消息]", "[message]"),
    };
    Some(tr(en, zh, e))
}

fn content(msg: &Value) -> Value {
    msg["content"].as_str().and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default()
}

fn post_body(c: &Value) -> &Value {
    if c["content"].is_array() {
        c
    } else {
        c.as_object().and_then(|m| m.values().find(|v| v["content"].is_array())).unwrap_or(c)
    }
}

fn post_text(c: &Value) -> String {
    let body = post_body(c);
    let mut lines = Vec::new();
    if let Some(t) = body["title"].as_str().filter(|t| !t.is_empty()) {
        lines.push(t.to_string());
    }
    for para in body["content"].as_array().into_iter().flatten() {
        let mut line = String::new();
        for el in para.as_array().into_iter().flatten() {
            match el["tag"].as_str() {
                Some("text" | "a" | "md") => line.push_str(el["text"].as_str().unwrap_or_default()),
                Some("at") => line.push_str(&format!("@{}", el["user_name"].as_str().unwrap_or_default())),
                Some("code_block") => line.push_str(&format!("```{}\n{}\n```", el["language"].as_str().unwrap_or_default().to_lowercase(), el["text"].as_str().unwrap_or_default().trim_end())),
                _ => {}
            }
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// 消息里的图片和文件
pub(crate) fn attachments(msg: &Value) -> Vec<Resource> {
    let c = content(msg);
    let id = msg["message_id"].as_str().unwrap_or_default();
    let res = |kind: &str, key: &Value, name: &Value| key.as_str().filter(|k| !k.is_empty()).map(|k| Resource { kind: kind.into(), key: k.into(), name: name.as_str().unwrap_or_default().into(), msg: id.into() });
    let mut out: Vec<Resource> = match msg["message_type"].as_str() {
        Some("image") => res("image", &c["image_key"], &Value::Null).into_iter().collect(),
        Some("file" | "media") => res("file", &c["file_key"], &c["file_name"]).into_iter().collect(),
        Some("post") => post_body(&c)["content"].as_array().into_iter().flatten().flat_map(|p| p.as_array().into_iter().flatten()).filter(|el| el["tag"] == "img").filter_map(|el| res("image", &el["image_key"], &Value::Null)).collect(),
        _ => vec![],
    };
    out.truncate(FILES_MAX);
    out
}

/// 一个 @ 的 open_id：事件里是 `id.open_id`，开放接口取回的消息里是字符串 `id`
fn mention_id(m: &Value) -> &str {
    m["id"]["open_id"].as_str().or_else(|| m["id"].as_str()).unwrap_or_default()
}

fn mentions_bot(msg: &Value, bot: &str) -> bool {
    msg["mentions"].as_array().into_iter().flatten().any(|m| mention_id(m) == bot)
}

/// 文字里的 `@_user_1` 占位：@ 机器人的去掉，@ 别人的换成名字
fn clean_mentions(text: &str, mentions: &Value, bot: &str) -> String {
    let mut t = text.to_string();
    for m in mentions.as_array().into_iter().flatten() {
        let Some(key) = m["key"].as_str().filter(|k| !k.is_empty()) else { continue };
        let with = if !bot.is_empty() && mention_id(m) == bot { String::new() } else { format!("@{}", m["name"].as_str().unwrap_or_default()) };
        t = t.replace(key, &with);
    }
    t.trim().to_string()
}

/// 用户这条里 @ 的人（不含机器人、用户自己、@所有人）
fn mentioned(msg: &Value, bot: &str, me: &str) -> Vec<Who> {
    msg["mentions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["key"] != "@_all")
        .map(|m| Who { id: mention_id(m).into(), name: m["name"].as_str().unwrap_or_default().into() })
        .filter(|w| w.id.starts_with("ou_") && w.id != bot && w.id != me)
        .collect()
}

fn add_who(list: &mut Vec<Who>, w: Who) {
    match list.iter_mut().find(|x| x.id == w.id) {
        Some(x) if x.name.is_empty() => x.name = w.name,
        Some(_) => {}
        None => list.push(w),
    }
}

/// “停止”：只认整句
fn is_stop(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['。', '.', '!', '！', '~', '～']).trim().to_lowercase();
    matches!(t.as_str(), "停止" | "停" | "停下" | "停一下" | "别做了" | "stop" | "/stop" | "abort")
}

fn is_help(text: &str) -> bool {
    matches!(text.trim().to_lowercase().as_str(), "/help" | "help" | "帮助" | "/帮助" | "怎么用")
}

/// 用户说了这次别 @ 人
fn says_no_at(text: &str) -> bool {
    let t = text.to_lowercase().replace(' ', "");
    ["别@", "不用@", "不要@", "别艾特", "不用艾特", "不要艾特", "don't@", "dont@", "no@", "without@"].iter().any(|k| t.contains(k))
}

fn as_event_msg(m: &Value) -> Value {
    json!({ "message_id": m["message_id"], "message_type": m["msg_type"], "content": m["body"]["content"] })
}

/// 合并转发的聊天记录：子消息一条一段，写明是谁说的（你自己写“我”，别人按出现顺序 A、B…，只有一个人写“对方”）
fn forwarded(id: &str, items: &[Value], me: &str, en: bool) -> (String, Vec<Resource>) {
    fn subs_of<'a>(items: &'a [Value], id: &str, depth: usize, out: &mut Vec<&'a Value>) {
        for m in items.iter().filter(|m| m["upper_message_id"] == id) {
            if m["msg_type"] == "merge_forward" && depth < 3 {
                if let Some(sub) = m["message_id"].as_str() {
                    subs_of(items, sub, depth + 1, out);
                    continue;
                }
            }
            out.push(m);
        }
    }
    let mut subs: Vec<&Value> = Vec::new();
    subs_of(items, id, 0, &mut subs);
    let who = |m: &Value| m["sender"]["id"].as_str().filter(|_| m["sender"]["sender_type"] == "user").unwrap_or_default().to_string();
    let mut others: Vec<String> = Vec::new();
    for m in &subs {
        let w = who(m);
        if !w.is_empty() && w != me && !others.contains(&w) {
            others.push(w);
        }
    }
    let label = |w: &str| -> String {
        if !me.is_empty() && w == me {
            return tr(en, "我", "Me");
        }
        match others.iter().position(|x| x == w) {
            Some(_) if others.len() == 1 => tr(en, "对方", "Them"),
            Some(i) => char::from(b'A' + (i % 26) as u8).to_string(),
            None => String::new(),
        }
    };
    let mut lines = Vec::new();
    let mut files = Vec::new();
    for m in &subs {
        let e = as_event_msg(m);
        let found = attachments(&e);
        let mut t = clean_mentions(&message_text(&e), &m["mentions"], "");
        if t.is_empty() && found.is_empty() {
            t = placeholder(m["msg_type"].as_str().unwrap_or_default(), en).unwrap_or_default();
        }
        if !t.is_empty() {
            let w = label(&who(m));
            let body = quote_lines(&t);
            lines.push(if w.is_empty() { body } else { format!("> **{w}**：\n{body}") });
        }
        files.extend(found);
    }
    if lines.is_empty() {
        return (String::new(), files);
    }
    (format!("{}\n{}", tr(en, "转发的聊天记录：", "Forwarded chat history:"), lines.join("\n>\n")), files)
}

fn quote_lines(t: &str) -> String {
    t.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")
}

/// 引用的那一条
struct Quote {
    text: String,
    /// 发送人 open_id（是人的时候）
    user: Option<String>,
    /// 是这个机器人自己发的
    mine: bool,
    files: Vec<Resource>,
}

async fn quoted(app: &App, api: &Api, f: &Feishu, id: &str, en: bool) -> Option<Quote> {
    match api.get_message(id).await {
        Ok(items) => {
            let first = items.first()?;
            let sender = &first["sender"];
            let mine = sender["sender_type"] == "app" && sender["id"] == f.app_id.as_str();
            let user = sender["id"].as_str().filter(|_| sender["sender_type"] == "user").map(String::from);
            let me = f.open_id.clone().unwrap_or_default();
            let (text, files) = if first["msg_type"] == "merge_forward" {
                forwarded(first["message_id"].as_str().unwrap_or(id), &items, &me, en)
            } else {
                let e = as_event_msg(first);
                (clean_mentions(&message_text(&e), &first["mentions"], ""), attachments(&e))
            };
            let max = if first["msg_type"] == "merge_forward" { 6000 } else { 2000 };
            Some(Quote { text: text.chars().take(max).collect(), user, mine, files })
        }
        Err(e) => {
            scope_hint(app, api, &e, "read").await;
            None
        }
    }
}

// ---------------- 认人 ----------------

/// 看看见过的人（别人的消息里只有 open_id，名字只能从 @ 里认）：用户 @ 过的、引用过的
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Person {
    id: String,
    name: String,
    #[serde(default)]
    chat: String,
    t: i64,
}

const PEOPLE_KEY: &str = "feishu_bot.people";
const PEOPLE_MAX: usize = 300;
/// 别人 @ 机器人、没在等他：同一个人多久最多转给用户一条
const RELAY_GAP: Duration = Duration::from_secs(300);

fn people(store: &crate::store::Store) -> Vec<Person> {
    store.get(PEOPLE_KEY).ok().flatten().unwrap_or_default()
}

fn note_people(store: &crate::store::Store, list: &[Who], chat: &str) {
    let list: Vec<&Who> = list.iter().filter(|w| w.id.starts_with("ou_") && !w.name.trim().is_empty()).collect();
    if list.is_empty() {
        return;
    }
    let now = crate::util::system_ms();
    let mut all = people(store);
    for w in list {
        all.retain(|p| !(p.id == w.id && p.chat == chat));
        all.push(Person { id: w.id.clone(), name: w.name.trim().to_string(), chat: chat.to_string(), t: now });
    }
    if all.len() > PEOPLE_MAX {
        all.drain(..all.len() - PEOPLE_MAX);
    }
    let _ = store.set(PEOPLE_KEY, &all);
}

/// 按名字认人（同名的优先这个群里见过的、再最近见过的）
pub fn person(store: &crate::store::Store, name: &str, chat: Option<&str>) -> Option<Who> {
    let want = name.trim().trim_start_matches('@').trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    people(store).into_iter().filter(|p| p.name.to_lowercase() == want).max_by_key(|p| (chat.is_some_and(|c| c == p.chat), p.t)).map(|p| Who { id: p.id, name: p.name })
}

fn person_name(store: &crate::store::Store, id: &str) -> Option<String> {
    people(store).into_iter().rev().find(|p| p.id == id).map(|p| p.name)
}

/// 别人（不是绑定的人）在群里发了一条。只看 @ 了机器人的：对得上在等的事 → 叫醒助理；对不上 → 私聊转给用户。
/// 别人的话只是信号：不进助理当指令，不在群里替用户回答（docs/FEISHU_BOT.md「别人 @ 机器人」）
pub async fn on_other(app: &App, f: &Feishu, ev: &Value, sender: &str) {
    let msg = &ev["message"];
    let (Some(id), Some(me)) = (msg["message_id"].as_str(), f.open_id.clone()) else { return };
    if !enabled(app) || sender == me {
        return;
    }
    let api = app.notify.api(f);
    let Some(bot) = app.notify.bot.bot_id(f, &api).await else { return };
    if !mentions_bot(msg, &bot) {
        return;
    }
    let en = load_rules(&app.store).lang.starts_with("en");
    let chat = msg["chat_id"].as_str().unwrap_or_default().to_string();
    note_people(&app.store, &mentioned(msg, &bot, &me), &chat);
    let mut text = clean_mentions(&message_text(msg), &msg["mentions"], &bot);
    if !attachments(msg).is_empty() {
        text.push_str(&tr(en, "\n（附了图片 / 文件，在群里看）", "\n(with images / files; see the group)"));
    }
    let text: String = text.chars().take(2000).collect();
    let name = person_name(&app.store, sender).unwrap_or_default();
    let label = if name.is_empty() { tr(en, "群里有人", "Someone in a group") } else { name.clone() };
    let who = Who { id: sender.to_string(), name: name.clone() };
    let groups = assistant::wait_groups(&assistant::waits(&app.store), &chat, sender);
    let matched = !groups.is_empty();
    for group in groups {
        let mut cands = group.into_iter();
        let Some((w, sure)) = cands.next() else { continue };
        tracing::info!(wait = %w.id, sure, "飞书：别人 @ 机器人，对上了在等的事");
        let unsure = if sure { String::new() } else { tr(en, &format!("（看看认不出是不是{}本人）", w.who.as_ref().map(|x| x.name.as_str()).unwrap_or("")), " (Looklook can't tell whether it's really them)") };
        let mut source = format!("{label}在飞书群里 @ 了你{unsure}：\n{}", quote_lines(&text));
        // 同一个人在这个群里不止一件在等：只叫醒一次，其余的一起列给大脑，由它判断这条说的是哪件
        let others: Vec<String> = cands.map(|(o, _)| format!("- [{}] {}（好了以后：{}）", o.id, o.label(), if o.then.is_empty() { "告诉用户" } else { &o.then })).collect();
        if !others.is_empty() {
            source.push_str(&format!("\n\n同一个人还有这些在等的事。这条说的如果是其中一件，就按那件办、wait_done 那件的 id（下面“在等”的那件没好就不用 wait_done）：\n{}", others.join("\n")));
        }
        if w.reply_brain.is_some() {
            // 只向发起的消息支线提供信号，不把私有上下文带入主聊天、群或私聊。
            let _ = crate::gateway::assistant::wait_signal(app, &w, &source, None, "").await;
            continue;
        }
        let head = tr(en, &format!("「{}」有动静了：{label}说「{}」", w.label(), text.chars().take(200).collect::<String>()), &format!("“{}” has news: {label} said “{}”", w.label(), text.chars().take(200).collect::<String>()));
        let woke = if w.go {
            let notice = format!("{head}\n{}", tr(en, "助理在处理，会在群里回他。", "The assistant is on it and will reply in the group."));
            if let Err(e) = api.send_text(&me, &notice).await {
                tracing::warn!(error = %e, "飞书：在等的事有动静，没能私聊告诉用户");
            }
            let link = FeishuLink { chat: chat.clone(), msg: id.to_string(), at: crate::util::system_ms(), group: true, mentions: vec![who.clone()] };
            crate::gateway::assistant::wait_signal(app, &w, &source, Some(link), "你这一轮最后一段会回到群里那条消息下面并 @ 他：一句话（比如“收到，开始接了”“好，弄好了再 @ 我”），不讲过程、不客套。").await
        } else {
            match api.send_text_id(&me, &head).await {
                Ok(notice) => {
                    let link = FeishuLink { chat: String::new(), msg: notice, at: crate::util::system_ms(), group: false, mentions: vec![] };
                    let woke = crate::gateway::assistant::wait_signal(app, &w, &source, Some(link), "你这一轮最后一段会私聊发给用户（回复看看刚发给他的那条提醒）：一句话问要不要现在做，不讲过程。").await;
                    if woke {
                        reply(&api, id, &tr(en, "收到，已转告。", "Got it, passed on.")).await;
                    }
                    woke
                }
                Err(e) => {
                    tracing::warn!(error = %e, "飞书：在等的事有动静，没能私聊告诉用户");
                    false
                }
            }
        };
        if !woke {
            let more = tr(en, "（这件事已经叫醒助理好几次了，之后只转给你；不用等了就在助理页删掉。）", "(This has woken the assistant several times; from now on it's only passed to you. Remove it on the assistant page if no longer needed.)");
            if let Err(e) = api.send_text(&me, &format!("{head}\n{more}")).await {
                tracing::warn!(error = %e, "飞书：没能转给用户");
            }
        }
    }
    if matched {
        return;
    }
    // 没在等他：转给用户（同一个人 5 分钟最多一条），不进助理、不在群里回
    {
        let mut g = lock(&app.notify.bot.relayed);
        g.retain(|_, t| t.elapsed() < RELAY_GAP);
        if g.contains_key(sender) {
            return;
        }
        g.insert(sender.to_string(), Instant::now());
    }
    let body = tr(
        en,
        &format!("{label}在群里 @ 了助理：\n{}\n\n助理没在等这个人，所以没处理，也没在群里回。要助理处理，就引用这条跟它说。", quote_lines(&text)),
        &format!("{label} @-ed the assistant in a group:\n{}\n\nThe assistant wasn't waiting on them, so it did nothing and didn't reply there. Quote this message to ask the assistant to handle it.", quote_lines(&text)),
    );
    if let Err(e) = api.send_text(&me, &body).await {
        tracing::warn!(error = %e, "飞书：别人 @ 机器人，没能转给用户");
    }
}

// ---------------- 群成员变动事件 & 绑定群 = 项目（§3.2、§8） ----------------

/// 收到 `im.chat.member.user.added_v1`：如果是绑定群，把新进群的人拉进成员表（默认协作者）
pub async fn on_member_added(app: &App, ev: &Value) {
    let Some(chat_id) = ev["chat_id"].as_str().filter(|s| !s.is_empty()) else { return };
    if app.members.project_of_group(chat_id).is_none() {
        return;
    }
    let api = load_feishu(&app.store).map(|f| app.notify.api(&f));
    for u in ev["users"].as_array().into_iter().flatten() {
        let open_id = u["user_id"]["open_id"].as_str().or(u["open_id"].as_str()).unwrap_or_default();
        if open_id.is_empty() {
            continue;
        }
        let mut name = u["name"].as_str().unwrap_or_default().to_string();
        let mut avatar = String::new();
        if let Some(api) = &api {
            if let Ok(info) = api.get_user_info(open_id).await {
                if !info.name.is_empty() {
                    name = info.name;
                }
                avatar = info.avatar;
            }
        }
        app.members.admit_from_groups(open_id, &name, &avatar, &[chat_id.to_string()]);
    }
}

/// 收到 `im.chat.member.user.deleted_v1`：因群加入且不再在任何绑定群里的成员自动移除
pub async fn on_member_deleted(app: &App, ev: &Value) {
    let Some(chat_id) = ev["chat_id"].as_str().filter(|s| !s.is_empty()) else { return };
    for u in ev["users"].as_array().into_iter().flatten() {
        let open_id = u["user_id"]["open_id"].as_str().or(u["open_id"].as_str()).unwrap_or_default();
        if !open_id.is_empty() {
            app.members.leave_group(open_id, chat_id);
        }
    }
}

/// 群里收到一条消息：绑定了项目的群走团队话题流程（`reply_in_thread = true`），未绑定群沿用原逻辑
pub async fn on_group_message(app: &App, f: &Feishu, ev: &Value, sender: &str) {
    let msg = &ev["message"];
    let chat = msg["chat_id"].as_str().unwrap_or_default().to_string();
    note_seen_group(&app.store, &chat);
    if let Some(proj) = app.members.project_of_group(&chat) {
        on_bound_group_message(app, f, ev, sender, &chat, &proj.project).await;
        return;
    }
    if f.open_id.as_deref() == Some(sender) {
        on_message(app, f, ev).await;
    } else {
        on_other(app, f, ev, sender).await;
    }
}

/// 绑定了项目的群里收到一条消息：只认 @ 机器人的，一律在话题里回复（`reply_in_thread = true`），按成员身份和限流执行
async fn on_bound_group_message(app: &App, f: &Feishu, ev: &Value, sender: &str, chat_id: &str, project: &str) {
    let msg = &ev["message"];
    let Some(msg_id) = msg["message_id"].as_str() else { return };
    let api = app.notify.api(f);
    let Some(bot) = app.notify.bot.bot_id(f, &api).await else { return };
    if !mentions_bot(msg, &bot) {
        return;
    }
    let en = load_rules(&app.store).lang.starts_with("en");
    let me = f.open_id.clone().unwrap_or_default();
    let mentions = mentioned(msg, &bot, &me);
    note_people(&app.store, &mentions, chat_id);

    // 认出说话人（没进成员表就按绑定群自动加为协作者）
    app.members.sync_owner_from_feishu();
    let member = match app.members.by_open_id(sender) {
        Some(m) => m,
        None => {
            let (name, avatar) = match api.get_user_info(sender).await {
                Ok(u) => (u.name, u.avatar),
                Err(_) => (person_name(&app.store, sender).unwrap_or_default(), String::new()),
            };
            match app.members.admit_from_groups(sender, &name, &avatar, &[chat_id.to_string()]) {
                Some(m) => m,
                None => return,
            }
        }
    };
    let caller = Caller::internal(member.clone(), app.members.is_solo());
    let text = clean_mentions(&message_text(msg), &msg["mentions"], &bot);
    if text.is_empty() && attachments(msg).is_empty() {
        let _ = api.reply(msg_id, "text", &json!({ "text": tr(en, "@ 我的时候把问题写在后面就行。", "Write your question after the @ mention.") }), true).await;
        return;
    }
    if is_stop(&text) {
        if !caller.is_admin() {
            let _ = api.reply(msg_id, "text", &json!({ "text": tr(en, "需要管理员权限才能停止助理。", "Admin permission required to stop the assistant.") }), true).await;
            return;
        }
        return stop_cmd(app, &api, msg_id, en).await;
    }
    if is_help(&text) {
        return help_card(app, &api, msg_id, en).await;
    }

    // 限流（每小时每人 / 每群，迁自旧 team.rs）
    let binding = get_group_binding(&app.store, chat_id).unwrap_or_else(|| {
        let (u, g) = default_rate_limits(&app.store);
        GroupBinding { chat_id: chat_id.to_string(), per_user_hour: u, per_group_hour: g, ..Default::default() }
    });
    if let Some(limit_msg) = app.notify.bot.check_rate_limit(chat_id, sender, binding.per_user_hour, binding.per_group_hour, crate::util::system_ms(), en) {
        let _ = api.reply(msg_id, "text", &json!({ "text": limit_msg }), true).await;
        return;
    }

    let thread_id = msg["thread_id"]
        .as_str()
        .or(msg["root_id"].as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(msg_id)
        .to_string();
    let typing = api.add_reaction(msg_id, TYPING).await.ok().map(|r| vec![(msg_id.to_string(), r)]).unwrap_or_default();
    let speaker = if member.name.is_empty() { sender.to_string() } else { member.name.clone() };
    let mut reply_at = vec![Who { id: sender.to_string(), name: speaker.clone() }];
    for w in mentions {
        add_who(&mut reply_at, w);
    }
    reply_at.truncate(MENTIONS_MAX);

    lock(&app.notify.bot.group_ctx).insert(
        (chat_id.to_string(), thread_id.clone()),
        PendingReply { message_id: msg_id.to_string(), mentions: reply_at.clone(), typing: typing.clone() },
    );
    let res = handle_group_mention(app, caller, chat_id, &thread_id, project, &text).await;
    let ctx = lock(&app.notify.bot.group_ctx).remove(&(chat_id.to_string(), thread_id));
    match res {
        Ok(Some(answer)) => {
            if let Some(c) = ctx {
                drop_typing(&api, &c.typing).await;
            }
            if let Ok(m) = api.reply(msg_id, "post", &post_content(&reply_at, &answer), true).await {
                note_reply(app, &m, &reply_at);
            }
        }
        Ok(None) => {
            // 异步流程（group_turn）已接手 typing 与话题回复
        }
        Err(e) => {
            if let Some(c) = ctx {
                drop_typing(&api, &c.typing).await;
            }
            let _ = api.reply(msg_id, "text", &json!({ "text": failed(en, &e) }), true).await;
        }
    }
}

/// 绑定群里 @ 机器人时调用：交给共享助理线程（`ask_shared_thread`，带说话人身份、4 线程并发排队），
/// 拿到回答后返回 `Ok(Some(answer))`，由调用方在原话题里回复（`reply_in_thread = true`）。
pub async fn handle_group_mention(
    app: &App,
    caller: Caller,
    chat_id: &str,
    thread_id: &str,
    project: &str,
    text: &str,
) -> Result<Option<String>, LocalError> {
    let en = load_rules(&app.store).lang.starts_with("en");
    let thread_key = format!("feishu:{chat_id}:{thread_id}");
    match crate::gateway::assistant::ask_shared_thread(app, &caller, &thread_key, Some(project), text).await {
        Ok(answer) => {
            let trimmed = answer.trim();
            if trimmed.is_empty() {
                Ok(Some(tr(en, "已收到，暂时没有可回复的内容。", "Received, no reply content yet.")))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Err(e) if e.code == "ASSISTANT_DISABLED" || e.code == "NOT_FOUND" => {
            let url = page(app, "assistant");
            Ok(Some(tr(
                en,
                &format!("团队助理还没就绪。在看看里打开助理即可在群里提问：{url}"),
                &format!("Team assistant isn't ready yet. Open Assistant in LookLook to enable group Q&A: {url}"),
            )))
        }
        Err(e) => Err(e),
    }
}

// ---------------- 记下的回复 ----------------

fn replies(app: &App) -> Vec<Reply> {
    app.store.get::<Vec<Reply>>(REPLIES_KEY).ok().flatten().unwrap_or_default()
}

fn note_reply(app: &App, m: &str, at: &[Who]) {
    let now = crate::util::system_ms();
    let mut all = replies(app);
    all.retain(|r| now - r.t < REPLY_TTL_MS && r.m != m);
    all.push(Reply { m: m.into(), at: at.to_vec(), t: now });
    if all.len() > REPLIES_MAX {
        all.drain(..all.len() - REPLIES_MAX);
    }
    if let Err(e) = app.store.set(REPLIES_KEY, &all) {
        tracing::warn!(error = %e, "飞书：回复 @ 了谁没存上");
    }
}

fn reply_mentions(app: &App, m: &str) -> Vec<Who> {
    replies(app).into_iter().rev().find(|r| r.m == m).map(|r| r.at).unwrap_or_default()
}

// ---------------- 小工具 ----------------

async fn reply(api: &Api, to: &str, text: &str) {
    if let Err(e) = api.reply_text(to, text).await {
        tracing::warn!(error = %e, "飞书：回复没发出去");
    }
}

fn failed(en: bool, e: &LocalError) -> String {
    tr(en, &format!("没办成：{}", e.code), &format!("That didn't work: {}", e.code))
}

async fn drop_typing(api: &Api, list: &[(String, String)]) {
    for (m, r) in list {
        if let Err(e) = api.remove_reaction(m, r).await {
            tracing::debug!(error = %e, "飞书：表情没去掉");
        }
    }
}

/// 缺权限：发一张卡片，带一个补权限的链接。同一种原因 12 小时最多一次
async fn scope_hint(app: &App, api: &Api, e: &anyhow::Error, why: &str) {
    if !feishu::code_of(e).is_some_and(feishu::is_scope_error) {
        return;
    }
    {
        let mut g = lock(&app.notify.bot.asked);
        if g.get(why).is_some_and(|at| at.elapsed() < GRANT_GAP) {
            return;
        }
        g.insert(why.into(), Instant::now());
    }
    let Some(f) = load_feishu(&app.store) else { return };
    let Some(to) = f.open_id.clone() else { return };
    let en = load_rules(&app.store).lang.starts_with("en");
    let reg = match app.notify.reg_start(app, true).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = ?e, "飞书：补权限的链接没拿到");
            return;
        }
    };
    let text = match why {
        "typing" => tr(en, "收到消息时加“正在输入”的表情，要开通“发送、删除消息表情回复”。", "Showing a “typing” reaction needs the message-reactions scope."),
        "read" => tr(en, "读引用、合并转发的消息，要开通“读取消息”。", "Reading quoted and forwarded messages needs the read-messages scope."),
        "cardkit" => tr(en, "边写边出的回复卡片要开通“创建与更新卡片”。", "Streaming reply cards need the card-update scope."),
        _ => tr(en, "看看用到的功能缺少权限。", "A feature LookLook uses is missing a scope."),
    };
    let msg = match api.send_card(&to, &card::grant(en, &text, &reg.url)).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "飞书：补权限的卡片没发出去");
            return;
        }
    };
    let (app, id) = (app.clone(), reg.id);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            match app.notify.reg() {
                Some(r) if r.id == id && r.state == "pending" => continue,
                Some(r) if r.id == id && r.state == "done" => {
                    let Some(f) = load_feishu(&app.store) else { return };
                    let _ = app.notify.api(&f).patch_card(&msg, &card::granted(en)).await;
                    return;
                }
                _ => return,
            }
        }
    });
}

fn page(app: &App, path: &str) -> String {
    notify::page_url(app, path)
}

// ---------------- 收消息 ----------------

/// 绑定的人发来一条消息（私聊里绑定码之外的；群里的）
pub async fn on_message(app: &App, f: &Feishu, ev: &Value) {
    let msg = &ev["message"];
    let Some(id) = msg["message_id"].as_str() else { return };
    let en = load_rules(&app.store).lang.starts_with("en");
    let api = app.notify.api(f);
    let chat = msg["chat_id"].as_str().unwrap_or_default().to_string();
    let group = msg["chat_type"] == "group";
    let me = f.open_id.clone().unwrap_or_default();
    let mut text = message_text(msg);
    let mut mentions = Vec::new();
    if group {
        // 群里只认 @ 了机器人的（飞书默认也只推这些）
        let Some(bot) = app.notify.bot.bot_id(f, &api).await else { return };
        if !mentions_bot(msg, &bot) {
            return;
        }
        text = clean_mentions(&text, &msg["mentions"], &bot);
        mentions = mentioned(msg, &bot, &me);
        // 记下用户 @ 过的人：之后“等张三…”能认出张三
        note_people(&app.store, &mentions, &chat);
    }
    if !enabled(app) {
        return reply(&api, id, &tr(en, "飞书机器人没有打开：到看看的助理页打开「飞书机器人」。", "The Feishu bot is off. Turn it on in LookLook → Assistant.")).await;
    }
    if is_stop(&text) {
        return stop_cmd(app, &api, id, en).await;
    }
    if is_help(&text) {
        return help_card(app, &api, id, en).await;
    }
    let no_at = says_no_at(&text);
    let mut files = attachments(msg);
    if msg["message_type"] == "merge_forward" {
        match api.get_message(id).await {
            Ok(items) => {
                let (t, fs) = forwarded(id, &items, &me, en);
                text = [text, t].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
                files.extend(fs);
            }
            Err(e) => {
                scope_hint(app, &api, &e, "read").await;
                return reply(&api, id, &tr(en, "读不了这段转发的聊天记录。", "Couldn't read the forwarded chat history.")).await;
            }
        }
    }
    // 引用的那条：原文带上；群里被引用的人是别人时，回复 @ 他；引用的是机器人自己的回复时沿用那次的 @
    if let Some(parent) = msg["parent_id"].as_str().filter(|p| !p.is_empty() && *p != id) {
        if let Some(q) = quoted(app, &api, f, parent, en).await {
            let name = q.user.as_ref().and_then(|u| mentions.iter().find(|w: &&Who| &w.id == u)).map(|w| w.name.clone()).unwrap_or_default();
            let who = if q.mine {
                tr(en, "你（机器人）之前的回复", "your (the bot's) earlier reply")
            } else if q.user.as_deref() == Some(me.as_str()) {
                tr(en, "用户自己", "the user")
            } else if !name.is_empty() {
                name.clone()
            } else {
                tr(en, "别人", "someone else")
            };
            if !q.text.is_empty() {
                text = format!("{}\n{}\n\n{text}", tr(en, &format!("引用了{who}的消息："), &format!("Quoting {who}:")), quote_lines(&q.text));
            }
            files.extend(q.files);
            if group {
                match (&q.user, q.mine) {
                    (Some(u), _) if *u != me => {
                        let w = Who { id: u.clone(), name };
                        note_people(&app.store, std::slice::from_ref(&w), &chat);
                        // 被引用的人排第一个
                        mentions.retain(|x| x.id != w.id);
                        mentions.insert(0, w);
                    }
                    (_, true) => {
                        for w in reply_mentions(app, parent) {
                            add_who(&mut mentions, w);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    files.truncate(FILES_MAX);
    if text.is_empty() && files.is_empty() {
        return reply(&api, id, &tr(en, "暂时只支持文字、图片、文件和合并转发的聊天记录。", "Only text, images, files and forwarded chat history are supported for now.")).await;
    }
    if text.chars().count() > TEXT_MAX + 6000 {
        return reply(&api, id, &tr(en, &format!("太长了，一次最多 {TEXT_MAX} 字。"), &format!("Too long: at most {TEXT_MAX} characters."))).await;
    }
    let typing = match api.add_reaction(id, TYPING).await {
        Ok(r) => Some((id.to_string(), r)),
        Err(e) => {
            tracing::debug!(error = %e, "飞书：表情没加上");
            scope_hint(app, &api, &e, "typing").await;
            None
        }
    };
    enqueue(app, &chat, In { id: id.into(), text, files, typing, mentions, group, no_at, at: Instant::now() });
}

/// 1 秒内连发的合成一批；只有文件时先存着
fn enqueue(app: &App, chat: &str, input: In) {
    let key = chat.to_string();
    let me = &app.notify.bot;
    let gen = {
        let mut g = lock(&me.pending);
        let b = g.entry(key.clone()).or_default();
        b.ins.retain(|x| x.at.elapsed() < HOLD);
        b.ins.push(input);
        b.gen += 1;
        b.gen
    };
    let (app, chat) = (app.clone(), chat.to_string());
    tokio::spawn(async move {
        tokio::time::sleep(MERGE_GAP).await;
        let me = &app.notify.bot;
        let (ins, hint) = {
            let mut g = lock(&me.pending);
            let Some(b) = g.get_mut(&key).filter(|b| b.gen == gen) else { return };
            if b.ins.iter().all(|x| x.text.is_empty()) {
                let first = !std::mem::replace(&mut b.hinted, true);
                (b.ins.clone(), first)
            } else {
                (g.remove(&key).map(|b| b.ins).unwrap_or_default(), false)
            }
        };
        let Some(f) = load_feishu(&app.store) else { return };
        let api = app.notify.api(&f);
        let en = load_rules(&app.store).lang.starts_with("en");
        let typing: Vec<(String, String)> = ins.iter().filter_map(|x| x.typing.clone()).collect();
        let Some(last) = ins.last().cloned() else { return };
        if ins.iter().all(|x| x.text.is_empty()) {
            drop_typing(&api, &typing).await;
            if hint {
                let n: usize = ins.iter().map(|x| x.files.len()).sum();
                reply(&api, &last.id, &tr(en, &format!("收到 {n} 个图片 / 文件。接着说要拿它们做什么（10 分钟内）。"), &format!("Got {n} image(s) / file(s). Tell me what to do with them (within 10 minutes)."))).await;
            }
            return;
        }
        if let Err(e) = deliver(&app, &api, &chat, ins, typing.clone(), en).await {
            drop_typing(&api, &typing).await;
            reply(&api, &last.id, &failed(en, &e)).await;
        }
    });
}

/// 群里回复要 @ 的人：几条合起来，说了“别 @”就不 @
fn merged_mentions(ins: &[In]) -> Vec<Who> {
    if ins.iter().any(|x| x.no_at) {
        return vec![];
    }
    let mut out = Vec::new();
    for x in ins {
        for w in &x.mentions {
            add_who(&mut out, w.clone());
        }
    }
    out.truncate(MENTIONS_MAX);
    out
}

/// 送进助理的那句话前面的来源行
fn source_line(group: bool, mentions: &[Who], lark: Option<bool>, en: bool) -> String {
    let mut parts = vec![tr(en, "飞书", "Feishu")];
    if group {
        parts.push(tr(en, "群聊（群里的人都看得到你的回答）", "group chat (everyone in it sees your answer)"));
        if !mentions.is_empty() {
            let names: Vec<String> = mentions.iter().map(|w| if w.name.is_empty() { tr(en, "被引用的人", "the quoted person") } else { w.name.clone() }).collect();
            parts.push(tr(en, &format!("回答会自动 @ {}，你不用写 @", names.join("、")), &format!("your answer will @ {} automatically; don't write @ yourself", names.join(", "))));
        }
        parts.push(tr(en, "回答简明扼要：一到两句，只给结论和需要谁跟进什么，不描述过程", "keep the reply concise: one or two sentences with the conclusion and who needs to follow up on what, no process"));
    } else {
        parts.push(tr(en, "私聊", "direct message"));
        parts.push(tr(en, "回答简明扼要，不描述过程", "keep the reply concise, no process"));
    }
    if lark == Some(false) {
        parts.push(tr(en, "飞书 CLI 还没装：要读写飞书（文档、日历、聊天记录）时请用户发“帮助”按卡片装好", "Feishu CLI isn't installed: to read or write Feishu, ask the user to send “help” and tap install on the card"));
    }
    format!("[{}]", parts.join(" · "))
}

/// 一批消息交给助理
async fn deliver(app: &App, api: &Api, chat: &str, ins: Vec<In>, typing: Vec<(String, String)>, en: bool) -> Result<(), LocalError> {
    let Some(last) = ins.last().cloned() else { return Ok(()) };
    let Some(brain) = assistant::feishu_brain(&app.store) else {
        drop_typing(api, &typing).await;
        let url = page(app, "assistant");
        reply(api, &last.id, &tr(en, &format!("助理还没打开。在看看里打开助理就能在这里跟它说话：{url}"), &format!("The assistant isn't on yet. Turn it on in LookLook and you can talk to it here: {url}"))).await;
        return Ok(());
    };
    let text = ins.iter().map(|x| x.text.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
    let files: Vec<Resource> = ins.iter().flat_map(|x| x.files.clone()).take(FILES_MAX).collect();
    let group = last.group;
    let mentions = if group { merged_mentions(&ins) } else { vec![] };
    let lark = crate::lark_cli::ready_cached();
    let text = format!("{}\n{text}", source_line(group, &mentions, lark, en));
    assistant::note_feishu(&app.store, FeishuLink { chat: chat.into(), msg: last.id.clone(), at: crate::util::system_ms(), group, mentions: mentions.clone() });
    say(app, &brain, &text, &last.id, &files, typing, group.then_some(mentions)).await?;
    welcome(app, api, &last.id, en).await;
    // 刷新飞书 CLI 的状态（下一句用）
    if lark.is_none() {
        let shell = app.instances.shell().to_string();
        tokio::spawn(async move {
            crate::lark_cli::status(&shell, !en, false).await;
        });
    }
    Ok(())
}

/// 送进大脑，开一个任务把这一轮的回复推回飞书。`group`：群里，要 @ 的人
async fn say(app: &App, inst: &str, text: &str, msg: &str, files: &[Resource], typing: Vec<(String, String)>, group: Option<Vec<Who>>) -> Result<(), LocalError> {
    let me = &app.notify.bot;
    let base = if me.following(inst) { None } else { app.chat.snapshot(inst).await?["total"].as_u64() };
    let since = crate::util::system_ms();
    let (text, images) = with_files(app, inst, msg, files, text.to_string()).await?;
    app.instances.note_input(inst);
    app.chat.input(inst, &text, &images).await?;
    me.hold_typing(inst, typing);
    tracing::info!(group = group.is_some(), "飞书：一句话交给了助理");
    match base {
        Some(base) => drop(tokio::spawn(follow(app.clone(), inst.to_string(), msg.to_string(), base as usize, since, group))),
        None if !me.following(inst) => me.release_typing(app, inst).await,
        None => {}
    }
    Ok(())
}

/// 助理（gateway/assistant.rs）：派出去的活有了结果，大脑这一轮的转告推回用户最后说话的地方
pub fn push_assistant(app: &App, inst: &str, link: &FeishuLink, base: usize, since: i64) {
    let ok = load_feishu(&app.store).is_some_and(|f| f.open_id.is_some());
    if !ok || !enabled(app) || app.notify.bot.following(inst) {
        return;
    }
    let group = link.group.then(|| link.mentions.clone());
    tokio::spawn(follow(app.clone(), inst.to_string(), link.msg.clone(), base, since, group));
}

async fn follow(app: App, inst: String, reply_to: String, base: usize, since: i64, group: Option<Vec<Who>>) {
    let me = &app.notify.bot;
    let nonce = notify::nonce();
    {
        let mut g = lock(&me.live);
        if g.contains_key(&inst) {
            return;
        }
        g.insert(inst.clone(), nonce.clone());
    }
    let r = match &group {
        Some(at) => group_turn(&app, &inst, &reply_to, base, since, at).await,
        None => stream_turn(&app, &inst, &reply_to, base, since, &nonce).await,
    };
    if let Err(e) = r {
        tracing::warn!(error = %e, "飞书：助理的回复没推完");
    }
    lock(&me.live).remove(&inst);
    me.release_typing(&app, &inst).await;
}

async fn stop_cmd(app: &App, api: &Api, id: &str, en: bool) {
    let Some(brain) = assistant::brain_id(&app.store) else { return reply(api, id, &tr(en, "助理没在干活。", "The assistant isn't doing anything.")).await };
    let running = app.chat.brief(&brain).is_some_and(|b| matches!(b["board"].as_str(), Some("working" | "attn")));
    if !running {
        return reply(api, id, &tr(en, "助理没在干活。派出去的活要停，就直接说停哪个。", "The assistant isn't working right now. To stop a task it handed off, say which one.")).await;
    }
    match app.chat.interrupt(&brain).await {
        Ok(()) => reply(api, id, &tr(en, "已停止。", "Stopped.")).await,
        Err(e) => reply(api, id, &failed(en, &e)).await,
    }
}

// ---------------- 帮助、欢迎、飞书 CLI ----------------

async fn help_card(app: &App, api: &Api, id: &str, en: bool) {
    let st = crate::lark_cli::status(app.instances.shell(), !en, true).await;
    let c = card::bot_help(en, &st, &lark_act(app), &page(app, "assistant"), false);
    if let Err(e) = api.reply(id, "interactive", &c, false).await {
        app.notify.record_err(&e);
    }
}

/// 第一次说话：附一张欢迎卡片（怎么用 + 飞书 CLI）。换了应用再发一次
async fn welcome(app: &App, api: &Api, id: &str, en: bool) {
    let Some(f) = load_feishu(&app.store) else { return };
    if app.store.get::<String>(WELCOMED_KEY).ok().flatten().as_deref() == Some(f.app_id.as_str()) {
        return;
    }
    let _ = app.store.set(WELCOMED_KEY, &f.app_id);
    let st = crate::lark_cli::status(app.instances.shell(), !en, true).await;
    let c = card::bot_help(en, &st, &lark_act(app), &page(app, "assistant"), true);
    if let Err(e) = api.reply(id, "interactive", &c, false).await {
        app.notify.record_err(&e);
    }
}

fn lark_act(app: &App) -> Act {
    let own = app.account.session().map(|s| s.device_id).unwrap_or_default();
    Act { a: LARK.into(), dev: own, n: notify::nonce(), ..Default::default() }
}

/// 按点卡片的人的角色判定权限（先验权限再做事；没权限返回友好提示）
pub fn check_card_perm(app: &App, caller: &Caller, act: &Act, en: bool) -> Result<(), String> {
    match act.a.as_str() {
        STOP | LARK => {
            if members::can(app, caller, Perm::Admin) {
                Ok(())
            } else {
                Err(tr(en, "需要管理员权限", "Admin permission required"))
            }
        }
        MEMORY_APPROVE | MEMORY_REJECT => {
            let ok = if !act.inst.is_empty() {
                members::can(app, caller, Perm::ProjectOwner(&act.inst))
            } else {
                members::can(app, caller, Perm::Admin)
            };
            if ok {
                Ok(())
            } else {
                Err(tr(en, "需要管理员权限", "Admin permission required"))
            }
        }
        TASK_START => {
            if caller.role() >= Role::Member {
                Ok(())
            } else {
                Err(tr(en, "需要成员或管理员权限", "Member or admin permission required"))
            }
        }
        TASK_APPROVE | TASK_REJECT | ASK_HUMAN_REPLY => Ok(()),
        _ => Err(tr(en, "不支持的操作", "Unsupported action")),
    }
}

/// 飞书卡片上的任务按钮（`task_start` / `task_approve` / `task_reject`），直接驱动 `src/tasks.rs`
pub async fn on_task_card_action(app: &App, caller: &Caller, act: &Act, en: bool) -> Value {
    let who = if caller.member.name.is_empty() { caller.id() } else { &caller.member.name };
    let task_id = act.p.as_str();
    match act.a.as_str() {
        TASK_START => match crate::tasks::start(app, caller, task_id, None).await {
            Ok(res) => {
                let label = tr(en, &format!("{who} 已开跑任务「{}」", res.task.title), &format!("{who} started “{}”", res.task.title));
                notify::with_card(notify::toast("success", &label), card::team_resolved(&label, &res.task.project, &format!("#{}", res.task.id)))
            }
            Err(e) => notify::toast("error", &failed(en, &e)),
        },
        TASK_APPROVE => match crate::tasks::review(app, caller, task_id, true, None).await {
            Ok(res) => {
                let label = tr(en, &format!("{who} 已验收通过「{}」", res.task.title), &format!("{who} approved “{}”", res.task.title));
                notify::with_card(notify::toast("success", &label), card::team_resolved(&label, &res.task.project, &format!("#{}", res.task.id)))
            }
            Err(e) => notify::toast("error", &failed(en, &e)),
        },
        TASK_REJECT => {
            let reason = tr(en, "飞书卡片打回，请按验收标准修改", "Rejected from Feishu card; please revise");
            match crate::tasks::review(app, caller, task_id, false, Some(&reason)).await {
                Ok(res) => {
                    let label = tr(en, &format!("{who} 已打回「{}」", res.task.title), &format!("{who} rejected “{}”", res.task.title));
                    notify::with_card(notify::toast("success", &label), card::team_resolved(&label, &res.task.project, &format!("#{}", res.task.id)))
                }
                Err(e) => notify::toast("error", &failed(en, &e)),
            }
        }
        _ => notify::toast("error", &tr(en, "不支持的操作", "Unsupported action")),
    }
}

/// 飞书卡片上的共享记忆待确认按钮（`memory_approve` / `memory_reject`），按管理员或项目负责人权限审批
pub async fn on_memory_card_action(app: &App, caller: &Caller, act: &Act, en: bool) -> Value {
    let who = if caller.member.name.is_empty() { caller.id() } else { &caller.member.name };
    let pending_id = act.p.as_str();
    let list = crate::assistant_memory::pending_in(&app.paths, crate::assistant_memory::SHARED_SPACE);
    let Some(item) = list.into_iter().find(|p| p.id == pending_id) else {
        return notify::toast("info", &tr(en, "这条待确认已经处理过了", "This pending memory item was already handled"));
    };
    if !crate::assistant_memory::can_approve_shared_pending(app, caller, &item) {
        return notify::toast("error", &tr(en, "需要管理员或该项目负责人权限", "Admin or project owner permission required"));
    }
    let res = match act.a.as_str() {
        MEMORY_APPROVE => crate::assistant_memory::pending_confirm_in(&app.paths, crate::assistant_memory::SHARED_SPACE, pending_id)
            .map(|_| tr(en, &format!("{who} 已同意写入共享记忆（{}）", item.page), &format!("{who} approved shared memory ({})", item.page))),
        MEMORY_REJECT => crate::assistant_memory::pending_decline_in(&app.paths, crate::assistant_memory::SHARED_SPACE, pending_id)
            .map(|_| tr(en, &format!("{who} 已拒绝这条共享记忆（{}）", item.page), &format!("{who} rejected shared memory ({})", item.page))),
        _ => Err(tr(en, "不支持的操作", "Unsupported action")),
    };
    match res {
        Ok(label) => notify::with_card(notify::toast("success", &label), card::team_resolved(&label, &act.inst, &item.page)),
        Err(e) => notify::toast("error", &e),
    }
}

/// 订阅任务变更事件（§6.2 / §6.3 / §8）：推送指派/待验收卡片到负责人与绑定群，并双向同步到飞书任务 v2
pub fn spawn_task_events(app: App) {
    let mut rx = app.tasks.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => handle_task_event(&app, ev).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

fn task_card_act(app: &App, a: &str, task_id: &str, project: &str) -> card::Act {
    let own = app.account.session().map(|s| s.device_id).unwrap_or_default();
    card::Act { a: a.into(), dev: own, inst: project.into(), p: task_id.into(), n: notify::nonce(), i: None }
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn feishu_login_url(app: &App, next: &str) -> String {
    let base = page(app, "");
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    let encoded = pct_encode(next);
    let dev = crate::gateway::members_api::own_device(app);
    let pin = if dev.is_empty() { String::new() } else { format!("&ll_dev={}", pct_encode(&dev)) };
    format!("{base}/__looklook/feishu/login?next={encoded}{pin}")
}

fn project_basename(project: &str) -> String {
    std::path::Path::new(project)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(project)
        .to_string()
}

async fn handle_task_event(app: &App, ev: crate::tasks::TaskEvent) {
    let Some(f) = load_feishu(&app.store) else { return };
    let api = app.notify.api(&f);
    let en = load_rules(&app.store).lang.starts_with("en");
    let proj_groups = |project: &str| -> Vec<String> {
        let key = crate::members::project_key(project);
        app.members.project(&key).groups
    };
    let task_url = |project: &str| -> String {
        let enc = pct_encode(project);
        feishu_login_url(app, &format!("/project?w={enc}&tab=board"))
    };
    match ev {
        crate::tasks::TaskEvent::Created { task } | crate::tasks::TaskEvent::HandedOff { task, .. } => {
            let pname = project_basename(&task.project);
            let assignee_m = if task.assignee.is_empty() { None } else { app.members.get(&task.assignee) };
            let assignee_name = assignee_m.as_ref().map(|m| if m.name.is_empty() { m.id.clone() } else { m.name.clone() }).unwrap_or_default();
            let detail = if task.acceptance.is_empty() { task.description.clone() } else { format!("{}\n验收标准：{}", task.description, task.acceptance) };
            let start_act = task_card_act(app, TASK_START, &task.id, &task.project);
            let c = card::task_assigned_card(en, &task.id, &task.title, &pname, &assignee_name, &detail, &task_url(&task.project), &start_act);
            if let Some(oid) = assignee_m.as_ref().and_then(|m| m.feishu_id()) {
                let _ = api.send_card(oid, &c).await;
            }
            for chat_id in proj_groups(&task.project) {
                let _ = api.send_card_to_chat(&chat_id, &c).await;
            }
            sync_task_to_feishu_if_enabled(app, &api, &task).await;
        }
        crate::tasks::TaskEvent::SubmittedReview { task } => {
            let pname = project_basename(&task.project);
            let approve = task_card_act(app, TASK_APPROVE, &task.id, &task.project);
            let reject = task_card_act(app, TASK_REJECT, &task.id, &task.project);
            let c = card::task_review_card(
                en,
                &task.id,
                &task.title,
                &pname,
                task.summary.as_deref().unwrap_or(""),
                task.preview_url.as_deref(),
                &task_url(&task.project),
                &approve,
                &reject,
            );
            let mut sent_oids = std::collections::HashSet::new();
            for rid in task.reviewers.iter().chain(std::iter::once(&task.creator)) {
                if let Some(oid) = app.members.get(rid).and_then(|m| m.feishu_id().map(String::from)) {
                    if sent_oids.insert(oid.clone()) {
                        let _ = api.send_card(&oid, &c).await;
                    }
                }
            }
            for chat_id in proj_groups(&task.project) {
                let _ = api.send_card_to_chat(&chat_id, &c).await;
            }
            sync_task_to_feishu_if_enabled(app, &api, &task).await;
        }
        crate::tasks::TaskEvent::Updated { task }
        | crate::tasks::TaskEvent::Started { task, .. }
        | crate::tasks::TaskEvent::Reviewed { task, .. }
        | crate::tasks::TaskEvent::Merged { task, .. } => {
            sync_task_to_feishu_if_enabled(app, &api, &task).await;
        }
        crate::tasks::TaskEvent::Deleted { .. } => {}
    }
}

async fn sync_task_to_feishu_if_enabled(app: &App, api: &feishu::Api, task: &crate::tasks::Task) {
    let key = crate::members::project_key(&task.project);
    let groups = app.members.project(&key).groups;
    let bindings = load_group_bindings(&app.store);
    let enabled = groups.iter().any(|cid| bindings.get(cid).is_some_and(|b| b.sync_feishu_tasks));
    if !enabled {
        return;
    }
    let assignee_oid = app.members.get(&task.assignee).and_then(|m| m.feishu_id().map(String::from));
    let enc = pct_encode(&task.project);
    let mut rec = crate::feishu::tasks::TaskSyncRecord {
        task_id: task.id.clone(),
        feishu_guid: task.feishu_task_id.clone().or_else(|| crate::feishu::tasks::guid_for_task(&app.store, &task.id)),
        title: task.title.clone(),
        assignee_open_id: assignee_oid,
        due_ms: task.due_at,
        completed: task.status == crate::tasks::TaskStatus::Done,
        looklook_url: feishu_login_url(app, &format!("/project?w={enc}&tab=board")),
    };
    if let Ok(guid) = crate::feishu::tasks::push_task_to_feishu(api, &mut rec).await {
        crate::feishu::tasks::save_mapping(&app.store, &task.id, &guid);
        if task.feishu_task_id.as_deref() != Some(guid.as_str()) {
            let _ = app.tasks.set_feishu_task_id(&task.id, Some(&guid));
        }
    }
}

/// 文档项目一轮自动提交后，在后台往该项目的绑定飞书群发一张“文档已更新”卡片（§5 / §8）
pub fn notify_doc_updated_bg(store: std::sync::Arc<Store>, project: String, files: Vec<String>, member_id: String, engine: String, prompt: String) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    rt.spawn(async move {
        let Some(f) = load_feishu(&store) else { return };
        let members = crate::members::Members::new(store.clone());
        let key = crate::members::project_key(&project);
        let groups = members.project(&key).groups;
        if groups.is_empty() {
            return;
        }
        let author = members
            .get(&member_id)
            .map(|m| if m.name.is_empty() { m.id } else { m.name })
            .unwrap_or(member_id);
        let doc_path = files.first().cloned().unwrap_or_else(|| "文档".into());
        let en = load_rules(&store).lang.starts_with("en");
        let pname = project_basename(&project);
        let c = card::doc_updated_card(en, &doc_path, &pname, &author, &engine, &prompt, "");
        let api = feishu::Api::new(reqwest::Client::new(), &f.domain, &f.app_id, &f.app_secret);
        for cid in groups {
            let _ = api.send_card_to_chat(&cid, &c).await;
        }
    });
}

/// 共享记忆产生待确认条目时，发卡片到对应项目的绑定群（全局条发给管理员）（§7 / §8）
pub fn notify_memory_pending(app: App, pending_id: String, project: Option<String>, summary: String, proposed_by: String) {
    tokio::spawn(async move {
        let Some(f) = load_feishu(&app.store) else { return };
        let api = app.notify.api(&f);
        let en = load_rules(&app.store).lang.starts_with("en");
        let proj = project.unwrap_or_default();
        let pname = if proj.is_empty() { tr(en, "团队共享记忆", "Team shared memory") } else { project_basename(&proj) };
        let approve = task_card_act(&app, MEMORY_APPROVE, &pending_id, &proj);
        let reject = task_card_act(&app, MEMORY_REJECT, &pending_id, &proj);
        let url = if proj.is_empty() {
            feishu_login_url(&app, "/assistant")
        } else {
            let enc = pct_encode(&proj);
            feishu_login_url(&app, &format!("/project?w={enc}&tab=memory"))
        };
        let c = card::memory_pending_card(en, &pending_id, &pname, &summary, &proposed_by, &url, &approve, &reject);
        let groups = if proj.is_empty() { Vec::new() } else { app.members.project(&crate::members::project_key(&proj)).groups };
        if !groups.is_empty() {
            for cid in groups {
                let _ = api.send_card_to_chat(&cid, &c).await;
            }
        } else {
            for m in app.members.list() {
                if m.role == crate::members::Role::Admin {
                    if let Some(oid) = m.feishu_id() {
                        let _ = api.send_card(oid, &c).await;
                    }
                }
            }
        }
    });
}

/// 卡片按钮（先按 `operator.open_id` 查成员表、验角色权限，再执行）
pub async fn on_card(app: &App, act: &Act, ev: &Value) -> Value {
    let en = load_rules(&app.store).lang.starts_with("en");
    let operator = ev["operator"]["open_id"].as_str().unwrap_or_default();
    app.members.sync_owner_from_feishu();
    let Some(member) = app.members.by_open_id(operator) else {
        tracing::warn!(operator, action = %act.a, "飞书卡片：非团队成员点击");
        return notify::toast("error", &tr(en, "需要管理员权限（你还不是团队成员）", "Admin permission required (not a team member)"));
    };
    let caller = Caller::internal(member, app.members.is_solo());
    if let Err(msg) = check_card_perm(app, &caller, act, en) {
        tracing::warn!(operator, role = caller.role().as_str(), action = %act.a, "飞书卡片：角色权限不足");
        return notify::toast("error", &msg);
    }
    match act.a.as_str() {
        STOP => app.notify.bot.stop(app, act, en).await,
        LARK => {
            let Some(card_msg) = ev["context"]["open_message_id"].as_str().map(String::from) else { return notify::toast("error", "?") };
            let app2 = app.clone();
            let shell = app.instances.shell().to_string();
            // 装完时：卡片换成装好了 / 没装上
            let done_app = app.clone();
            let done_msg = card_msg.clone();
            let done = move |r: Result<(), String>| {
                tokio::spawn(async move {
                    if let Err(e) = &r {
                        tracing::warn!(error = %e, "飞书 CLI：没装上");
                    }
                    lark_refresh(&done_app, &done_msg, en).await;
                });
            };
            tokio::spawn(async move {
                match crate::lark_cli::install(&shell, !en, done).await {
                    Ok(_) => lark_refresh(&app2, &card_msg, en).await,
                    Err(e) => {
                        let Some(f) = load_feishu(&app2.store) else { return };
                        let mut st = crate::lark_cli::status(&shell, !en, true).await;
                        st.error = Some(if e.code == "LARK_NEED_NODE" { tr(en, "这台电脑没有 npm，先装 Node.js。", "This computer has no npm. Install Node.js first.") } else { e.code.clone() });
                        let _ = app2.notify.api(&f).patch_card(&card_msg, &card::bot_help(en, &st, &lark_act(&app2), &page(&app2, "assistant"), false)).await;
                    }
                }
            });
            notify::toast("info", &tr(en, "处理中…", "Working on it…"))
        }
        TASK_START | TASK_APPROVE | TASK_REJECT => on_task_card_action(app, &caller, act, en).await,
        MEMORY_APPROVE | MEMORY_REJECT => on_memory_card_action(app, &caller, act, en).await,
        ASK_HUMAN_REPLY => {
            let answer = if let Some(idx) = act.i {
                app.notify.ask_human.get(&act.p).and_then(|q| q.options.get(idx).cloned()).unwrap_or_default()
            } else {
                ev["action"]["form_value"]["text"].as_str().unwrap_or_default().trim().to_string()
            };
            if answer.is_empty() {
                return notify::toast("warning", &tr(en, "请输入回复内容", "Please enter a reply"));
            }
            match app.notify.ask_human.reply(&act.p, answer.clone(), caller.id().to_string()) {
                Ok(q) => {
                    let title = tr(en, &format!("已回复「{answer}」"), &format!("Replied “{answer}”"));
                    notify::with_card(notify::toast("success", &title), card::team_resolved(&title, &q.asked_by, &q.question))
                }
                Err(_) => notify::toast("info", &tr(en, "这个问题已经回答过了或已超时", "This question was already answered or timed out")),
            }
        }
        _ => notify::toast("error", "?"),
    }
}

async fn lark_refresh(app: &App, card_msg: &str, en: bool) {
    let Some(f) = load_feishu(&app.store) else { return };
    let st = crate::lark_cli::status(app.instances.shell(), !en, true).await;
    if let Err(e) = app.notify.api(&f).patch_card(card_msg, &card::bot_help(en, &st, &lark_act(app), &page(app, "assistant"), false)).await {
        tracing::debug!(error = %e, "飞书：飞书 CLI 卡片没改上");
    }
}

// ---------------- 文件 ----------------

/// 把消息里的图片和文件下载到会话的附件目录：图片交给 AI，其它文件把路径写在话后面
async fn with_files(app: &App, inst: &str, src: &str, files: &[Resource], text: String) -> Result<(String, Vec<String>), LocalError> {
    if files.is_empty() {
        return Ok((text, vec![]));
    }
    let f = load_feishu(&app.store).ok_or_else(|| LocalError::new("NOTIFY_NOT_CONFIGURED"))?;
    let api = app.notify.api(&f);
    let dir = app.paths.attach_dir(inst);
    tokio::fs::create_dir_all(&dir).await.map_err(anyhow::Error::from)?;
    let (mut images, mut others) = (Vec::new(), Vec::new());
    let stamp = crate::util::system_ms();
    for (n, r) in files.iter().take(FILES_MAX).enumerate() {
        let kind = if r.kind == "image" { "image" } else { "file" };
        let from = if r.msg.is_empty() { src } else { &r.msg };
        let bytes = api.download(from, &r.key, kind, FILE_BYTES).await.map_err(|e| notify::feishu_error(&e))?;
        let name = if kind == "image" { format!("image.{}", image_ext(&bytes)) } else { crate::transfer::sanitize_name(&r.name) };
        let name = if name.is_empty() { "file".to_string() } else { name };
        let path = dir.join(format!("feishu-{stamp}-{n}-{name}"));
        tokio::fs::write(&path, &bytes).await.map_err(anyhow::Error::from)?;
        let p = path.display().to_string();
        if kind == "image" { images.push(p) } else { others.push(p) }
    }
    let mut text = text;
    if !others.is_empty() {
        let en = load_rules(&app.store).lang.starts_with("en");
        let list = others.join("\n");
        text = format!("{text}\n\n{}\n{list}", tr(en, "附件：", "Attachments:"));
    }
    Ok((text, images))
}

fn image_ext(b: &[u8]) -> &'static str {
    match b {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xFF, 0xD8, ..] => "jpg",
        [b'G', b'I', b'F', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [b'B', b'M', ..] => "bmp",
        _ => "png",
    }
}

// ---------------- 回复 ----------------

struct Streamer<'a> {
    api: &'a Api,
    card: String,
    seq: u32,
    body: String,
    status: String,
    tools: String,
}

impl Streamer<'_> {
    async fn text(&mut self, element: &str, content: &str) -> anyhow::Result<()> {
        self.seq += 1;
        match self.api.card_text(&self.card, element, content, self.seq).await {
            // 流式开了 10 分钟会自动关：重新打开再推
            Err(e) if feishu::code_of(&e).is_some_and(feishu::is_stream_closed) => {
                self.seq += 1;
                self.api.card_settings(&self.card, &json!({ "streaming_mode": true }), self.seq).await?;
                self.seq += 1;
                self.api.card_text(&self.card, element, content, self.seq).await
            }
            r => r,
        }
    }

    async fn push(&mut self, body: String, status: String, tools: String) {
        if !tools.is_empty() && tools != self.tools {
            if let Err(e) = self.text(card::STREAM_TOOLS, &tools).await {
                tracing::debug!(error = %e, "飞书：工具步骤没推上");
            }
            self.tools = tools;
        }
        if body != self.body {
            if let Err(e) = self.text(card::STREAM_BODY, &body).await {
                tracing::debug!(error = %e, "飞书：正文没推上");
            }
            self.body = body;
        }
        if status != self.status {
            if let Err(e) = self.text(card::STREAM_STATUS, &status).await {
                tracing::debug!(error = %e, "飞书：状态行没推上");
            }
            self.status = status;
        }
    }

    async fn finish(&mut self, c: &Value) -> anyhow::Result<()> {
        self.seq += 1;
        if let Err(e) = self.api.card_settings(&self.card, &json!({ "streaming_mode": false }), self.seq).await {
            tracing::debug!(error = %e, "飞书：流式没关上");
        }
        self.seq += 1;
        self.api.card_update(&self.card, c, self.seq).await
    }
}

/// 卡片上的信息：助理 · 这台电脑
fn info_strings(app: &App, en: bool) -> (String, String, String) {
    let device = crate::settings::Settings::load(&app.store).device_name();
    (tr(en, "看看助理", "LookLook assistant"), device, page(app, "assistant"))
}

/// 这一轮结束了没有：(结果, 用时)
fn turn_end(b: &Value, since: i64) -> Option<(&'static str, i64)> {
    let turn = &b["turn"];
    let done = turn["ended_at"].as_i64().is_some_and(|e| e > since) && !matches!(b["phase"].as_str(), Some("running" | "approval"));
    if !done {
        return None;
    }
    let outcome = match turn["outcome"].as_str() {
        Some("done") => "done",
        Some("failed") => "failed",
        _ => "stopped",
    };
    let end = turn["ended_at"].as_i64().unwrap_or(since);
    Some((outcome, end - turn["started_at"].as_i64().unwrap_or(end)))
}

/// 私聊：一轮的回复推到一张流式卡片上，直到这一轮结束
async fn stream_turn(app: &App, inst: &str, reply_to: &str, base: usize, since: i64, nonce: &str) -> anyhow::Result<()> {
    let f = load_feishu(&app.store).ok_or_else(|| anyhow!("没有配置飞书"))?;
    let api = app.notify.api(&f);
    let en = load_rules(&app.store).lang.starts_with("en");
    let (mut rx, _viewer) = app.chat.subscribe(inst).map_err(|e| anyhow!("订阅不了会话：{}", e.code))?;
    let (agent, device, url) = info_strings(app, en);
    let info = card::Info { en, agent: &agent, title: "", project: "", device: &device, url: &url, content: true, actions: true };
    let own = app.account.session().map(|s| s.device_id).unwrap_or_default();
    let stop = Act { a: STOP.into(), dev: own, inst: inst.into(), n: nonce.into(), ..Default::default() };
    let card_id = match api.card_create(&card::stream(&info, &stop)).await {
        Ok(c) => c,
        Err(e) => {
            app.notify.record_err(&e);
            scope_hint(app, &api, &e, "cardkit").await;
            return Err(e);
        }
    };
    let msg = api.reply_card_entity(reply_to, &card_id, false).await?;
    let mut s = Streamer { api: &api, card: card_id, seq: 0, body: "…".into(), status: String::new(), tools: String::new() };
    let mut items: BTreeMap<usize, Value> = BTreeMap::new();
    resnap(app, inst, base, &mut items).await;
    let mut last_push = Instant::now() - PUSH_GAP;
    let mut ran = false;
    let mut settling: Option<Instant> = None;
    let (outcome, took) = loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(Event::Items { start, items: got }) => {
                    for (k, it) in got.into_iter().enumerate() {
                        if start + k >= base {
                            items.insert(start + k, serde_json::to_value(it).unwrap_or_default());
                        }
                    }
                }
                Ok(Event::Reset) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => resnap(app, inst, base, &mut items).await,
                Ok(Event::Status(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break ("stopped", 0),
            },
            _ = tokio::time::sleep(PUSH_GAP) => {}
        }
        let Some(b) = app.chat.brief(inst) else { break ("stopped", 0) };
        ran |= matches!(b["board"].as_str(), Some("working" | "attn"));
        if last_push.elapsed() >= PUSH_GAP {
            let steps = steps_of(&items);
            let tools = if steps.is_empty() { String::new() } else { card::steps_markdown(&steps, en) };
            s.push(body_of(&items, BODY_BYTES, false, en), status_line(&b, en), tools).await;
            last_push = Instant::now();
        }
        if let Some(end) = turn_end(&b, since) {
            if settling.get_or_insert_with(Instant::now).elapsed() >= END_SETTLE {
                break end;
            }
        } else {
            settling = None;
        }
        if b["board"] == "stopped" && (ran || crate::util::system_ms() - since > START_WAIT_MS) {
            break ("stopped", 0);
        }
    };
    resnap(app, inst, base, &mut items).await;
    let body = body_of(&items, BODY_BYTES, false, en);
    let done = card::stream_done(&info, outcome, if body == "…" { "" } else { &body }, &steps_of(&items), &process_of(&items), took);
    let r = s.finish(&done).await;
    send_outputs(app, &api, &msg, inst, &items, since).await;
    r
}

/// 群里：等这一轮说完，发一条 post 回复用户那条，开头 @ 相关的人
async fn group_turn(app: &App, inst: &str, reply_to: &str, base: usize, since: i64, at: &[Who]) -> anyhow::Result<()> {
    let f = load_feishu(&app.store).ok_or_else(|| anyhow!("没有配置飞书"))?;
    let api = app.notify.api(&f);
    let en = load_rules(&app.store).lang.starts_with("en");
    let mut ran = false;
    let mut settling: Option<Instant> = None;
    let outcome = loop {
        tokio::time::sleep(Duration::from_millis(800)).await;
        let Some(b) = app.chat.brief(inst) else { break "stopped" };
        ran |= matches!(b["board"].as_str(), Some("working" | "attn"));
        if let Some((o, _)) = turn_end(&b, since) {
            if settling.get_or_insert_with(Instant::now).elapsed() >= END_SETTLE {
                break o;
            }
        } else {
            settling = None;
        }
        if b["board"] == "stopped" && (ran || crate::util::system_ms() - since > START_WAIT_MS) {
            break "stopped";
        }
    };
    let mut items: BTreeMap<usize, Value> = BTreeMap::new();
    resnap(app, inst, base, &mut items).await;
    let mut body = body_of(&items, POST_BYTES, true, en);
    if body == "…" {
        body = match outcome {
            "failed" => tr(en, "出错了，没答上来。", "Something went wrong; no answer."),
            "stopped" => tr(en, "已停止。", "Stopped."),
            _ => return Ok(()),
        };
    } else if outcome == "failed" {
        body.push_str(&tr(en, "\n\n（出错了，可能没说完）", "\n\n(Something went wrong; this may be incomplete)"));
    }
    let msg = api.reply(reply_to, "post", &post_content(at, &body), true).await?;
    note_reply(app, &msg, at);
    send_outputs(app, &api, &msg, inst, &items, since).await;
    Ok(())
}

/// 群里的回复：第一段 @ 人，第二段 markdown 正文
fn post_content(at: &[Who], body: &str) -> Value {
    let mut content = Vec::new();
    if !at.is_empty() {
        let mut p: Vec<Value> = at.iter().map(|w| json!({ "tag": "at", "user_id": w.id })).collect();
        p.push(json!({ "tag": "text", "text": " " }));
        content.push(Value::Array(p));
    }
    content.push(json!([{ "tag": "md", "text": body }]));
    json!({ "zh_cn": { "content": content } })
}

/// 这一轮回复里提到的、这一轮新写出来的文件（图片、PDF、文档等）发回去
async fn send_outputs(app: &App, api: &Api, to: &str, inst: &str, items: &BTreeMap<usize, Value>, since: i64) {
    let Ok(Some(row)) = app.store.instance(inst) else { return };
    let texts: Vec<String> = assistant_texts(items).into_iter().map(String::from).collect();
    if texts.is_empty() {
        return;
    }
    let workdir = row.workdir.clone();
    let found = tokio::task::spawn_blocking(move || {
        use crate::chat::codex_artifacts as art;
        art::find(&texts, Path::new(&workdir), &art::system_dirs())
    })
    .await
    .unwrap_or_default();
    let mut sent = 0;
    for (p, _) in found {
        if sent >= OUTPUTS_MAX {
            break;
        }
        let kind = crate::chat::codex_artifacts::kind(&p);
        let Ok(m) = tokio::fs::metadata(&p).await else { continue };
        let fresh = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).is_some_and(|d| d.as_millis() as i64 >= since - 5_000);
        let limit = if kind == "image" { IMAGE_BYTES } else { FILE_BYTES as u64 };
        if kind == "text" || !fresh || m.len() == 0 || m.len() > limit {
            continue;
        }
        let Ok(bytes) = tokio::fs::read(&p).await else { continue };
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let r = if kind == "image" {
            match api.upload_image(&name, bytes).await {
                Ok(k) => api.reply(to, "image", &json!({ "image_key": k }), false).await,
                Err(e) => Err(e),
            }
        } else {
            match api.upload_file(&name, bytes).await {
                Ok(k) => api.reply(to, "file", &json!({ "file_key": k }), false).await,
                Err(e) => Err(e),
            }
        };
        match r {
            Ok(_) => sent += 1,
            Err(e) => {
                app.notify.record_err(&e);
                break;
            }
        }
    }
}

async fn resnap(app: &App, inst: &str, base: usize, items: &mut BTreeMap<usize, Value>) {
    let Ok(snap) = app.chat.snapshot(inst).await else { return };
    let start = snap["start"].as_u64().unwrap_or(0) as usize;
    for (k, it) in snap["items"].as_array().into_iter().flatten().enumerate() {
        if start + k >= base {
            items.insert(start + k, it.clone());
        }
    }
}

fn assistant_texts(items: &BTreeMap<usize, Value>) -> Vec<&str> {
    items
        .values()
        .filter(|it| it["k"] == "assistant")
        .flat_map(|it| it["blocks"].as_array().into_iter().flatten())
        .filter(|b| b["t"] == "text")
        .filter_map(|b| b["text"].as_str().map(str::trim))
        .filter(|t| !t.is_empty())
        .collect()
}

/// 这一轮 AI 说的话分成两段：(过程中说的, 最后那段)。最后那段 = 最后一次调工具之后说的话；
/// “我先查一下”“需要 fetch 一下”这类是过程，飞书里不当回复发（放进折叠的过程里）
fn split_texts(items: &BTreeMap<usize, Value>) -> (Vec<&str>, Vec<&str>) {
    let mut process: Vec<&str> = vec![];
    let mut last: Vec<&str> = vec![];
    for b in items.values().filter(|it| it["k"] == "assistant").flat_map(|it| it["blocks"].as_array().into_iter().flatten()) {
        if b["t"] == "tool_use" {
            process.append(&mut last);
        } else if let Some(t) = b["text"].as_str().map(str::trim).filter(|t| !t.is_empty() && b["t"] == "text") {
            last.push(t);
        }
    }
    // 这一轮以调工具结束（没有最后那段）：用过程里最后一句
    if last.is_empty() {
        if let Some(t) = process.pop() {
            last.push(t);
        }
    }
    (process, last)
}

/// 这一轮给用户的回复（最后那段），按飞书的规矩收拾过（`group`：群里，拍平成一两句）；太长只留最后的
fn body_of(items: &BTreeMap<usize, Value>, max: usize, group: bool, en: bool) -> String {
    let text = split_texts(items).1.join("\n\n");
    if text.is_empty() {
        return "…".into();
    }
    let text = feishu::tidy::reply(&text, group, en);
    let text = if text.len() > max {
        let mut cut = text.len() - max;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        format!("{}\n\n{}", tr(en, "…（前面省略，到看看里看全文）", "… (earlier part omitted; open LookLook to read it all)"), &text[cut..])
    } else {
        text
    };
    card::body_markdown(&text)
}

/// 折叠起来的过程：思考 + 过程中说的话
fn process_of(items: &BTreeMap<usize, Value>) -> String {
    let said = split_texts(items).0.join("\n\n");
    let thinking = thinking_of(items);
    let text = [thinking.as_str(), said.as_str()].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
    if text.len() <= THINK_BYTES * 2 {
        return text;
    }
    let mut cut = THINK_BYTES * 2;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

fn thinking_of(items: &BTreeMap<usize, Value>) -> String {
    let all: Vec<&str> = items
        .values()
        .filter(|it| it["k"] == "assistant")
        .flat_map(|it| it["blocks"].as_array().into_iter().flatten())
        .filter(|b| b["t"] == "thinking")
        .filter_map(|b| b["text"].as_str().map(str::trim))
        .filter(|t| !t.is_empty())
        .collect();
    let text = all.join("\n\n");
    if text.len() <= THINK_BYTES {
        return text;
    }
    let mut cut = THINK_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

fn tool_detail(input: &Value) -> String {
    let s = |k: &str| input[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    let base = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string());
    let raw = s("command")
        .map(|c| c.lines().next().unwrap_or_default().to_string())
        .or_else(|| s("file_path").or(s("notebook_path")).or(s("path")).map(base))
        .or_else(|| s("pattern").or(s("query")).or(s("url")).or(s("description")).or(s("skill")).or(s("title")).map(String::from))
        .unwrap_or_default();
    let mut t: String = raw.chars().take(60).collect();
    if raw.chars().count() > 60 {
        t.push('…');
    }
    t
}

fn steps_of(items: &BTreeMap<usize, Value>) -> Vec<card::Step> {
    let mut steps = Vec::new();
    let mut ids: HashMap<String, usize> = HashMap::new();
    for it in items.values() {
        if it["k"] == "assistant" {
            for b in it["blocks"].as_array().into_iter().flatten().filter(|b| b["t"] == "tool_use") {
                let name = b["name"].as_str().unwrap_or_default();
                let name = name.rsplit("__").next().unwrap_or(name);
                if let Some(id) = b["id"].as_str() {
                    ids.insert(id.into(), steps.len());
                }
                steps.push(card::Step { name: name.into(), detail: tool_detail(&b["input"]), done: false, failed: false });
            }
        } else if it["k"] == "tool_result" {
            if let Some(&n) = it["tool_use_id"].as_str().and_then(|id| ids.get(id)) {
                steps[n].done = true;
                steps[n].failed = it["is_error"] == true;
            }
        }
    }
    steps
}

fn status_line(b: &Value, en: bool) -> String {
    let short = |s: &str| -> String {
        let one = s.lines().next().unwrap_or_default();
        let mut t: String = one.chars().take(80).collect();
        if one.chars().count() > 80 || s.lines().nth(1).is_some() {
            t.push('…');
        }
        card::body_markdown(&t.replace('`', "'"))
    };
    match b["board"].as_str() {
        Some("attn") => tr(en, "在等你回答（问题卡片发在私聊里）", "Waiting for your answer (card in our private chat)"),
        Some("stopped") => tr(en, "正在启动…", "Starting…"),
        _ => match (b["doing"]["tool"].as_str(), b["doing"]["detail"].as_str()) {
            (Some(t), Some(d)) if !d.is_empty() => tr(en, &format!("正在用 {t}：`{}`", short(d)), &format!("Using {t}: `{}`", short(d))),
            (Some(t), _) => tr(en, &format!("正在用 {t}"), &format!("Using {t}")),
            _ => tr(en, "正在思考…", "Thinking…"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(kind: &str, content: Value) -> Value {
        json!({ "message_id": "om_1", "message_type": kind, "content": content.to_string() })
    }

    #[test]
    fn text_from_messages() {
        assert_eq!(message_text(&msg("text", json!({ "text": "  修一下登录页 " }))), "修一下登录页");
        let post = json!({ "title": "需求", "content": [[{ "tag": "text", "text": "看看 " }, { "tag": "a", "text": "这个", "href": "https://x" }], [{ "tag": "code_block", "language": "RUST", "text": "fn main() {}\n" }]] });
        assert_eq!(message_text(&msg("post", post.clone())), "需求\n看看 这个\n```rust\nfn main() {}\n```");
        assert_eq!(message_text(&msg("post", json!({ "zh_cn": post }))), "需求\n看看 这个\n```rust\nfn main() {}\n```");
        assert_eq!(message_text(&msg("image", json!({ "image_key": "k" }))), "");
        let c = json!({ "title": "做完了", "elements": [[{ "tag": "text", "text": "改了 2 个文件" }]] });
        assert_eq!(card_text(&c), "做完了\n改了 2 个文件");
        // 有的消息文字是 HTML 段落
        let html = "<p>@胡挺 已经推到 QA，可以联调了。</p><p>文档：https://x.feishu.cn/wiki/a?b=1&amp;c=2</p>";
        assert_eq!(message_text(&msg("text", json!({ "text": html }))), "@胡挺 已经推到 QA，可以联调了。\n文档：https://x.feishu.cn/wiki/a?b=1&c=2");
        assert_eq!(un_html("if a<b && c>d {}"), "if a<b && c>d {}");
    }

    #[test]
    fn reply_is_last_part() {
        let it = |blocks: Value| json!({ "k": "assistant", "blocks": blocks });
        let items: BTreeMap<usize, Value> = [
            it(json!([{ "t": "text", "text": "我先查一下仓库。" }, { "t": "tool_use", "id": "1", "name": "Bash", "input": {} }])),
            json!({ "k": "tool_result", "tool_use_id": "1" }),
            it(json!([{ "t": "text", "text": "本地没拉到，需要 fetch 一下。" }, { "t": "tool_use", "id": "2", "name": "Bash", "input": {} }])),
            it(json!([{ "t": "thinking", "text": "找到了" }, { "t": "text", "text": "找到了：在 QA 分支上。" }, { "t": "text", "text": "可以联调。" }])),
        ]
        .into_iter()
        .enumerate()
        .collect();
        assert_eq!(body_of(&items, 9999, false, false), "找到了：在 QA 分支上。\n\n可以联调。");
        let p = process_of(&items);
        assert!(p.contains("找到了") && p.contains("我先查一下仓库。") && p.contains("需要 fetch") && !p.contains("可以联调"), "{p}");
        // 以调工具结束：用过程里最后一句
        let items: BTreeMap<usize, Value> = [it(json!([{ "t": "text", "text": "交给会话去做了。" }, { "t": "tool_use", "id": "3", "name": "session_start", "input": {} }]))].into_iter().enumerate().collect();
        assert_eq!(body_of(&items, 9999, false, false), "交给会话去做了。");
        assert_eq!(body_of(&BTreeMap::new(), 9999, false, false), "…");
    }

    #[test]
    fn files_in_messages() {
        let img = |k: &str| Resource { kind: "image".into(), key: k.into(), name: String::new(), msg: "om_1".into() };
        assert_eq!(attachments(&msg("image", json!({ "image_key": "img_1" }))), vec![img("img_1")]);
        let post = json!({ "content": [[{ "tag": "text", "text": "看图" }, { "tag": "img", "image_key": "img_2" }]] });
        assert_eq!(attachments(&msg("post", post)), vec![img("img_2")]);
    }

    #[test]
    fn mentions_and_commands() {
        // 事件里的 mentions：@机器人、@张三、@所有人、@自己
        let ev = json!({ "mentions": [
            { "key": "@_user_1", "id": { "open_id": "ou_bot" }, "name": "看看" },
            { "key": "@_user_2", "id": { "open_id": "ou_zs" }, "name": "张三" },
            { "key": "@_all", "id": { "open_id": "" }, "name": "所有人" },
            { "key": "@_user_3", "id": { "open_id": "ou_me" }, "name": "我" },
        ] });
        assert!(mentions_bot(&ev, "ou_bot"));
        assert_eq!(clean_mentions("@_user_1 帮 @_user_2 看下", &ev["mentions"], "ou_bot"), "帮 @张三 看下");
        assert_eq!(mentioned(&ev, "ou_bot", "ou_me"), vec![Who { id: "ou_zs".into(), name: "张三".into() }]);
        // 开放接口取回的消息：id 是字符串
        let got = json!([{ "key": "@_user_1", "id": "ou_ls", "id_type": "open_id", "name": "李四" }]);
        assert_eq!(clean_mentions("@_user_1 接口挂了？", &got, ""), "@李四 接口挂了？");
        assert!(is_stop("停止。") && is_stop("Stop") && !is_stop("停止那个服务"));
        assert!(is_help("帮助") && !is_help("帮助我看看"));
        assert!(says_no_at("回答一下，别@他") && says_no_at("不用 @ 张三") && !says_no_at("回答并 @ 他"));
    }

    #[test]
    fn merged_mentions_rules() {
        let w = |id: &str, n: &str| Who { id: id.into(), name: n.into() };
        let i = |m: Vec<Who>, no_at: bool| In { id: "om".into(), text: "x".into(), files: vec![], typing: None, mentions: m, group: true, no_at, at: Instant::now() };
        let ins = vec![i(vec![w("ou_a", "")], false), i(vec![w("ou_a", "阿"), w("ou_b", "B")], false)];
        assert_eq!(merged_mentions(&ins), vec![w("ou_a", "阿"), w("ou_b", "B")]);
        let ins = vec![i(vec![w("ou_a", "")], false), i(vec![], true)];
        assert!(merged_mentions(&ins).is_empty());
        let many: Vec<Who> = (0..9).map(|n| w(&format!("ou_{n}"), "")).collect();
        assert_eq!(merged_mentions(&[i(many, false)]).len(), MENTIONS_MAX);
    }

    #[test]
    fn source_and_post() {
        let at = vec![Who { id: "ou_zs".into(), name: "张三".into() }, Who { id: "ou_x".into(), name: String::new() }];
        let s = source_line(true, &at, Some(false), false);
        assert!(s.starts_with("[飞书 · 群聊") && s.contains("@ 张三、被引用的人") && s.contains("飞书 CLI 还没装"), "{s}");
        assert!(s.contains("一到两句"), "{s}");
        assert_eq!(source_line(false, &[], Some(true), false), "[飞书 · 私聊 · 回答简明扼要，不描述过程]");
        let p = post_content(&at, "**好了**");
        assert_eq!(p["zh_cn"]["content"][0][0], json!({ "tag": "at", "user_id": "ou_zs" }));
        assert_eq!(p["zh_cn"]["content"][1][0], json!({ "tag": "md", "text": "**好了**" }));
        assert_eq!(post_content(&[], "x")["zh_cn"]["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn forwarded_history() {
        let items = vec![
            json!({ "message_id": "om_f", "msg_type": "merge_forward", "body": { "content": "Merged and Forwarded Message" } }),
            json!({ "message_id": "om_a", "upper_message_id": "om_f", "msg_type": "text", "sender": { "id": "ou_zs", "sender_type": "user" }, "body": { "content": "{\"text\":\"接口挂了\"}" } }),
            json!({ "message_id": "om_b", "upper_message_id": "om_f", "msg_type": "text", "sender": { "id": "ou_me", "sender_type": "user" }, "body": { "content": "{\"text\":\"我看看\"}" } }),
            json!({ "message_id": "om_s", "upper_message_id": "om_f", "msg_type": "sticker", "body": { "content": "{}" } }),
        ];
        let (t, _) = forwarded("om_f", &items, "ou_me", false);
        assert!(t.contains("**对方**：\n> 接口挂了") && t.contains("**我**：\n> 我看看") && t.contains("[表情]"), "{t}");
    }

    fn test_app() -> App {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.keep();
        crate::ssh_transfer::e2e::app(&home, "http://127.0.0.1:9", "dev1", ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]))
    }

    #[test]
    fn migrate_legacy_team_once() {
        let store = std::sync::Arc::new(Store::memory().unwrap());
        let members = Members::new(store.clone());
        store
            .set(
                "team.settings",
                &json!({ "group_ask": true, "groups": ["oc_old1", "oc_old2"], "per_user_hour": 7, "per_group_hour": 25, "workdir": "/srv/proj" }),
            )
            .unwrap();
        assert!(migrate_legacy_team(&store, &members));
        assert_eq!(members.project_of_group("oc_old1").unwrap().project, "/srv/proj");
        assert_eq!(members.project_of_group("oc_old2").unwrap().project, "/srv/proj");
        let b = get_group_binding(&store, "oc_old1").unwrap();
        assert_eq!((b.per_user_hour, b.per_group_hour), (7, 25));
        assert_eq!(default_rate_limits(&store), (7, 25));
        // 第二次不再重复迁移
        assert!(!migrate_legacy_team(&store, &members));
    }

    #[test]
    fn rate_limit_windows() {
        let bot = Bot::default();
        assert!(bot.check_rate_limit("g1", "u1", 2, 3, 0, false).is_none());
        assert!(bot.check_rate_limit("g1", "u1", 2, 3, 1, false).is_none());
        assert!(bot.check_rate_limit("g1", "u1", 2, 3, 2, false).unwrap().contains("你这个小时问得有点多了"));
        assert!(bot.check_rate_limit("g1", "u2", 2, 3, 3, false).is_none());
        assert!(bot.check_rate_limit("g1", "u3", 2, 3, 4, false).unwrap().contains("这个群这个小时问得有点多了"));
        // 过了一小时窗口放行
        assert!(bot.check_rate_limit("g1", "u1", 2, 3, HOUR_MS + 10, false).is_none());
    }

    #[tokio::test]
    async fn member_added_and_deleted_events() {
        let app = test_app();
        let fake = crate::feishu::fake::Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_m", "sec");
        app.notify.set_test_api("feishu", "cli_m", "sec", std::sync::Arc::new(api));
        notify::save_feishu(&app, Some(&Feishu { app_id: "cli_m".into(), app_secret: "sec".into(), domain: "feishu".into(), open_id: Some("ou_owner".into()), ..Default::default() })).unwrap();
        app.members.bind_group("/repo/a", "oc_group").unwrap();

        on_member_added(&app, &json!({ "chat_id": "oc_group", "users": [{ "user_id": { "open_id": "ou_new1" }, "name": "王五" }] })).await;
        let m = app.members.by_open_id("ou_new1").expect("新进群成员应自动入成员表");
        assert_eq!(m.role, Role::Viewer);
        assert_eq!(m.groups, vec!["oc_group"]);

        on_member_deleted(&app, &json!({ "chat_id": "oc_group", "users": [{ "user_id": { "open_id": "ou_new1" } }] })).await;
        assert!(app.members.by_open_id("ou_new1").is_none(), "退出所有绑定群后应移除");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bound_group_mention_replies_in_thread_and_rate_limits() {
        let app = test_app();
        let fake = crate::feishu::fake::Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_g", "sec");
        app.notify.set_test_api("feishu", "cli_g", "sec", std::sync::Arc::new(api));
        let f = Feishu { app_id: "cli_g".into(), app_secret: "sec".into(), domain: "feishu".into(), open_id: Some("ou_owner".into()), ..Default::default() };
        notify::save_feishu(&app, Some(&f)).unwrap();
        app.members.bind_group("/repo/alpha", "oc_group").unwrap();
        save_group_binding(&app.store, GroupBinding { chat_id: "oc_group".into(), per_user_hour: 1, per_group_hour: 5, ..Default::default() });

        let ev = |id: &str| {
            json!({
                "sender": { "sender_id": { "open_id": "ou_dev" } },
                "message": {
                    "message_id": id,
                    "chat_id": "oc_group",
                    "chat_type": "group",
                    "message_type": "text",
                    "content": json!({ "text": "@_user_1 这个模块怎么用？" }).to_string(),
                    "mentions": [{ "key": "@_user_1", "id": { "open_id": "ou_bot" }, "name": "看看" }],
                }
            })
        };
        // 第 1 次：自动吸收成员、回复在话题里（reply_in_thread = true）
        on_group_message(&app, &f, &ev("om_t1"), "ou_dev").await;
        assert!(app.members.by_open_id("ou_dev").is_some());
        let r1 = fake.reqs().into_iter().find(|r| r.path.contains("/om_t1/reply")).unwrap();
        assert_eq!(r1.json()["reply_in_thread"], json!(true));

        // 第 2 次：命中 per_user_hour=1 限流，也在话题里提示
        on_group_message(&app, &f, &ev("om_t2"), "ou_dev").await;
        let r2 = fake.reqs().into_iter().find(|r| r.path.contains("/om_t2/reply")).unwrap();
        assert_eq!(r2.json()["reply_in_thread"], json!(true));
        assert!(r2.text().contains("你这个小时问得有点多了"));
    }

    #[tokio::test]
    async fn card_click_enforces_role_and_resolves_ask_human() {
        let app = test_app();
        app.members.bind_owner("ou_admin", Some("老板"), None).unwrap();
        app.members.bind_group("/repo/a", "oc_group").unwrap();
        app.members.admit_from_groups("ou_viewer", "产品", "", &["oc_group".into()]).unwrap();

        let click = |open_id: &str, text: Option<&str>| {
            json!({
                "operator": { "open_id": open_id },
                "action": { "form_value": { "text": text.unwrap_or("") } }
            })
        };
        // 建一条真实的共享记忆待确认条目，验证飞书卡片按钮走完整审批链路
        let who = crate::assistant_memory::Actor {
            by: crate::assistant_memory::By::Brain,
            why: "测试共享记忆".into(),
            member_id: Some("ou_viewer".into()),
            project: Some("/repo/a".into()),
            ..Default::default()
        };
        let pend = crate::assistant_memory::apply_in(
            &app.paths,
            crate::assistant_memory::SHARED_SPACE,
            crate::assistant_memory::Edit::Put {
                page: "projects/a".into(),
                text: "---\nname: a\ndescription: 项目 A\npath: /repo/a\n---\n\n测试约定\n".into(),
            },
            &who,
            &[],
        )
        .unwrap()
        .pending
        .unwrap();
        // 非成员点击被拒
        let mem_act = Act { a: MEMORY_APPROVE.into(), p: pend.id.clone(), inst: "/repo/a".into(), ..Default::default() };
        let r_stranger = on_card(&app, &mem_act, &click("ou_stranger", None)).await;
        assert!(r_stranger["toast"]["content"].as_str().unwrap().contains("需要管理员权限"));

        // 协作者（非管理员且非项目负责人）点共享记忆同意被拒
        let r_viewer = on_card(&app, &mem_act, &click("ou_viewer", None)).await;
        assert_eq!(r_viewer["toast"]["type"], "error");
        assert!(r_viewer["toast"]["content"].as_str().unwrap().contains("需要管理员权限"));

        // 协作者点 task_start 被拒（需要成员+）
        let start_act = Act { a: TASK_START.into(), p: "t1".into(), inst: "/repo/a".into(), ..Default::default() };
        let r_start = on_card(&app, &start_act, &click("ou_viewer", None)).await;
        assert_eq!(r_start["toast"]["type"], "error");

        // 管理员点共享记忆同意放行
        let r_admin = on_card(&app, &mem_act, &click("ou_admin", None)).await;
        assert_eq!(r_admin["toast"]["type"], "success");

        // 成员点 ask_human 选项按钮 → 唤醒等待中的 oneshot
        let (q, rx) = app.notify.ask_human.create("上线日？".into(), vec!["周五".into(), "周一".into()], None, "Claude".into(), 60);
        let ask_act = Act { a: ASK_HUMAN_REPLY.into(), p: q.id.clone(), i: Some(1), ..Default::default() };
        let r_ask = on_card(&app, &ask_act, &click("ou_viewer", None)).await;
        assert_eq!(r_ask["toast"]["type"], "success");
        let reply = rx.await.unwrap();
        assert_eq!(reply.answer, "周一");
        assert_eq!(reply.answered_by, "ou_viewer");
    }

    async fn said_text(chat: &std::sync::Arc<crate::chat::Chat>, brain: &str, needle: &str) -> String {
        for _ in 0..40 {
            let snap = chat.snapshot(brain).await.unwrap_or_default();
            if let Some(t) = snap["items"].as_array().into_iter().flatten().filter(|i| i["k"] == "user").filter_map(|i| i["text"].as_str()).find(|t| t.contains(needle)) {
                return t.to_string();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("助理没收到：{needle}");
    }

    /// 端到端（假飞书）：真的 App、真的 Claude Code 当助理的大脑（haiku），飞书是本机的假服务器（`feishu::fake`）。
    /// 要登录好的 claude，会花一点 haiku 额度，默认不跑：
    /// `cargo build && cargo build -p termd --bin looklook-termd && FEISHU_E2E_DIR=<空目录> cargo test feishu_bot_e2e -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn feishu_bot_e2e() {
        use crate::feishu::fake::{Fake, Req};
        use std::sync::Arc;
        let dir = std::env::var("FEISHU_E2E_DIR").expect("FEISHU_E2E_DIR");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("looklook");
        assert!(exe.is_file(), "先 cargo build");
        std::env::set_var("LOOKLOOK_HOOK_EXE", exe);
        let fake = Fake::start().await;
        crate::feishu::TEST_BASE.set(Box::leak(fake.base.clone().into_boxed_str())).unwrap();

        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::discover(Some(home.path().to_path_buf())).unwrap();
        assert!(paths.termd.is_some(), "需要 looklook-termd");
        let store = Arc::new(crate::store::Store::memory().unwrap());
        let shutdown = tokio_util::sync::CancellationToken::new();
        let account = crate::account::test_support::logged_in(store.clone(), paths.clone(), "http://127.0.0.1:9", "dev1", ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]));
        let instances = crate::instances::Instances::new(store.clone(), paths.clone());
        let chat = crate::chat::Chat::new(store.clone(), paths.clone(), instances.clone());
        let ui = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ui_addr = ui.local_addr().unwrap();
        let metrics = crate::metrics::Metrics::new();
        let app: App = Arc::new(crate::gateway::Inner {
            direct: crate::direct_tls::Direct::new(store.clone(), ui_addr.port()),
            shared: std::sync::Arc::new(crate::shared_pcs::SharedPcs::new(store.clone())),
            members: crate::members::Members::new(store.clone()),
            tasks: crate::tasks::Tasks::new(store.clone()),
            translator: crate::translator::Translator::new(store.clone(), paths.home.clone(), metrics.egress.clone()),
            account: account.clone(),
            instances: instances.clone(),
            updater: crate::updater::Updater::new(store.clone(), paths.clone(), account.clone(), shutdown.clone()),
            metrics,
            relay_watch: crate::relay_watch::RelayWatch::new(account.clone()),
            transfers: crate::transfer::Transfers::new(paths.clone()),
            chat: chat.clone(),
            store: store.clone(),
            paths: paths.clone(),
            ui_addr,
            http: crate::gateway::proxy_client(),
            access: std::sync::RwLock::new(crate::gateway::access::AccessConfig::load(&store)),
            limiter: Default::default(),
            resolved: Default::default(),
            lan_ips: vec![],
            remote: Default::default(),
            rtc: Default::default(),
            outbound: Default::default(),
            ssh_transfer: Default::default(),
            sync: Default::default(),
            notify: Default::default(),
            plugins: crate::plugins::Plugins::new(paths.clone(), account.clone(), ""),
        });
        tokio::spawn(crate::gateway::serve(ui, crate::gateway::local_app(app.clone()), shutdown.clone()));
        chat.publish(ui_addr).unwrap();
        tokio::spawn(chat.clone().background());
        tokio::spawn(app.notify.clone().run(app.clone(), shutdown.clone()));
        let mut st = crate::settings::Settings::load(&store);
        st.default_workdir = dir.clone();
        st.save(&store, account.clock.now_ms()).unwrap();
        notify::save_feishu(&app, Some(&Feishu { app_id: "cli_test".into(), app_secret: "secret".into(), domain: "feishu".into(), open_id: Some("ou_me".into()), bound_at: Some(1), callback_ok: true, ..Default::default() })).unwrap();
        for _ in 0..150 {
            if fake.connected.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(fake.connected.load(std::sync::atomic::Ordering::SeqCst), "长连接没连上");
        let msg_ev = |id: &str, chat_type: &str, sender: &str, text: &str, parent: Option<&str>, mentions: Value| {
            json!({
                "schema": "2.0",
                "header": { "event_id": format!("ev-{id}"), "event_type": "im.message.receive_v1" },
                "event": {
                    "sender": { "sender_id": { "open_id": sender } },
                    "message": { "message_id": id, "chat_id": if chat_type == "group" { "oc_group" } else { "oc_dm" }, "chat_type": chat_type, "message_type": "text", "content": json!({ "text": text }).to_string(), "root_id": parent, "parent_id": parent, "mentions": mentions },
                },
            })
        };
        let at_bot = json!([{ "key": "@_user_1", "id": { "open_id": "ou_bot" }, "name": "看看" }]);
        let is_card_update = |r: &Req| r.method == "PUT" && r.path.starts_with("/open-apis/cardkit/v1/cards/") && !r.path.contains("/elements/");
        // 0. 助理没打开：回一句怎么打开
        let before = fake.reqs().len();
        fake.push("event", msg_ev("om_z0", "p2p", "ou_me", "在吗", None, json!([]))).await;
        fake.wait_after(before, "助理没打开的提示", 30, |r| r.path.contains("/om_z0/reply") && r.text().contains("助理还没打开")).await;
        println!("0. 没打开 ok");

        let brain = crate::gateway::assistant::ensure_brain(&app, crate::assistant::Engine::Claude).await.expect("建大脑");
        chat.setting(&brain, "model", "haiku").await.ok();

        // 1. 私聊：交给助理，流式卡片回在这句下面；第一次说话附欢迎卡片
        let before = fake.reqs().len();
        let n = store.instances().unwrap().len();
        fake.push("event", msg_ev("om_a1", "p2p", "ou_me", "只回复一个字：助。不要用任何工具。", None, json!([]))).await;
        fake.wait_after(before, "流式卡片回在这句下", 60, |r| r.path.contains("/om_a1/reply") && r.text().contains("card_id")).await;
        fake.wait_after(before, "欢迎卡片", 30, |r| r.path.contains("/om_a1/reply") && r.text().contains("你好，我是看看助理")).await;
        fake.wait_after(before, "这一轮做完", 240, |r| is_card_update(r) && r.text().contains("已完成")).await;
        assert_eq!(store.instances().unwrap().len(), n, "没开新会话");
        let t = said_text(&chat, &brain, "只回复一个字：助").await;
        assert!(t.starts_with("[飞书 · 私聊"), "{t}");
        tokio::time::sleep(END_SETTLE * 2).await;
        println!("1. 私聊 ok");

        // 2. 群里：别人 @ 机器人（没在等他）→ 私聊转给用户，不在群里回、不进助理；用户引用张三的话再 @ 机器人 → 助理收到引用，回复是 post，@ 张三
        let before = fake.reqs().len();
        fake.push("event", msg_ev("om_x1", "group", "ou_other", "@_user_1 你好", None, at_bot.clone())).await;
        fake.wait_after(before, "别人 @ 机器人转给用户", 30, |r| r.method == "POST" && r.path.contains("receive_id_type=open_id") && r.text().contains("在群里 @ 了助理") && r.text().contains("你好")).await;
        assert!(fake.reqs().iter().skip(before).all(|r| !r.path.contains("om_x1")), "别人 @ 机器人不在群里回");
        fake.push("event", msg_ev("om_x2", "group", "ou_other", "@_user_1 还在吗", None, at_bot.clone())).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(fake.reqs().iter().skip(before).all(|r| !r.text().contains("还在吗")), "同一个人 5 分钟只转一条");
        fake.push("event", msg_ev("om_g1", "group", "ou_me", "@_user_1 只回复三个字：在这里。不要用任何工具。", Some("om_q"), at_bot.clone())).await;
        let post = fake.wait_after(before, "群里的回复（post）", 240, |r| r.path.contains("/om_g1/reply") && r.json()["msg_type"] == "post").await;
        let c = post.content();
        assert_eq!(c["zh_cn"]["content"][0][0], json!({ "tag": "at", "user_id": "ou_zhang" }), "{c}");
        assert!(fake.reqs().iter().skip(before).all(|r| !(r.path.contains("/om_g1/reply") && r.text().contains("card_id"))), "群里不发流式卡片");
        let t = said_text(&chat, &brain, "只回复三个字").await;
        assert!(t.starts_with("[飞书 · 群聊") && t.contains("回答会自动 @ 被引用的人") && t.contains("发布脚本在哪个目录"), "{t}");
        tokio::time::sleep(END_SETTLE * 2).await;
        println!("2. 群里引用 + @ ok");

        // 3. 派出去的活有了结果（直接送一条事件进大脑）：转告回到群里那条，还 @ 张三
        let before = fake.reqs().len();
        let ev = "<looklook-event type=\"turn_end\" session=\"zzzzzzzz\" title=\"测试\" project=\"/tmp\" outcome=\"done\">\n它最后说的：做完了。\n</looklook-event>";
        crate::gateway::assistant::tell_brain_push(&app, ev.to_string(), true).await;
        let post = fake.wait_after(before, "转告回到群里", 240, |r| r.path.contains("/om_g1/reply") && r.json()["msg_type"] == "post").await;
        assert_eq!(post.content()["zh_cn"]["content"][0][0]["user_id"], "ou_zhang");
        tokio::time::sleep(END_SETTLE * 2).await;
        println!("3. 转告 ok");

        // 4. 引用机器人自己的回复追问：沿用那次 @ 的人；说了“别 @”就不 @
        let mine = replies(&app).last().map(|r| r.m.clone()).expect("记下了机器人的回复");
        let before = fake.reqs().len();
        fake.push("event", msg_ev("om_g2", "group", "ou_me", "@_user_1 只回复一个字：好。不要用任何工具。", Some(&mine), at_bot.clone())).await;
        let post = fake.wait_after(before, "追问的回复", 240, |r| r.path.contains("/om_g2/reply") && r.json()["msg_type"] == "post").await;
        assert_eq!(post.content()["zh_cn"]["content"][0][0]["user_id"], "ou_zhang");
        tokio::time::sleep(END_SETTLE * 2).await;
        let before = fake.reqs().len();
        fake.push("event", msg_ev("om_g3", "group", "ou_me", "@_user_1 只回复一个字：嗯，别@他。不要用任何工具。", Some("om_q"), at_bot.clone())).await;
        let post = fake.wait_after(before, "别 @ 的回复", 240, |r| r.path.contains("/om_g3/reply") && r.json()["msg_type"] == "post").await;
        assert_eq!(post.content()["zh_cn"]["content"][0][0]["tag"], "md", "说了别 @ 就不 @");
        tokio::time::sleep(END_SETTLE * 2).await;
        println!("4. 追问 / 别 @ ok");

        // 4b. 等着的事：用户在群里交代“等张三做好登录接口就接”（@ 了张三，看看认得他）→ 助理 wait_add；
        //     张三 @ 机器人说好了 → 私聊告诉用户有动静，助理这一轮回到张三那条下面并 @ 他
        let before = fake.reqs().len();
        let at_bot_zhang = json!([{ "key": "@_user_1", "id": { "open_id": "ou_bot" }, "name": "看看" }, { "key": "@_user_2", "id": { "open_id": "ou_zhang" }, "name": "张三" }]);
        fake.push("event", msg_ev("om_w1", "group", "ou_me", "@_user_1 等 @_user_2 把登录接口做好，好了你就直接接上（测试：到时候只在群里回一句“收到”，别开会话）。现在用 wait_add 记下来，回我一个字：好。", None, at_bot_zhang)).await;
        fake.wait_after(before, "交代等着的事的回复", 240, |r| r.path.contains("/om_w1/reply") && r.json()["msg_type"] == "post").await;
        let w = crate::assistant::waits(&store).into_iter().next().expect("助理记下了等着的事");
        assert_eq!(w.who.as_ref().map(|x| x.id.as_str()), Some("ou_zhang"), "{w:?}");
        assert_eq!(w.chat.as_deref(), Some("oc_group"));
        tokio::time::sleep(END_SETTLE * 2).await;
        let before = fake.reqs().len();
        fake.push("event", msg_ev("om_w2", "group", "ou_zhang", "@_user_1 登录接口好了，在 /api/login", None, at_bot.clone())).await;
        fake.wait_after(before, "私聊告诉用户有动静", 30, |r| r.method == "POST" && r.path.contains("receive_id_type=open_id") && r.text().contains("有动静了")).await;
        let post = fake.wait_after(before, "助理回到张三那条下面", 240, |r| r.path.contains("/om_w2/reply") && r.json()["msg_type"] == "post").await;
        assert_eq!(post.content()["zh_cn"]["content"][0][0]["user_id"], "ou_zhang");
        let t = said_text(&chat, &brain, "登录接口好了").await;
        assert!(t.starts_with("<looklook-event type=\"wait\"") && t.contains("张三在飞书群里 @ 了你"), "{t}");
        tokio::time::sleep(END_SETTLE * 2).await;
        println!("4b. 等着的事 ok");

        // 5. 帮助卡片；关掉机器人后只回一句怎么打开
        let before = fake.reqs().len();
        fake.push("event", msg_ev("om_h", "p2p", "ou_me", "帮助", None, json!([]))).await;
        fake.wait_after(before, "帮助卡片", 30, |r| r.path.contains("/om_h/reply") && r.text().contains("飞书 CLI")).await;
        let mut s = crate::assistant::settings(&store);
        s.feishu = false;
        crate::assistant::save_settings(&store, s).unwrap();
        fake.push("event", msg_ev("om_off", "p2p", "ou_me", "在吗", None, json!([]))).await;
        fake.wait_after(before, "关着的提示", 30, |r| r.path.contains("/om_off/reply") && r.text().contains("没有打开")).await;
        println!("5. 帮助 / 开关 ok");
        shutdown.cancel();
        for row in store.instances().unwrap() {
            let _ = instances.stop(&row.id).await;
        }
    }
}

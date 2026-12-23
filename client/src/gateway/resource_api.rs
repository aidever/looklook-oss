//! 资源守护接口（网页端操作，docs/RESOURCE_GUARDIAN_DESIGN_2026-12-22.md）：
//! - `GET  /api/resource/status`        — 轻量状态、活跃告警、配置与审计流水（供 `inapp.jsx` 与 `System.jsx` 使用）
//! - `POST /api/resource/scan`          — 立即体检（LookLook 托管域 + 整机外部域联合快照）
//! - `POST /api/resource/execute`       — 执行白名单清理动作并返回复测实际释放量
//! - `POST /api/resource/ask-assistant` — 将当前资源快照送入 LookLook 助理大脑做进一步分析/排障
//! - `POST /api/resource/snooze`        — 静默提醒 N 分钟
//! - `PUT  /api/resource/config`        — 切换影子模式 / 自动 L0、增删本机豁免清单

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use axum::extract::State;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::App;
use crate::error::LocalError;
use crate::members::{self, Caller, Perm};
use crate::resource_guardian as rg;

type R<T> = Result<T, LocalError>;

const MAX_EXEC_ITEMS: usize = 32;
const MAX_EXEMPT_ITEMS: usize = 100;
const MAX_FIELD_LEN: usize = 512;
const ASK_COOLDOWN_MS: i64 = 15_000;

static ASK_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_ASK_MS: AtomicI64 = AtomicI64::new(0);

struct AskGuard;
impl Drop for AskGuard {
    fn drop(&mut self) {
        ASK_IN_FLIGHT.store(false, Ordering::Release);
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/resource/status", get(status))
        .route("/resource/scan", post(scan))
        .route("/resource/execute", post(execute))
        .route("/resource/ask-assistant", post(ask_assistant))
        .route("/resource/snooze", post(snooze))
        .route("/resource/config", put(put_config))
}

async fn status(State(app): State<App>, caller: Caller) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    Ok(Json(rg::status_view(&app.store)))
}

async fn scan(State(app): State<App>, caller: Caller) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let snap = rg::collect_snapshot(&app).await;
    Ok(Json(json!({
        "snapshot": snap,
        "config": rg::load_config(&app.store),
        "audit": rg::load_audit(&app.store),
    })))
}

#[derive(Deserialize)]
struct ExecBody {
    items: Vec<rg::ExecuteItem>,
}

async fn execute(State(app): State<App>, caller: Caller, Json(body): Json<ExecBody>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    if body.items.is_empty() {
        return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "请选择至少一项清理目标"));
    }
    if body.items.len() > MAX_EXEC_ITEMS {
        return Err(LocalError::new("INVALID_ARGUMENT").with("detail", format!("单次最多执行 {MAX_EXEC_ITEMS} 项清理")));
    }
    let mut seen = HashSet::new();
    let mut deduped = Vec::with_capacity(body.items.len());
    for mut it in body.items {
        it.target = it.target.trim().to_string();
        if it.target.is_empty() || it.target.len() > MAX_FIELD_LEN {
            return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "清理目标路径/标识长度不合法"));
        }
        if it.title.chars().count() > 200 {
            it.title = it.title.chars().take(200).collect();
        }
        if seen.insert((format!("{:?}", it.action), it.target.clone())) {
            deduped.push(it);
        }
    }
    let outcome = rg::execute_actions(&app, "web", &deduped).await;
    let ok_n = outcome.results.iter().filter(|r| r.ok).count();
    if ok_n > 0 {
        let note = format!(
            "用户在网页端执行了 {ok_n} 项资源清理（内存变化 {}，磁盘变化 {}）。",
            rg::fmt_bytes(outcome.mem_freed_bytes.max(0) as u64),
            rg::fmt_bytes(outcome.disk_freed_bytes.max(0) as u64)
        );
        super::assistant::notify_resource(&app, false, "网页端资源清理记录", &note).await;
    }
    Ok(Json(json!({
        "outcome": outcome,
        "audit": rg::load_audit(&app.store),
    })))
}

#[derive(Deserialize, Default)]
struct AskBody {
    #[serde(default)]
    question: String,
}

async fn ask_assistant(State(app): State<App>, caller: Caller, body: Option<Json<AskBody>>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let now = crate::util::system_ms();
    let prev = LAST_ASK_MS.load(Ordering::Acquire);
    if now.saturating_sub(prev) < ASK_COOLDOWN_MS {
        return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "请求过于频繁，请 15 秒后再发起 AI 排查"));
    }
    if ASK_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "已有资源排查请求正在处理中，请稍候"));
    }
    let _guard = AskGuard;

    let snap = rg::collect_snapshot(&app).await;
    if snap.host.low_memory_guard {
        return Err(LocalError::new("INVALID_ARGUMENT").with(
            "detail",
            "当前整机可用内存低于 2 GB，已触发低内存硬熔断禁止唤醒助理进程；请先在下方直接执行确定性清理释放内存",
        ));
    }
    let extra: String = body
        .map(|b| rg::sanitize_inline(b.0.question.trim()).chars().take(500).collect())
        .unwrap_or_default();
    let mut text = rg::format_for_assistant(&snap);
    if !extra.is_empty() {
        text.push_str(&format!("\n用户补充说明：{extra}"));
    }
    let sent = super::assistant::notify_resource(&app, true, "网页端发起资源体检与清理", &text).await;
    if !sent {
        return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "请先在侧边栏启用 LookLook 助理后再发起 AI 排查"));
    }
    LAST_ASK_MS.store(crate::util::system_ms(), Ordering::Release);
    Ok(Json(json!({ "sent": true, "scanned_at": snap.scanned_at })))
}

#[derive(Deserialize)]
struct SnoozeBody {
    #[serde(default = "default_snooze_mins")]
    minutes: u32,
}
fn default_snooze_mins() -> u32 {
    120
}

async fn snooze(State(app): State<App>, caller: Caller, Json(body): Json<SnoozeBody>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let mut cfg = rg::load_config(&app.store);
    let mins = body.minutes.clamp(1, 24 * 60);
    cfg.snooze_until_ms = crate::util::system_ms() + i64::from(mins) * 60_000;
    rg::save_config(&app.store, &cfg).map_err(|e| LocalError::new("INTERNAL").with("detail", e))?;
    Ok(Json(json!({ "config": cfg })))
}

#[derive(Deserialize)]
struct ConfigPatch {
    enabled: Option<bool>,
    auto_l0: Option<bool>,
    idle_protect_mins: Option<u32>,
    add_exempt_session: Option<String>,
    remove_exempt_session: Option<String>,
    add_exempt_path: Option<String>,
    remove_exempt_path: Option<String>,
    add_exempt_proc: Option<String>,
    remove_exempt_proc: Option<String>,
    clear_snooze: Option<bool>,
}

async fn put_config(State(app): State<App>, caller: Caller, Json(patch): Json<ConfigPatch>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let mut cfg = rg::load_config(&app.store);
    if let Some(v) = patch.enabled {
        cfg.enabled = v;
    }
    if let Some(v) = patch.auto_l0 {
        cfg.auto_l0 = v;
    }
    if let Some(v) = patch.idle_protect_mins {
        cfg.idle_protect_mins = v.clamp(5, 7 * 24 * 60);
    }
    if patch.clear_snooze == Some(true) {
        cfg.snooze_until_ms = 0;
    }
    if let Some(raw) = patch.add_exempt_session {
        let s = raw.trim().to_string();
        if !s.is_empty() {
            if s.len() > MAX_FIELD_LEN || cfg.exempt_sessions.len() >= MAX_EXEMPT_ITEMS {
                return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "豁免会话数量或长度超出上限"));
            }
            if !cfg.exempt_sessions.contains(&s) {
                cfg.exempt_sessions.push(s);
            }
        }
    }
    if let Some(raw) = patch.remove_exempt_session {
        let s = raw.trim();
        cfg.exempt_sessions.retain(|x| x.trim() != s);
    }
    if let Some(raw) = patch.add_exempt_path {
        let s = raw.trim().to_string();
        if !s.is_empty() {
            if s.len() > MAX_FIELD_LEN || cfg.exempt_paths.len() >= MAX_EXEMPT_ITEMS {
                return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "豁免路径数量或长度超出上限"));
            }
            if !s.starts_with("docker:") && Path::new(&s).parent().is_none() {
                return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "禁止将根目录添加到豁免路径"));
            }
            if !cfg.exempt_paths.contains(&s) {
                cfg.exempt_paths.push(s);
            }
        }
    }
    if let Some(raw) = patch.remove_exempt_path {
        let s = raw.trim();
        cfg.exempt_paths.retain(|x| x.trim() != s);
    }
    if let Some(raw) = patch.add_exempt_proc {
        let s = raw.trim().to_string();
        if !s.is_empty() {
            if s.len() > MAX_FIELD_LEN || cfg.exempt_procs.len() >= MAX_EXEMPT_ITEMS {
                return Err(LocalError::new("INVALID_ARGUMENT").with("detail", "豁免进程数量或长度超出上限"));
            }
            if !cfg.exempt_procs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                cfg.exempt_procs.push(s);
            }
        }
    }
    if let Some(raw) = patch.remove_exempt_proc {
        let s = raw.trim();
        cfg.exempt_procs.retain(|x| !x.trim().eq_ignore_ascii_case(s));
    }
    rg::save_config(&app.store, &cfg).map_err(|e| LocalError::new("INTERNAL").with("detail", e))?;
    Ok(Json(json!({ "config": cfg })))
}

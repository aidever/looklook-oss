//! 个人通知设置接口：仅保留纯单向 Webhook（企微/钉钉/飞书自定义 Webhook/Bark/ntfy 等）与通知规则。
//! 飞书企业应用与团队群通知已上云至 `looklook-server/channel/`。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::App;
use crate::error::LocalError;
use crate::notify::{self, Rules};
use crate::push::{self, Hook, Kind};

type R<T> = Result<T, LocalError>;

fn view(app: &App) -> Value {
    let st = app.notify.status();
    json!({
        "rules": notify::load_rules(&app.store),
        "status": st,
        "hooks": notify::load_hooks(&app.store).iter().map(|h| json!({
            "id": h.id,
            "kind": h.kind,
            "name": h.name,
            "target": h.masked(),
            "has_secret": !h.secret.is_empty(),
            "status": app.notify.hook_status(&h.id),
        })).collect::<Vec<_>>(),
    })
}

/// 看看的页面在前台：这段时间外部通知先不发（规则 `fg_quiet`）
pub async fn foreground(State(app): State<App>) -> StatusCode {
    app.notify.foreground();
    StatusCode::NO_CONTENT
}

pub async fn get(State(app): State<App>) -> Json<Value> {
    Json(view(&app))
}

pub async fn put_rules(State(app): State<App>, Json(mut r): Json<Rules>) -> R<Json<Value>> {
    r.muted.retain(|m| !m.is_empty() && m.len() <= 1024);
    r.muted.sort();
    r.muted.dedup();
    r.muted.truncate(200);
    if !matches!(r.lang.as_str(), "zh-CN" | "en-US") {
        r.lang = "zh-CN".into();
    }
    if r.quiet.as_ref().is_some_and(|q| !q.valid()) {
        return Err(LocalError::invalid("quiet", "invalid"));
    }
    if !matches!(r.done_batch, 0 | 10 | 30 | 60) {
        return Err(LocalError::invalid("done_batch", "invalid"));
    }
    r.stall_min = r.stall_min.min(240);
    notify::save_rules(&app, &r)?;
    Ok(Json(view(&app)))
}

#[derive(Deserialize)]
pub struct HookReq {
    /// 改已有的一项时带上；不带 = 新加
    #[serde(default)]
    id: Option<String>,
    kind: Kind,
    /// 改的时候不传 = 不变
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    name: String,
}

/// 加一个只通知的渠道，或者改名字、换地址
pub async fn put_hook(State(app): State<App>, Json(req): Json<HookReq>) -> R<Json<Value>> {
    let mut hooks = notify::load_hooks(&app.store);
    let old = req.id.as_ref().and_then(|id| hooks.iter().find(|h| &h.id == id).cloned());
    if req.id.is_some() && old.is_none() {
        return Err(LocalError::new("NOT_FOUND"));
    }
    let trim = |s: Option<String>| s.map(|s| s.trim().to_string());
    let same_kind = old.as_ref().is_some_and(|o| o.kind == req.kind);
    let target = trim(req.target).filter(|s| !s.is_empty()).or_else(|| old.as_ref().filter(|_| same_kind).map(|o| o.target.clone())).unwrap_or_default();
    let secret = match trim(req.secret) {
        Some(s) => s,
        None => old.as_ref().filter(|_| same_kind).map(|o| o.secret.clone()).unwrap_or_default(),
    };
    let id = old.as_ref().map(|o| o.id.clone()).unwrap_or_else(|| format!("h{:x}", rand::random::<u32>()));
    let h = Hook { id, kind: req.kind, target, secret, name: req.name.trim().chars().take(40).collect() };
    h.validate().map_err(|f| LocalError::invalid(f, "invalid"))?;
    match hooks.iter().position(|x| x.id == h.id) {
        Some(i) => hooks[i] = h,
        None if hooks.len() >= push::MAX_HOOKS => return Err(LocalError::invalid("hooks", "max")),
        None => hooks.push(h),
    }
    notify::save_hooks(&app, &hooks)?;
    Ok(Json(view(&app)))
}

pub async fn delete_hook(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let mut hooks = notify::load_hooks(&app.store);
    hooks.retain(|h| h.id != id);
    notify::save_hooks(&app, &hooks)?;
    Ok(Json(view(&app)))
}

pub async fn test_hook(State(app): State<App>, Path(id): Path<String>) -> R<StatusCode> {
    app.notify.test_hook(&app, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

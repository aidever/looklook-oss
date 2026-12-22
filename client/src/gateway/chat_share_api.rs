//! 会话实时只读分享与统一分享基址接口：
//! - `GET /api/share/origins`：返回本机对外可达的分享基址列表（供会话分享、文档分享共用）
//! - `POST /api/chat/shares`、`GET /api/chat/shares`、`DELETE /api/chat/shares/{token}`：管理实时围观链接
//! - 公开只读围观（免登录、免访问码）：
//!   - `GET /s/chat/{token}`：落地页（交 SPA 渲染 `ChatShareView`）
//!   - `GET /api/chat/public/{token}`：初始快照 + 分享元数据
//!   - `GET /api/chat/public/{token}/events`：SSE 实时围观流
//!   - `GET /api/chat/public/{token}/history`：向前翻页历史
//!   - `GET /api/chat/public/{token}/image`：用户消息图片只读代理

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::chat_share;
use crate::error::LocalError;
use crate::gateway::App;
use crate::members::{self, Caller, Perm};
use crate::settings::Settings;
use crate::share_origin;

type R<T> = Result<T, LocalError>;

pub const PUBLIC_PAGE_PREFIX: &str = "/s/chat/";
pub const PUBLIC_API_PREFIX: &str = "/api/chat/public/";

/// 挂在 `/api` 下的路由
pub fn routes() -> Router<App> {
    Router::new()
        .route("/share/origins", get(get_share_origins))
        .route("/chat/shares", get(list_shares).post(create_share))
        .route("/chat/shares/{token}", delete(revoke_share))
        .route("/chat/public/{token}", get(public_snapshot))
        .route("/chat/public/{token}/events", get(public_events))
        .route("/chat/public/{token}/history", get(public_history))
        .route("/chat/public/{token}/image", get(public_image))
}

/// 挂在根路由上的公开实时围观页 `/s/chat/{token}`
pub fn public_routes() -> Router<App> {
    Router::new().route("/s/chat/{token}", get(public_page))
}

// ---------------- 统一对外分享基址 ----------------

async fn get_share_origins(State(app): State<App>) -> R<Json<Value>> {
    let origins = share_origin::resolve_origins(&app);
    let device_name = Settings::load(&app.store).device_name();
    let feishu_enabled = crate::notify::load_feishu(&app.store).is_some();
    Ok(Json(json!({
        "origins": origins,
        "device_name": device_name,
        "feishu_enabled": feishu_enabled,
    })))
}

// ---------------- 会话分享管理 ----------------

#[derive(Deserialize)]
struct CreateShareReq {
    instance_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default = "default_true")]
    include_tools: bool,
    /// 有效小时数（`None` 或 `<= 0` 表示永久）
    #[serde(default)]
    ttl_hours: Option<i64>,
}

fn default_true() -> bool {
    true
}

async fn create_share(State(app): State<App>, caller: Caller, Json(req): Json<CreateShareReq>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::WriteSession(&req.instance_id))?;
    // 确认会话存在
    let _ = app.instances.get(&req.instance_id).await?;
    let share = chat_share::create_share(
        &app.store,
        &req.instance_id,
        req.title.as_deref(),
        req.agent.as_deref(),
        req.include_tools,
        caller.id(),
        req.ttl_hours,
    )?;
    let path = format!("{PUBLIC_PAGE_PREFIX}{}", share.token);
    Ok(Json(json!({ "share": share, "path": path })))
}

#[derive(Deserialize)]
struct ListSharesQuery {
    instance_id: String,
}

async fn list_shares(State(app): State<App>, caller: Caller, Query(q): Query<ListSharesQuery>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::ReadSession(&q.instance_id))?;
    let items = chat_share::list_shares(&app.store, &q.instance_id)?;
    Ok(Json(json!({ "items": items })))
}

async fn revoke_share(State(app): State<App>, caller: Caller, AxPath(token): AxPath<String>) -> R<StatusCode> {
    let share = chat_share::get_share(&app.store, &token)?.ok_or_else(LocalError::not_found)?;
    if share.created_by != caller.id() {
        members::require(&app, &caller, Perm::WriteSession(&share.instance_id))?;
    }
    chat_share::revoke_share(&app.store, &token)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------- 公开只读过滤 ----------------

fn keep_public_item(item: &Value, include_tools: bool) -> bool {
    if include_tools {
        return true;
    }
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    !matches!(kind, "tool" | "thinking" | "subagent" | "bash")
}

fn filter_items_array(val: &mut Value, include_tools: bool) {
    if include_tools {
        return;
    }
    if let Some(arr) = val.as_array_mut() {
        arr.retain(|item| keep_public_item(item, false));
    }
}

/// 剥离只读围观页不需要的本机敏感状态字段（如 cwd / worktree / dialog / limit / permission）
fn sanitize_status(status: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in ["phase", "agent", "model", "version", "online"] {
        if let Some(v) = status.get(k) {
            out.insert(k.to_string(), v.clone());
        }
    }
    Value::Object(out)
}

fn sanitize_snapshot(mut snap: Value, include_tools: bool) -> Value {
    if let Some(obj) = snap.as_object_mut() {
        if let Some(items) = obj.get_mut("items") {
            filter_items_array(items, include_tools);
        }
        if let Some(st) = obj.get("status").cloned() {
            obj.insert("status".into(), sanitize_status(&st));
        }
        // 移除不需要暴露给公开围观者的本机控制字段
        for drop_key in ["cwd", "worktree", "permission", "dialog", "limit", "agy_quota", "agy_switched", "other"] {
            obj.remove(drop_key);
        }
    }
    snap
}

// ---------------- 公开实时只读围观接口 ----------------

async fn public_page(State(app): State<App>, AxPath(token): AxPath<String>) -> Response {
    let share = match chat_share::get_active_share(&app.store, &token) {
        Ok(Some(s)) => s,
        _ => return (StatusCode::NOT_FOUND, "会话分享链接不存在、已过期或已撤销 / Chat share link not found, expired, or revoked").into_response(),
    };
    let spa = super::assets::ui(Uri::from_static("/")).await;
    if spa.status().is_success() {
        return spa;
    }
    let title = if share.title.is_empty() { "Looklook" } else { &share.title };
    let html = format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title></head><body><h1>{}</h1><p>只读实时围观页需要构建前端资源。</p></body></html>",
        esc_html(title),
        esc_html(title),
    );
    let mut r = (StatusCode::OK, html).into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'"));
    r
}

async fn public_snapshot(State(app): State<App>, AxPath(token): AxPath<String>) -> R<Json<Value>> {
    let share = chat_share::get_active_share(&app.store, &token)?.ok_or_else(LocalError::not_found)?;
    let snap = app.chat.snapshot(&share.instance_id).await?;
    let sanitized = sanitize_snapshot(snap, share.include_tools);
    Ok(Json(json!({
        "share": {
            "token": share.token,
            "title": share.title,
            "agent": share.agent,
            "include_tools": share.include_tools,
            "created_at": share.created_at,
            "expires_at": share.expires_at,
        },
        "snapshot": sanitized,
    })))
}

async fn public_events(State(app): State<App>, AxPath(token): AxPath<String>) -> R<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>> {
    let share = chat_share::get_active_share(&app.store, &token)?.ok_or_else(LocalError::not_found)?;
    let include_tools = share.include_tools;
    let store = app.store.clone();
    let token_check = token.clone();
    let raw_stream = super::chat::feed(app, share.instance_id).await?;

    let stream = futures_util::stream::unfold(
        (Box::pin(raw_stream), store, token_check, include_tools, false),
        |(mut s, store, token, include_tools, ended)| async move {
            if ended {
                return None;
            }
            let (ev, data) = s.next().await?;
            // 每次推送前校验链接是否已被撤销或过期
            if !matches!(chat_share::get_active_share(&store, &token), Ok(Some(_))) {
                return Some((Ok(SseEvent::default().event("revoked").data("{}")), (s, store, token, include_tools, true)));
            }
            let filtered = match ev {
                "snapshot" => serde_json::from_str::<Value>(&data)
                    .map(|v| sanitize_snapshot(v, include_tools).to_string())
                    .unwrap_or(data),
                "status" => serde_json::from_str::<Value>(&data)
                    .map(|v| sanitize_status(&v).to_string())
                    .unwrap_or(data),
                "items" if !include_tools => serde_json::from_str::<Value>(&data)
                    .map(|mut v| {
                        if let Some(items) = v.get_mut("items") {
                            filter_items_array(items, false);
                        }
                        v.to_string()
                    })
                    .unwrap_or(data),
                _ => data,
            };
            Some((Ok(SseEvent::default().event(ev).data(filtered)), (s, store, token, include_tools, false)))
        },
    );

    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[derive(Deserialize)]
struct HistoryQuery {
    before: usize,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    crate::chat::SNAPSHOT_ITEMS
}

async fn public_history(State(app): State<App>, AxPath(token): AxPath<String>, Query(q): Query<HistoryQuery>) -> R<Json<Value>> {
    let share = chat_share::get_active_share(&app.store, &token)?.ok_or_else(LocalError::not_found)?;
    let mut hist = app.chat.history(&share.instance_id, q.before, q.limit).await?;
    if !share.include_tools {
        if let Some(items) = hist.get_mut("items") {
            filter_items_array(items, false);
        }
    }
    Ok(Json(hist))
}

#[derive(Deserialize)]
struct ImageQuery {
    key: String,
    #[serde(default)]
    n: usize,
}

async fn public_image(State(app): State<App>, AxPath(token): AxPath<String>, Query(q): Query<ImageQuery>) -> R<Response> {
    let share = chat_share::get_active_share(&app.store, &token)?.ok_or_else(LocalError::not_found)?;
    let (mime, bytes) = app.chat.user_image(&share.instance_id, &q.key, q.n).await?;
    let mut res = (StatusCode::OK, [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "private, max-age=86400")], bytes).into_response();
    res.headers_mut().insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    Ok(res)
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::members::Role;

    #[test]
    fn share_mutation_requires_write_session_not_just_read() {
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[23u8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "sharedev", key);
        let inv1 = app.members.create_invite(Role::Member, members::OWNER, members::INVITE_TTL_MS).unwrap();
        let m1 = app.members.use_invite(&inv1.token, "ou_m1", "成员1", "").unwrap();
        let inv2 = app.members.create_invite(Role::Member, members::OWNER, members::INVITE_TTL_MS).unwrap();
        let m2 = app.members.use_invite(&inv2.token, "ou_m2", "成员2", "").unwrap();

        let c1 = Caller { member: m1, solo: false, via: members::Via::Cookie };
        let c2 = Caller { member: m2, solo: false, via: members::Via::Cookie };
        app.instances.set_created_by("sess1", c1.id()).unwrap();

        // 非会话主人成员对他人非私有会话仅可读、不可写（不能公开分享）
        assert!(members::can(&app, &c2, Perm::ReadSession("sess1")));
        assert!(!members::can(&app, &c2, Perm::WriteSession("sess1")));
        assert!(members::can(&app, &c1, Perm::WriteSession("sess1")));
    }
}

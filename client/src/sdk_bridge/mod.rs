//! Bidirectional SDK ↔ API protocol bridge.
//!
//! Exposes standard Anthropic Messages API (`/bridge/claude/...`) and OpenAI Responses API
//! (`/bridge/codex/...`) endpoints on Looklook Gateway, backed by cloud native `claude`
//! (`stream-json` + in-process SDK MCP tools) and cloud native `codex app-server`
//! (`isolatedDynamicTools` + `dynamicTools` + `experimentalRawEvents`).
//!
//! Local native Claude Code and Codex CLIs connect directly (LAN, public HTTPS, or relay)
//! with an issued temporary key; all built-in tools are disabled on the cloud side and
//! mirrored as RPC tools so tool execution, permissions, Skills, and local MCP stay local
//! while model auth and inference stay on the cloud machine.

pub mod claude;
pub mod codex;
pub mod keys;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde_json::{json, Value};

use crate::actor::{Actor, Perm};
use crate::error::LocalError;
use crate::gateway::App;
use crate::store::Store;

use self::keys::{AuthError, BridgeAgent, BridgeKey, IssueKeyReq, KeyStore};

pub const BRIDGE_PREFIX: &str = "/bridge/";

#[derive(Debug, Clone, Serialize)]
pub struct BridgeSessionInfo {
    pub id: String,
    pub agent: BridgeAgent,
    pub key_id: String,
    pub model: String,
    pub turns: u64,
    pub pending_tools: usize,
    pub last_active_secs_ago: u64,
}

#[derive(Clone, Default)]
pub struct RuntimeOverrides {
    pub claude_bin: Option<PathBuf>,
    pub claude_env: Vec<(String, String)>,
    pub codex_bin: Option<PathBuf>,
    pub codex_args: Vec<String>,
    pub codex_env: Vec<(String, String)>,
}

pub struct SdkBridge {
    pub keys: Arc<KeyStore>,
    pub claude: Arc<claude::ClaudeBridge>,
    pub codex: Arc<codex::CodexBridge>,
}

impl SdkBridge {
    pub fn new(store: Arc<Store>, home: PathBuf) -> Arc<Self> {
        Self::with_overrides(Some(store), home, RuntimeOverrides::default())
    }

    pub fn with_overrides(
        store: Option<Arc<Store>>,
        home: PathBuf,
        overrides: RuntimeOverrides,
    ) -> Arc<Self> {
        let keys = Arc::new(KeyStore::open(&home));
        let claude = claude::ClaudeBridge::new(
            store.clone(),
            home.clone(),
            overrides.claude_bin.clone(),
            overrides.claude_env.clone(),
        );
        let codex = codex::CodexBridge::new(
            store,
            home,
            overrides.codex_bin,
            overrides.codex_args,
            overrides.codex_env,
        );
        Arc::new(Self {
            keys,
            claude,
            codex,
        })
    }

    /// Data-plane routes mounted directly on the gateway root (`/bridge/...`).
    /// Self-authenticated by issued temporary bridge keys (`x-api-key` or `Authorization: Bearer`).
    pub fn data_routes() -> Router<App> {
        Router::new()
            .route("/bridge/claude/v1/messages", post(claude_messages))
            .route("/bridge/claude/v1/messages/count_tokens", post(claude_count_tokens))
            .route("/bridge/claude/v1/models", get(claude_models))
            .route("/bridge/codex/responses", post(codex_responses))
            .route("/bridge/codex/responses/input_tokens", post(codex_input_tokens))
            .route("/bridge/codex/models", get(codex_models))
    }

    /// Control-plane routes mounted under `/api/bridge/...` (Owner/Manage only).
    pub fn api_routes() -> Router<App> {
        Router::new()
            .route("/bridge/meta", get(get_meta))
            .route("/bridge/keys", get(list_keys).post(issue_key))
            .route("/bridge/keys/{id}", delete(revoke_key))
            .route("/bridge/sessions", get(list_sessions))
            .route("/bridge/sessions/{id}", delete(close_session))
    }

    pub async fn close_key_sessions(&self, key_id: &str) {
        self.claude.close_by_key(key_id).await;
        self.codex.close_by_key(key_id).await;
    }

    pub async fn list_sessions(&self) -> Vec<BridgeSessionInfo> {
        let mut out = self.claude.list_sessions().await;
        out.extend(self.codex.list_sessions().await);
        out
    }

    pub async fn close_session(&self, id: &str) -> bool {
        self.claude.close_session(id).await || self.codex.close_session(id).await
    }
}

/// Extract bearer or x-api-key token and reject browser CSRF requests carrying `Origin`.
pub(crate) fn extract_bridge_token(headers: &HeaderMap) -> Result<String, AuthError> {
    if headers.contains_key("origin") {
        return Err(AuthError::InvalidToken);
    }
    if let Some(v) = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
    {
        return Ok(v.trim().to_string());
    }
    if let Some(v) = headers.get("x-api-key").and_then(|h| h.to_str().ok()) {
        return Ok(v.trim().to_string());
    }
    Err(AuthError::InvalidToken)
}

fn auth_error_response(agent: BridgeAgent, err: AuthError) -> Response {
    let (status, code, msg) = match err {
        AuthError::InvalidToken => (StatusCode::UNAUTHORIZED, "authentication_error", "Invalid bridge API key"),
        AuthError::WrongAgent => (StatusCode::FORBIDDEN, "permission_error", "Bridge key is not valid for this agent"),
        AuthError::Revoked => (StatusCode::UNAUTHORIZED, "authentication_error", "Bridge key has been revoked"),
        AuthError::Expired => (StatusCode::UNAUTHORIZED, "authentication_error", "Bridge key has expired"),
        AuthError::QuotaExceeded => (StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", "Bridge key request quota exceeded"),
    };
    match agent {
        BridgeAgent::Claude => (
            status,
            Json(json!({
                "type": "error",
                "error": { "type": code, "message": msg }
            })),
        )
            .into_response(),
        BridgeAgent::Codex => (
            status,
            Json(json!({
                "error": { "type": code, "message": msg, "code": code }
            })),
        )
            .into_response(),
    }
}

fn authenticate_req(
    app: &App,
    headers: &HeaderMap,
    agent: BridgeAgent,
    count_request: bool,
) -> Result<BridgeKey, Response> {
    let token = extract_bridge_token(headers).map_err(|e| auth_error_response(agent, e))?;
    app.sdk_bridge
        .keys
        .authenticate(&token, agent, count_request)
        .map_err(|e| auth_error_response(agent, e))
}

async fn claude_messages(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let key = match authenticate_req(&app, &headers, BridgeAgent::Claude, true) {
        Ok(k) => k,
        Err(r) => return r,
    };
    app.sdk_bridge.claude.handle_messages(key, body).await
}

async fn claude_count_tokens(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(r) = authenticate_req(&app, &headers, BridgeAgent::Claude, false) {
        return r;
    }
    let bytes = serde_json::to_string(&body).map(|s| s.len()).unwrap_or(0);
    let est = (bytes / 4).max(1) as u64;
    Json(json!({ "input_tokens": est })).into_response()
}

async fn claude_models(State(app): State<App>, headers: HeaderMap) -> Response {
    let key = match authenticate_req(&app, &headers, BridgeAgent::Claude, false) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let mut data = Vec::new();
    if let Some(m) = key.model {
        data.push(json!({ "id": m, "type": "model", "display_name": m }));
    } else {
        for m in ["claude-opus-4-6", "claude-sonnet-4-6", "claude-sonnet-4-5", "claude-haiku-4-5"] {
            data.push(json!({ "id": m, "type": "model", "display_name": m }));
        }
    }
    Json(json!({ "data": data, "has_more": false })).into_response()
}

async fn codex_responses(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let key = match authenticate_req(&app, &headers, BridgeAgent::Codex, true) {
        Ok(k) => k,
        Err(r) => return r,
    };
    app.sdk_bridge.codex.handle_responses(key, body).await
}

async fn codex_input_tokens(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(r) = authenticate_req(&app, &headers, BridgeAgent::Codex, false) {
        return r;
    }
    let bytes = serde_json::to_string(&body).map(|s| s.len()).unwrap_or(0);
    let est = (bytes / 4).max(1) as u64;
    Json(json!({ "input_tokens": est })).into_response()
}

async fn codex_models(State(app): State<App>, headers: HeaderMap) -> Response {
    let key = match authenticate_req(&app, &headers, BridgeAgent::Codex, false) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let mut data = Vec::new();
    if let Some(m) = key.model {
        data.push(json!({ "id": m, "object": "model", "owned_by": "looklook-bridge" }));
    } else {
        for m in ["gpt-5.4", "gpt-5.3-codex", "gpt-5.2-codex", "gpt-5"] {
            data.push(json!({ "id": m, "object": "model", "owned_by": "looklook-bridge" }));
        }
    }
    Json(json!({ "object": "list", "data": data })).into_response()
}

// ── Control-plane APIs (/api/bridge/...) ─────────────────────────────────────

fn claude_profile_models(p: &crate::claude_profiles::Profile) -> Vec<String> {
    let mut out = Vec::new();
    for (_, slot) in p.models.slots() {
        if let Some(m) = slot.map(str::trim).filter(|m| !m.is_empty()) {
            if !out.iter().any(|x| x == m) {
                out.push(m.to_string());
            }
        }
    }
    if out.is_empty() || p.kind == crate::claude_profiles::Kind::Official || p.native_models {
        for m in ["claude-opus-4-6", "claude-sonnet-4-6", "claude-sonnet-4-5", "claude-haiku-4-5"] {
            if !out.iter().any(|x| x == m) {
                out.push(m.to_string());
            }
        }
    }
    out
}

fn codex_profile_models(p: &crate::codex_profiles::Profile) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(m) = p.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        out.push(m.to_string());
    }
    for k in p.models.keys() {
        if !out.iter().any(|x| x == k) {
            out.push(k.clone());
        }
    }
    if out.is_empty() || !p.is_api() || p.native_models {
        for m in ["gpt-5.4", "gpt-5.3-codex", "gpt-5.2-codex", "gpt-5"] {
            if !out.iter().any(|x| x == m) {
                out.push(m.to_string());
            }
        }
    }
    out
}

fn collect_origins(app: &App, headers: &HeaderMap) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |url: String, kind: &str| {
        let u = url.trim_end_matches('/').to_string();
        if !u.is_empty() && seen.insert(u.clone()) {
            out.push(json!({ "url": u, "kind": kind }));
        }
    };

    let access = app.access();
    for ep in app.direct.endpoints(&access) {
        let kind = match ep.kind {
            looklook_protocol::direct::EndpointKind::Lan => "lan_https",
            _ => "public_https",
        };
        push(ep.url, kind);
    }

    let port = app.ui_addr.port();
    if access.allow_lan {
        for ip in crate::gateway::access::own_lan_ips().into_iter().take(4) {
            let host = match ip {
                std::net::IpAddr::V4(v4) => v4.to_string(),
                std::net::IpAddr::V6(v6) => format!("[{v6}]"),
            };
            push(format!("http://{host}:{port}"), "lan_http");
        }
    }

    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        push(format!("{proto}://{host}"), "current");
    }
    push(format!("http://{}", app.ui_addr), "local");
    out
}

async fn get_meta(
    State(app): State<App>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::Manage)?;
    let claude_def = crate::claude_profiles::default_id(&app.store);
    let claude_list = crate::claude_profiles::list(&app.store);
    let codex_def = crate::codex_profiles::default_id(&app.store);
    let codex_list = crate::codex_profiles::list(&app.store);

    let claude_profiles_json: Vec<Value> = claude_list
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "kind": match p.kind {
                    crate::claude_profiles::Kind::Official => "official",
                    crate::claude_profiles::Kind::Api => "api",
                },
                "is_default": p.id == claude_def,
                "models": claude_profile_models(p),
            })
        })
        .collect();

    let codex_profiles_json: Vec<Value> = codex_list
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "kind": if p.is_api() { "api" } else { "official" },
                "is_default": p.id == codex_def,
                "models": codex_profile_models(p),
            })
        })
        .collect();

    let keys_json: Vec<Value> = app
        .sdk_bridge
        .keys
        .list()
        .into_iter()
        .map(|k| {
            let mut v = serde_json::to_value(&k).unwrap_or_default();
            let (profile_name, profile_missing) = match (&k.profile_id, k.agent) {
                (None, _) => (None, false),
                (Some(pid), BridgeAgent::Claude) => match claude_list.iter().find(|p| &p.id == pid) {
                    Some(p) => (Some(p.name.clone()), false),
                    None => (None, true),
                },
                (Some(pid), BridgeAgent::Codex) => match codex_list.iter().find(|p| &p.id == pid) {
                    Some(p) => (Some(p.name.clone()), false),
                    None => (None, true),
                },
            };
            v["profile_name"] = json!(profile_name);
            v["profile_missing"] = json!(profile_missing);
            v
        })
        .collect();

    let sessions = app.sdk_bridge.list_sessions().await;
    let origins = collect_origins(&app, &headers);

    Ok(Json(json!({
        "profiles": {
            "claude": claude_profiles_json,
            "codex": codex_profiles_json,
        },
        "origins": origins,
        "keys": keys_json,
        "sessions": sessions,
    })))
}

async fn list_keys(State(app): State<App>, actor: Actor) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::Manage)?;
    Ok(Json(json!({ "keys": app.sdk_bridge.keys.list() })))
}

async fn issue_key(
    State(app): State<App>,
    actor: Actor,
    headers: HeaderMap,
    Json(req): Json<IssueKeyReq>,
) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::Manage)?;
    let preferred_origin = req
        .origin
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(str::to_string);
    let key = app.sdk_bridge.keys.issue(req);
    let origin = preferred_origin.unwrap_or_else(|| {
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("http");
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .unwrap_or_else(|| app.ui_addr.to_string());
        format!("{proto}://{host}")
    });
    let snippet = keys::client_config_snippet(&key, &origin);
    let view = key.view(key.created_at);
    Ok(Json(json!({
        "key": view,
        "token": key.token,
        "config": snippet,
    })))
}

async fn revoke_key(
    State(app): State<App>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::Manage)?;
    let ok = app.sdk_bridge.keys.revoke(&id);
    if ok {
        app.sdk_bridge.close_key_sessions(&id).await;
    }
    Ok(Json(json!({ "revoked": ok })))
}

async fn list_sessions(State(app): State<App>, actor: Actor) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::Manage)?;
    let sessions = app.sdk_bridge.list_sessions().await;
    Ok(Json(json!({ "sessions": sessions })))
}

async fn close_session(
    State(app): State<App>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::Manage)?;
    let closed = app.sdk_bridge.close_session(&id).await;
    Ok(Json(json!({ "closed": closed })))
}

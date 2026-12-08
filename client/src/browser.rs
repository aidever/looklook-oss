//! 统一远程指纹浏览器接入层（`/api/browser/*`），同时覆盖两个场景，**闲置时零常驻后台进程**：
//! 1. **托管模式 (`managed`)**：DevBan + LookLook。容器内 LookLook 只持有单 Profile `dbk_*` 密钥，
//!    仅开放使用能力（启停/重启/打开链接/网页查看/复制专属 `facet://`），严禁管理 Facet 与代理。
//! 2. **独立模式 (`standalone`)**：LookLook 独立部署。进程内直接嵌入 `facet_sdk::Manager`（数据存
//!    `<LOOKLOOK_HOME>/facet/`）与 `facet_web_bridge::SessionManager`（按需拉起 Xvfb + facet-client + Selkies）。

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{header, HeaderName, StatusCode};
use axum::response::Response;
use axum::routing::{any, delete, get, patch, post};
use axum::{Json, Router};
use facet_sdk::{GenerateOptions, Manager as FacetManager, Store as FacetStore};
#[cfg(windows)]
use crate::browser_bridge_stub::{BridgeConfig, SessionManager as BridgeManager};
#[cfg(not(windows))]
use facet_web_bridge::{BridgeConfig, CreateSessionReq, SessionManager as BridgeManager};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpStream;

use crate::error::LocalError;
use crate::gateway::App;
use crate::remote_browser::{self, BrowserBinding};

const FACET_RELEASES_URL: &str = "https://github.com/aidever/facet/releases/latest";

static FACET_MGR: OnceLock<Arc<FacetManager>> = OnceLock::new();
static BRIDGE_MGR: OnceLock<Arc<BridgeManager>> = OnceLock::new();

fn facet_manager(home: &Path) -> Result<Arc<FacetManager>, LocalError> {
    if let Some(m) = FACET_MGR.get() {
        return Ok(Arc::clone(m));
    }
    let store = FacetStore::open(home.join("facet")).map_err(|e| LocalError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        code: format!("FACET_STORE_ERROR: {e}"),
        params: Default::default(),
    })?;
    let mgr = Arc::new(FacetManager::new(store));
    let _ = FACET_MGR.set(Arc::clone(&mgr));
    Ok(Arc::clone(FACET_MGR.get().unwrap()))
}

fn bridge_manager() -> &'static Arc<BridgeManager> {
    BRIDGE_MGR.get_or_init(|| {
        let mgr = BridgeManager::new(BridgeConfig::from_env());
        mgr.spawn_reaper();
        mgr
    })
}

enum BrowserMode {
    Managed(BrowserBinding),
    Standalone,
    None,
}

fn resolve_mode(home: &Path) -> BrowserMode {
    if let Some(b) = remote_browser::load(home) {
        return BrowserMode::Managed(b);
    }
    if let Ok(mgr) = facet_manager(home) {
        let has_servers = mgr.store().servers().map(|s| !s.is_empty()).unwrap_or(false);
        let has_profiles = mgr.store().profiles().map(|p| !p.is_empty()).unwrap_or(false);
        if has_servers || has_profiles {
            return BrowserMode::Standalone;
        }
    }
    BrowserMode::None
}

fn forbidden_managed() -> LocalError {
    LocalError {
        status: StatusCode::FORBIDDEN,
        code: "FORBIDDEN_IN_MANAGED_MODE".into(),
        params: Default::default(),
    }
}

fn not_configured() -> LocalError {
    LocalError {
        status: StatusCode::BAD_REQUEST,
        code: "BROWSER_NOT_BOUND".into(),
        params: Default::default(),
    }
}

fn facet_err(e: facet_sdk::Error) -> LocalError {
    let status = match &e {
        facet_sdk::Error::NotFound(_) => StatusCode::NOT_FOUND,
        facet_sdk::Error::Invalid(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::BAD_GATEWAY,
    };
    LocalError {
        status,
        code: e.to_string(),
        params: Default::default(),
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/browser/state", get(get_state))
        // 通用使用接口（managed 与 standalone 均支持）
        .route("/browser/profiles/{id}/start", post(profile_start))
        .route("/browser/profiles/{id}/stop", post(profile_stop))
        .route("/browser/profiles/{id}/restart", post(profile_restart))
        .route("/browser/profiles/{id}/open-url", post(profile_open_url))
        .route(
            "/browser/profiles/{id}/web-session",
            post(profile_web_session_create).delete(profile_web_session_delete),
        )
        .route("/browser/profiles/{id}/web", any(profile_web_proxy_root))
        .route("/browser/profiles/{id}/web/", any(profile_web_proxy_root))
        .route("/browser/profiles/{id}/web/{*path}", any(profile_web_proxy_path))
        // 独立模式管理接口（managed 模式下统一返回 403 FORBIDDEN_IN_MANAGED_MODE）
        .route("/browser/profiles", post(standalone_create_profile))
        .route(
            "/browser/profiles/{id}",
            patch(standalone_patch_profile).delete(standalone_delete_profile),
        )
        .route(
            "/browser/profiles/{id}/share-token",
            get(standalone_list_share_tokens).post(standalone_create_share_token),
        )
        .route("/browser/profiles/{id}/share-token/{tid}", delete(standalone_delete_share_token))
        .route("/browser/servers", get(standalone_list_servers).post(standalone_add_server))
        .route("/browser/servers/{sid}", delete(standalone_delete_server))
}

// ---------------------------------------------------------------- 统一状态

async fn get_state(State(app): State<App>) -> Result<Json<Value>, LocalError> {
    match resolve_mode(&app.paths.home) {
        BrowserMode::None => Ok(Json(json!({
            "mode": "none",
            "managed_locked": false,
            "capabilities": {
                "web_view": bridge_manager().deps_status().ready,
                "native_window": cfg!(windows),
                "native_client": true,
                "restart": false,
                "manage_profiles": true,
                "manage_server": true,
                "manage_proxy": true,
                "share_tokens": true,
            },
            "default_profile_id": null,
            "profiles": [],
            "servers": [],
            "client_releases_url": FACET_RELEASES_URL,
            "last_error": null,
        }))),
        BrowserMode::Managed(b) => {
            let info = remote_browser::fetch_remote_info(
                &b.endpoint,
                &b.portal_base,
                &b.access_key,
                b.insecure_tls,
                Duration::from_secs(5),
            )
            .await;

            match info {
                Ok(v) => {
                    let pid = v
                        .get("profile_id")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&b.profile_id)
                        .to_string();
                    let name = v
                        .get("name")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&b.profile_name)
                        .to_string();
                    let web_view = v
                        .pointer("/capabilities/web_view")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    let web_active = v
                        .pointer("/web_bridge/active")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    let portal_url = remote_browser::resolve_portal_url(
                        &b.endpoint,
                        &b.portal_base,
                        v.get("portal_path").and_then(|x| x.as_str()),
                    );
                    Ok(Json(json!({
                        "mode": "managed",
                        "managed_locked": b.managed,
                        "portal_url": portal_url,
                        "capabilities": {
                            "web_view": web_view,
                            "native_client": true,
                            "restart": true,
                            "manage_profiles": false,
                            "manage_server": false,
                            "manage_proxy": false,
                            "share_tokens": false,
                        },
                        "default_profile_id": pid,
                        "profiles": [{
                            "id": pid,
                            "name": name,
                            "os": v.get("os").cloned().unwrap_or_else(|| json!("windows")),
                            "status": v.get("status").cloned().unwrap_or_else(|| json!("stopped")),
                            "starting_step": v.get("starting_step").cloned().unwrap_or(Value::Null),
                            "viewers": v.get("viewers").cloned().unwrap_or_else(|| json!(0)),
                            "place": v.get("place").cloned().unwrap_or(Value::Null),
                            "device": v.get("device").cloned().unwrap_or(Value::Null),
                            "facet_link": v.get("facet_link").cloned().unwrap_or_else(|| json!("")),
                            "web_bridge_active": web_active,
                        }],
                        "servers": [],
                        "client_releases_url": v.get("client_releases_url").cloned().unwrap_or_else(|| json!(FACET_RELEASES_URL)),
                        "last_error": v.get("last_error").cloned().unwrap_or(Value::Null),
                    })))
                }
                Err(e) => Ok(Json(json!({
                    "mode": "managed",
                    "managed_locked": b.managed,
                    "capabilities": {
                        "web_view": false,
                        "native_client": true,
                        "restart": true,
                        "manage_profiles": false,
                        "manage_server": false,
                        "manage_proxy": false,
                        "share_tokens": false,
                    },
                    "default_profile_id": b.profile_id,
                    "profiles": [{
                        "id": b.profile_id,
                        "name": b.profile_name,
                        "os": "windows",
                        "status": if e.code == "BROWSER_KEY_INVALID" { "invalid_key" } else { "offline" },
                        "viewers": 0,
                        "web_bridge_active": false,
                    }],
                    "servers": [],
                    "client_releases_url": FACET_RELEASES_URL,
                    "last_error": e.code,
                }))),
            }
        }
        BrowserMode::Standalone => standalone_state(&app.paths.home).await,
    }
}

async fn standalone_state(home: &Path) -> Result<Json<Value>, LocalError> {
    let mgr = facet_manager(home)?;
    let bridge = Arc::clone(bridge_manager());
    let out = tokio::task::spawn_blocking(move || {
        let servers = mgr.store().servers().unwrap_or_default();
        let profiles = mgr.store().profiles().unwrap_or_default();
        let mut running_profiles = std::collections::HashSet::new();
        for s in &servers {
            if let Ok(ctrl) = mgr.control(&s.id) {
                if let Ok(info) = ctrl.info() {
                    for b in info.browsers {
                        if !b.profile.id.is_empty() {
                            running_profiles.insert(b.profile.id);
                        }
                    }
                }
            }
        }
        let bridge_deps = bridge.deps_status();
        let bridge_ready = bridge_deps.ready;
        let servers_json: Vec<Value> = servers
            .iter()
            .map(|s| {
                let addr = s.parsed_link().map(|l| l.server).unwrap_or_default();
                json!({ "id": s.id, "name": s.name, "address": addr, "notes": s.notes })
            })
            .collect();
        let profiles_json: Vec<Value> = profiles
            .iter()
            .map(|p| {
                let summary = p.fingerprint.summary();
                let running = running_profiles.contains(&p.id);
                let web_active = bridge.get_and_touch(&p.id).is_some();
                json!({
                    "id": p.id,
                    "name": p.name,
                    "server": p.server,
                    "os": summary.os,
                    "status": if running { "running" } else { "stopped" },
                    "proxy": p.proxy,
                    "url": p.url,
                    "notes": p.notes,
                    "device": {
                        "screen": summary.screen,
                        "ua_summary": summary.os,
                    },
                    "web_bridge_active": web_active,
                })
            })
            .collect();
        let default_id = profiles_json
            .first()
            .and_then(|p| p.get("id").and_then(|x| x.as_str()).map(str::to_string));
        json!({
            "mode": "standalone",
            "managed_locked": false,
            "capabilities": {
                "web_view": bridge_ready,
                "native_window": cfg!(windows),
                "native_client": true,
                "restart": true,
                "manage_profiles": true,
                "manage_server": true,
                "manage_proxy": true,
                "share_tokens": true,
            },
            "bridge_deps": bridge_deps,
            "default_profile_id": default_id,
            "profiles": profiles_json,
            "servers": servers_json,
            "client_releases_url": FACET_RELEASES_URL,
            "last_error": null,
        })
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?;
    Ok(Json(out))
}

// ---------------------------------------------------------------- 通用使用接口

#[derive(Deserialize, Default)]
struct StartReq {
    url: Option<String>,
}

async fn profile_start(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<StartReq>>,
) -> Result<Json<Value>, LocalError> {
    let url = body.and_then(|j| j.0.url);
    match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => {
            let payload = url.map(|u| json!({ "url": u })).unwrap_or_else(|| json!({}));
            managed_post(&b, "/b/api/v1/start", payload, Duration::from_secs(60)).await
        }
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                mgr.launch(&id, None, false).map_err(facet_err)?;
                if let Some(u) = url.filter(|s| !s.trim().is_empty()) {
                    if let Some(sid) = pick_server_id(&mgr, &id) {
                        if let Ok(ctrl) = mgr.control(&sid) {
                            let _ = ctrl.open_url(&u, Some(&id));
                        }
                    }
                }
                Ok(json!({ "ok": true, "status": "running" }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        BrowserMode::None => Err(not_configured()),
    }
}

async fn profile_stop(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => managed_post(&b, "/b/api/v1/stop", json!({}), Duration::from_secs(20)).await,
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            let bridge = Arc::clone(bridge_manager());
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                bridge.delete(&id);
                if let Some(sid) = pick_server_id(&mgr, &id) {
                    mgr.control(&sid).map_err(facet_err)?.stop(Some(&id)).map_err(facet_err)?;
                }
                Ok(json!({ "ok": true, "status": "stopped" }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        BrowserMode::None => Err(not_configured()),
    }
}

async fn profile_restart(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => managed_post(&b, "/b/api/v1/restart", json!({}), Duration::from_secs(60)).await,
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            let bridge = Arc::clone(bridge_manager());
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                bridge.delete(&id);
                if let Some(sid) = pick_server_id(&mgr, &id) {
                    mgr.control(&sid).map_err(facet_err)?.restart(Some(&id)).map_err(facet_err)?;
                }
                Ok(json!({ "ok": true, "status": "running" }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        BrowserMode::None => Err(not_configured()),
    }
}

#[derive(Deserialize)]
struct OpenUrlReq {
    url: String,
    #[serde(default)]
    auto_start: bool,
}

async fn profile_open_url(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<OpenUrlReq>,
) -> Result<Json<Value>, LocalError> {
    match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => {
            let timeout = if req.auto_start { Duration::from_secs(60) } else { Duration::from_secs(12) };
            managed_post(
                &b,
                "/b/api/v1/open-url",
                json!({ "url": req.url, "auto_start": req.auto_start }),
                timeout,
            )
            .await
        }
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                let sid = pick_server_id(&mgr, &id).ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
                let ctrl = mgr.control(&sid).map_err(facet_err)?;
                if ctrl.open_url(&req.url, Some(&id)).is_ok() {
                    return Ok(json!({ "result": "opened", "started": false, "profile_id": id }));
                }
                if !req.auto_start {
                    return Ok(json!({ "result": "stopped", "profile_id": id }));
                }
                mgr.launch(&id, Some(&sid), false).map_err(facet_err)?;
                let _ = ctrl.open_url(&req.url, Some(&id));
                Ok(json!({ "result": "opened", "started": true, "profile_id": id }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        BrowserMode::None => Err(not_configured()),
    }
}

#[derive(Deserialize, Default)]
struct WebSessionReq {
    width: Option<u32>,
    height: Option<u32>,
    #[serde(default)]
    readonly: bool,
    #[serde(default = "default_true_b")]
    auto_start: bool,
}

fn default_true_b() -> bool {
    true
}

async fn profile_web_session_create(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<WebSessionReq>>,
) -> Result<Json<Value>, LocalError> {
    let req = body.map(|j| j.0).unwrap_or_default();
    match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => {
            let mut out = managed_post(
                &b,
                "/b/api/v1/web-session",
                json!({
                    "width": req.width,
                    "height": req.height,
                    "readonly": req.readonly,
                    "auto_start": req.auto_start,
                }),
                Duration::from_secs(30),
            )
            .await?
            .0;
            if let Some(m) = out.as_object_mut() {
                m.insert("web_base".into(), json!(format!("/api/browser/profiles/{id}/web/")));
                m.insert("ws_path".into(), json!(format!("/api/browser/profiles/{id}/web/ws")));
            }
            Ok(Json(out))
        }
        // Windows 没有网页画面桥接（要 Xvfb）：直接在这台电脑上拉起 Facet 客户端窗口
        #[cfg(windows)]
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                let sid = pick_server_id(&mgr, &id).ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
                let viewer = mgr.launch(&id, Some(&sid), true).map_err(facet_err)?;
                Ok(json!({ "ok": true, "native": true, "viewer_pid": viewer.map(|v| v.pid) }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        #[cfg(not(windows))]
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            let bridge = Arc::clone(bridge_manager());
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                let sid = pick_server_id(&mgr, &id).ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
                if req.auto_start {
                    let _ = mgr.launch(&id, Some(&sid), false);
                }
                let facet_link = ensure_profile_token_link(&mgr, &sid, &id, req.readonly)?;
                let view = bridge
                    .create_or_reuse(CreateSessionReq {
                        key: id.clone(),
                        facet_link,
                        width: req.width,
                        height: req.height,
                        readonly: req.readonly,
                        idle_timeout_sec: None,
                    })
                    .map_err(|(code_num, code_str, _)| LocalError {
                        status: StatusCode::from_u16(code_num).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                        code: if code_str == "BRIDGE_DEPS_MISSING" {
                            "BRIDGE_UNAVAILABLE".into()
                        } else {
                            code_str.into()
                        },
                        params: Default::default(),
                    })?;
                Ok(json!({
                    "ok": true,
                    "session_id": view.session_id,
                    "status": view.status,
                    "web_base": format!("/api/browser/profiles/{id}/web/"),
                    "ws_path": format!("/api/browser/profiles/{id}/web/ws"),
                    "resolution": view.resolution,
                    "readonly": view.readonly,
                    "idle_timeout_sec": view.idle_timeout_sec,
                }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        BrowserMode::None => Err(not_configured()),
    }
}

async fn profile_web_session_delete(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => {
            let client = remote_browser::build_http_client(&b.endpoint, b.insecure_tls, Duration::from_secs(10))?;
            let url = format!("{}/b/api/v1/web-session", b.endpoint.trim_end_matches('/'));
            let _ = client
                .delete(&url)
                .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", b.access_key.trim()))
                .send()
                .await;
            Ok(Json(json!({ "ok": true, "active": false })))
        }
        BrowserMode::Standalone => {
            let bridge = Arc::clone(bridge_manager());
            let _ = tokio::task::spawn_blocking(move || bridge.delete(&id)).await;
            Ok(Json(json!({ "ok": true, "active": false })))
        }
        BrowserMode::None => Err(not_configured()),
    }
}

// ---------------------------------------------------------------- 同源 HTTP/WS 反代

async fn profile_web_proxy_root(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    profile_web_proxy_inner(&app, &id, "", req).await
}

async fn profile_web_proxy_path(
    State(app): State<App>,
    AxumPath((id, subpath)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    profile_web_proxy_inner(&app, &id, &subpath, req).await
}

async fn profile_web_proxy_inner(app: &App, id: &str, subpath: &str, req: Request) -> Response {
    let (upstream_base, path_prefix, bearer, insecure_tls) = match resolve_mode(&app.paths.home) {
        BrowserMode::Managed(b) => (
            b.endpoint.trim_end_matches('/').to_string(),
            "/b/api/v1/web".to_string(),
            Some(b.access_key.trim().to_string()),
            b.insecure_tls,
        ),
        BrowserMode::Standalone => {
            let Some(view) = bridge_manager().get_and_touch(id) else {
                return Response::builder()
                    .status(StatusCode::CONFLICT)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"error":"WEB_SESSION_INACTIVE"}"#))
                    .unwrap();
            };
            (view.upstream.trim_end_matches('/').to_string(), String::new(), None, true)
        }
        BrowserMode::None => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"error":"BROWSER_NOT_BOUND"}"#))
                .unwrap();
        }
    };

    let clean_sub = if subpath.is_empty() {
        "/".to_string()
    } else if subpath.starts_with('/') {
        subpath.to_string()
    } else {
        format!("/{subpath}")
    };
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let target_path = format!("{path_prefix}{clean_sub}{query}");

    let is_upgrade = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_upgrade && upstream_base.starts_with("http://") {
        let authority = upstream_base.trim_start_matches("http://").to_string();
        return proxy_ws_http1(authority, target_path, bearer.as_deref(), req).await;
    }

    let method = req.method().clone();
    let headers = req.headers().clone();
    let body_bytes = match axum::body::to_bytes(req.into_body(), 32 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from("invalid body"))
                .unwrap();
        }
    };

    let Ok(client) = remote_browser::build_http_client(&upstream_base, insecure_tls, Duration::from_secs(30)) else {
        return Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from("proxy error"))
            .unwrap();
    };
    let mut rb = client
        .request(method, format!("{upstream_base}{target_path}"))
        .body(body_bytes);
    if let Some(tok) = &bearer {
        rb = rb.header(reqwest::header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    for (k, v) in headers.iter() {
        if is_hop_by_hop(k) || k == header::HOST || k == header::AUTHORIZATION || k == header::COOKIE {
            continue;
        }
        rb = rb.header(k, v);
    }
    match rb.send().await {
        Ok(up) => {
            let mut builder = Response::builder().status(up.status());
            for (k, v) in up.headers().iter() {
                if is_hop_by_hop(k) {
                    continue;
                }
                builder = builder.header(k, v);
            }
            let bytes = up.bytes().await.unwrap_or_default();
            builder.body(Body::from(bytes)).unwrap()
        }
        Err(_) => Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"error":"UPSTREAM_NETWORK"}"#))
            .unwrap(),
    }
}

async fn proxy_ws_http1(
    authority: String,
    target_uri: String,
    bearer: Option<&str>,
    mut req: Request,
) -> Response {
    let stream = match TcpStream::connect(&authority).await {
        Ok(s) => s,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"error":"UPSTREAM_NETWORK"}"#))
                .unwrap();
        }
    };
    let io = TokioIo::new(stream);
    let (mut sender, conn) = match hyper::client::conn::http1::handshake(io).await {
        Ok(v) => v,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from("upstream ws handshake failed"))
                .unwrap();
        }
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });

    let mut up_builder = hyper::Request::builder()
        .method(req.method().clone())
        .uri(&target_uri)
        .header(header::HOST, &authority);
    if let Some(tok) = bearer {
        up_builder = up_builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    for (k, v) in req.headers().iter() {
        if k == header::HOST || k == header::AUTHORIZATION || k == header::COOKIE {
            continue;
        }
        up_builder = up_builder.header(k, v);
    }
    let up_req = match up_builder.body(Body::empty()) {
        Ok(r) => r,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from("bad ws request"))
                .unwrap();
        }
    };
    let mut up_resp = match sender.send_request(up_req).await {
        Ok(r) => r,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from("upstream ws send failed"))
                .unwrap();
        }
    };
    if up_resp.status() != StatusCode::SWITCHING_PROTOCOLS {
        let mut resp = Response::builder().status(up_resp.status());
        for (k, v) in up_resp.headers().iter() {
            if !is_hop_by_hop(k) {
                resp = resp.header(k, v);
            }
        }
        return resp.body(Body::empty()).unwrap();
    }
    let mut resp_builder = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
    for (k, v) in up_resp.headers().iter() {
        resp_builder = resp_builder.header(k, v);
    }
    let client_upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        if let (Ok(c_up), Ok(u_up)) = (client_upgrade.await, hyper::upgrade::on(&mut up_resp).await) {
            let mut c_io = TokioIo::new(c_up);
            let mut u_io = TokioIo::new(u_up);
            let _ = tokio::io::copy_bidirectional(&mut c_io, &mut u_io).await;
        }
    });
    resp_builder.body(Body::empty()).unwrap()
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str().to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

// ---------------------------------------------------------------- Standalone 管理接口（managed 一律 403）

fn ensure_not_managed(home: &Path) -> Result<(), LocalError> {
    if remote_browser::load(home).is_some() {
        return Err(forbidden_managed());
    }
    Ok(())
}

#[derive(Deserialize)]
struct CreateProfileReq {
    server: String,
    name: String,
    #[serde(default = "default_os")]
    os: String,
    #[serde(default)]
    proxy: Option<String>,
    #[serde(default)]
    url: String,
    #[serde(default = "default_true_b")]
    geoip: bool,
    #[serde(default)]
    locale: Option<String>,
}

fn default_os() -> String {
    "windows".into()
}

async fn standalone_create_profile(
    State(app): State<App>,
    Json(req): Json<CreateProfileReq>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let opts = GenerateOptions {
            os: req.os,
            proxy: req.proxy.filter(|s| !s.trim().is_empty()),
            geoip: req.geoip,
            locale: req.locale.filter(|s| !s.trim().is_empty()),
        };
        let p = mgr
            .generate_profile(&req.server, &opts, &req.name, &req.url)
            .map_err(facet_err)?;
        Ok(json!({ "ok": true, "id": p.id, "name": p.name }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

#[derive(Deserialize)]
struct PatchProfileReq {
    name: Option<String>,
    proxy: Option<String>,
    url: Option<String>,
    notes: Option<String>,
}

async fn standalone_patch_profile(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<PatchProfileReq>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let mut p = mgr.store().profile(&id).map_err(facet_err)?;
        if let Some(n) = req.name {
            p.name = n;
        }
        if let Some(pr) = req.proxy {
            p.proxy = pr;
        }
        if let Some(u) = req.url {
            p.url = u;
        }
        if let Some(nt) = req.notes {
            p.notes = nt;
        }
        mgr.store().save_profile(&p).map_err(facet_err)?;
        Ok(json!({ "ok": true, "id": p.id, "name": p.name }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

async fn standalone_delete_profile(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    let bridge = Arc::clone(bridge_manager());
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        bridge.delete(&id);
        mgr.store().delete_profile(&id).map_err(facet_err)?;
        Ok(json!({ "ok": true }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

#[derive(Deserialize)]
struct CreateTokenReq {
    name: String,
    #[serde(default = "default_access")]
    access: String,
}

fn default_access() -> String {
    "use".into()
}

async fn standalone_list_share_tokens(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let sid = pick_server_id(&mgr, &id).ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
        let ctrl = mgr.control(&sid).map_err(facet_err)?;
        let list = ctrl.tokens().map_err(facet_err)?;
        let filtered: Vec<Value> = list
            .into_iter()
            .filter(|t| t.profile.as_deref() == Some(id.as_str()) || t.profile.is_none())
            .filter(|t| t.id != "main")
            .map(|t| {
                json!({
                    "id": t.id,
                    "name": t.name,
                    "access": t.access,
                    "profile": t.profile,
                    "link": t.link,
                })
            })
            .collect();
        Ok(json!(filtered))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

async fn standalone_create_share_token(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CreateTokenReq>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let sid = pick_server_id(&mgr, &id).ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
        let ctrl = mgr.control(&sid).map_err(facet_err)?;
        let tok = ctrl.create_token(&req.name, &req.access, Some(&id)).map_err(facet_err)?;
        Ok(json!({
            "ok": true,
            "id": tok.id,
            "name": tok.name,
            "access": tok.access,
            "link": tok.link,
        }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

async fn standalone_delete_share_token(
    State(app): State<App>,
    AxumPath((id, tid)): AxumPath<(String, String)>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let sid = pick_server_id(&mgr, &id).ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
        mgr.control(&sid).map_err(facet_err)?.revoke_token(&tid).map_err(facet_err)?;
        Ok(json!({ "ok": true }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

async fn standalone_list_servers(State(app): State<App>) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    let servers = mgr.store().servers().map_err(facet_err)?;
    let out: Vec<Value> = servers
        .into_iter()
        .map(|s| {
            let addr = s.parsed_link().map(|l| l.server).unwrap_or_default();
            json!({ "id": s.id, "name": s.name, "address": addr, "notes": s.notes })
        })
        .collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct AddServerReq {
    name: String,
    link: String,
}

async fn standalone_add_server(
    State(app): State<App>,
    Json(req): Json<AddServerReq>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let s = mgr.store().add_server(&req.name, &req.link).map_err(facet_err)?;
        let addr = s.parsed_link().map(|l| l.server).unwrap_or_default();
        Ok(json!({ "ok": true, "id": s.id, "name": s.name, "address": addr }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

async fn standalone_delete_server(
    State(app): State<App>,
    AxumPath(sid): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    ensure_not_managed(&app.paths.home)?;
    let mgr = facet_manager(&app.paths.home)?;
    tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        mgr.remove_server(&sid).map_err(facet_err)?;
        Ok(json!({ "ok": true }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
    .map(Json)
}

// ---------------------------------------------------------------- 内部辅助

fn pick_server_id(mgr: &FacetManager, profile_id: &str) -> Option<String> {
    if let Ok(p) = mgr.store().profile(profile_id) {
        if !p.server.is_empty() {
            return Some(p.server);
        }
    }
    mgr.store().servers().ok()?.into_iter().next().map(|s| s.id)
}

// 只给网页画面桥接用（Windows 直接拉起客户端窗口，不走这里）
#[cfg_attr(windows, allow(dead_code))]
fn ensure_profile_token_link(
    mgr: &FacetManager,
    sid: &str,
    profile_id: &str,
    readonly: bool,
) -> Result<String, LocalError> {
    let ctrl = mgr.control(sid).map_err(facet_err)?;
    let access = if readonly { "view" } else { "use" };
    let tok_name = format!("looklook-web-{profile_id}-{access}");
    if let Ok(list) = ctrl.tokens() {
        for t in list {
            if t.name == tok_name && !t.link.is_empty() {
                return Ok(t.link);
            }
        }
    }
    let created = ctrl
        .create_token(&tok_name, access, Some(profile_id))
        .map_err(facet_err)?;
    Ok(created.link)
}

async fn managed_post(
    b: &BrowserBinding,
    path: &str,
    payload: Value,
    timeout: Duration,
) -> Result<Json<Value>, LocalError> {
    let client = remote_browser::build_http_client(&b.endpoint, b.insecure_tls, timeout)?;
    let url = format!("{}{}", b.endpoint.trim_end_matches('/'), path);
    let mut rb = client
        .post(&url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", b.access_key.trim()))
        .json(&payload);
    if let Some(pub_host) = remote_browser::public_host_from_portal(&b.portal_base) {
        rb = rb.header("X-Public-Host", pub_host);
    }
    let resp = rb.send().await.map_err(|_| LocalError {
        status: StatusCode::BAD_GATEWAY,
        code: "UPSTREAM_NETWORK".into(),
        params: Default::default(),
    })?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
    if status == StatusCode::UNAUTHORIZED {
        return Err(LocalError {
            status,
            code: "BROWSER_KEY_INVALID".into(),
            params: Default::default(),
        });
    }
    if !status.is_success() {
        let code = body.get("error").and_then(|v| v.as_str()).unwrap_or("UPSTREAM_ERROR");
        return Err(LocalError {
            status,
            code: code.to_string(),
            params: Default::default(),
        });
    }
    Ok(Json(body))
}

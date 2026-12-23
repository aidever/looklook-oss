//! 独立远程指纹浏览器接入层（`/api/browser/*`），**闲置时零常驻后台进程**：
//! 进程内直接嵌入 `facet_sdk::Manager`（数据存 `<LOOKLOOK_HOME>/facet/`）与
//! `facet_web_bridge::SessionManager`（按需拉起 Xvfb + facet-client + Selkies）。
//!
//! 旧 DevBan 托管模式与 `/api/browser-binding*` 密钥绑定接口已停用并返回 `410 Gone`；
//! 遗留的 `<LOOKLOOK_HOME>/browser_binding.json` 不读、不写、不删，仅按是否存在提示已停用。

pub mod managed;
pub mod workspaces;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{header, HeaderName, StatusCode};
use axum::response::Response;
use axum::routing::{any, delete, get, patch, post, put};
use axum::{Json, Router};
use facet_sdk::{GenerateOptions, Manager as FacetManager, Store as FacetStore};
#[cfg(windows)]
use crate::browser_bridge_stub::{BridgeConfig, SessionManager as BridgeManager};
#[cfg(not(windows))]
use facet_web_bridge::{BridgeConfig, CreateSessionReq, SessionManager as BridgeManager};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpStream;

use crate::error::LocalError;
use crate::gateway::App;

const FACET_RELEASES_URL: &str = "https://github.com/aidever/facet/releases/latest";
const LEGACY_BINDING_FILE: &str = "browser_binding.json";
const DEFAULT_PROFILE_FILE: &str = "looklook_default.json";

static FACET_MGRS: OnceLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<FacetManager>>>,
> = OnceLock::new();
static BRIDGE_MGR: OnceLock<Arc<BridgeManager>> = OnceLock::new();
static DEFAULT_PREF_LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();

fn facet_manager(home: &Path) -> Result<Arc<FacetManager>, LocalError> {
    let map = FACET_MGRS.get_or_init(Default::default);
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = guard.get(home) {
        return Ok(Arc::clone(m));
    }
    let store = FacetStore::open(home.join("facet")).map_err(|e| LocalError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        code: format!("FACET_STORE_ERROR: {e}"),
        params: Default::default(),
    })?;
    let mgr = Arc::new(FacetManager::new(store));
    guard.insert(home.to_path_buf(), Arc::clone(&mgr));
    Ok(mgr)
}

fn bridge_manager() -> &'static Arc<BridgeManager> {
    BRIDGE_MGR.get_or_init(|| {
        let mgr = BridgeManager::new(BridgeConfig::from_env());
        mgr.spawn_reaper();
        mgr
    })
}

fn default_pref_lock() -> &'static std::sync::Mutex<()> {
    DEFAULT_PREF_LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DefaultProfilePref {
    profile_id: Option<String>,
}

fn default_profile_path(home: &Path) -> std::path::PathBuf {
    home.join("facet").join(DEFAULT_PROFILE_FILE)
}

fn load_default_profile_pref(home: &Path) -> Option<String> {
    // Only an absent preference permits inferring a sole remaining identity.
    let raw = match std::fs::read_to_string(default_profile_path(home)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(String::new()),
    };
    Some(serde_json::from_str::<DefaultProfilePref>(&raw)
        .ok().and_then(|pref| pref.profile_id).unwrap_or_default())
}

fn save_default_profile_pref(home: &Path, profile_id: &str) -> Result<(), LocalError> {
    use std::io::Write;
    let dir = home.join("facet");
    std::fs::create_dir_all(&dir)?;
    let path = default_profile_path(home);
    let data = serde_json::to_vec_pretty(&DefaultProfilePref {
        profile_id: Some(profile_id.to_string()),
    })
    .map_err(|_| LocalError::new("INTERNAL"))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".looklook_default.")
        .suffix(".tmp")
        .tempfile_in(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    tmp.write_all(&data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

fn clear_default_profile_pref(home: &Path) -> Result<(), LocalError> {
    match std::fs::remove_file(default_profile_path(home)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// 仅按是否存在检查旧 DevBan 绑定文件；绝不读取、修改或删除它。
fn has_legacy_binding_file(home: &Path) -> bool {
    std::fs::symlink_metadata(home.join(LEGACY_BINDING_FILE)).is_ok()
}

struct ResolvedDefault {
    effective: Option<String>,
    configured: Option<String>,
    invalid: bool,
}

fn is_valid_target(target: &str, server_ids: &[&str], profile_ids: &[&str]) -> bool {
    if let Some(sid) = target.strip_prefix('@') {
        !sid.is_empty() && server_ids.contains(&sid)
    } else {
        !target.is_empty() && profile_ids.contains(&target)
    }
}

fn resolve_default_profile(
    configured: Option<String>,
    server_ids: &[&str],
    profile_ids: &[&str],
) -> ResolvedDefault {
    if let Some(pref) = configured {
        if is_valid_target(&pref, server_ids, profile_ids) {
            return ResolvedDefault {
                effective: Some(pref.clone()),
                configured: Some(pref),
                invalid: false,
            };
        }
        // 失效默认不能回落到另一个身份
        return ResolvedDefault {
            effective: None,
            configured: Some(pref),
            invalid: true,
        };
    }
    let total = server_ids.len() + profile_ids.len();
    let effective = if total == 1 {
        if let Some(sid) = server_ids.first() {
            Some(format!("@{sid}"))
        } else {
            profile_ids.first().map(|pid| (*pid).to_string())
        }
    } else {
        // 多个无默认不要选首项
        None
    };
    ResolvedDefault {
        effective,
        configured: None,
        invalid: false,
    }
}

enum BrowserMode {
    Standalone,
    None,
}

fn resolve_mode(home: &Path) -> BrowserMode {
    if let Ok(mgr) = facet_manager(home) {
        let has_servers = mgr.store().servers().map(|s| !s.is_empty()).unwrap_or(false);
        let has_profiles = mgr.store().profiles().map(|p| !p.is_empty()).unwrap_or(false);
        if has_servers || has_profiles {
            return BrowserMode::Standalone;
        }
    }
    BrowserMode::None
}

async fn legacy_binding_gone() -> LocalError {
    LocalError {
        status: StatusCode::GONE,
        code: "BROWSER_BINDING_REMOVED".into(),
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
        // 旧 DevBan 密钥绑定接口明确返回 410 Gone
        .route("/browser-binding", any(legacy_binding_gone))
        .route("/browser-binding/", any(legacy_binding_gone))
        .route("/browser-binding/{*rest}", any(legacy_binding_gone))
        .route("/browser/state", get(get_state))
        .route("/browser/default", put(put_default_profile))
        .route("/browser/managed", get(managed_status))
        .route("/browser/managed/{key}/authorize", post(managed_authorize))
        .route("/browser/managed/{key}/start", post(managed_start))
        .route("/browser/managed/{key}/revoke", post(managed_revoke))
        .route(
            "/browser/managed/{key}/stop-barrier",
            post(managed_stop_barrier),
        )
        .route("/browser/managed/{key}/reconcile", post(managed_reconcile))
        .route("/browser/profiles/{id}/workspace", post(workspaces::panel))
        .route("/browser/profiles/{id}/workspace-view/{key}/web", any(workspaces::viewer_proxy_root))
        .route("/browser/profiles/{id}/workspace-view/{key}/web/", any(workspaces::viewer_proxy_root))
        .route("/browser/profiles/{id}/workspace-view/{key}/web/{*path}", any(workspaces::viewer_proxy))
        // 独立模式使用接口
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
        // 独立模式管理接口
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

// ---------------------------------------------------------------- 统一状态与默认选择

async fn get_state(State(app): State<App>) -> Result<Json<Value>, LocalError> {
    match resolve_mode(&app.paths.home) {
        BrowserMode::None => {
            let bridge_deps = bridge_manager().deps_status();
            let bridge_ready = bridge_deps.ready;
            let configured_default = load_default_profile_pref(&app.paths.home);
            let default_invalid = configured_default.is_some();
            let legacy_binding_present = has_legacy_binding_file(&app.paths.home);
            Ok(Json(json!({
                "mode": "none",
                "capabilities": {
                    "web_view": bridge_ready,
                    "native_window": cfg!(windows),
                    "native_client": true,
                    "restart": false,
                    "manage_profiles": true,
                    "manage_server": true,
                    "manage_proxy": true,
                    "share_tokens": true,
                },
                "bridge_deps": bridge_deps,
                "default_profile_id": null,
                "configured_default_profile_id": configured_default,
                "default_profile_invalid": default_invalid,
                "legacy_binding_present": legacy_binding_present,
                "profiles": [],
                "servers": [],
                "managed": managed::read_managed_summary(&app.paths.home),
                "client_releases_url": FACET_RELEASES_URL,
                "last_error": null,
            })))
        }
        BrowserMode::Standalone => standalone_state(&app.paths.home).await,
    }
}

fn require_owner_human(caller: &crate::members::Caller) -> Result<(), LocalError> {
    if caller.id() != crate::members::OWNER
        || matches!(
            caller.via,
            crate::members::Via::Mcp { .. } | crate::members::Via::Internal
        )
    {
        return Err(LocalError::new("ROLE_FORBIDDEN"));
    }
    Ok(())
}

async fn put_default_profile(
    State(app): State<App>,
    caller: crate::members::Caller,
    Json(body): Json<Value>,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let Some(raw) = body.as_object().and_then(|o| o.get("profile_id")) else {
        return Err(LocalError::invalid("profile_id", "required"));
    };
    let target = match raw {
        Value::Null => None,
        Value::String(s) => {
            if s.trim().is_empty() {
                return Err(LocalError::invalid("profile_id", "required"));
            }
            if s != s.trim() {
                return Err(LocalError::invalid("profile_id", "invalid"));
            }
            if let Some(sid) = s.strip_prefix('@') {
                if sid.is_empty() {
                    return Err(LocalError::invalid("profile_id", "invalid"));
                }
            }
            Some(s.clone())
        }
        _ => return Err(LocalError::invalid("profile_id", "invalid")),
    };
    let home = app.paths.home.clone();
    let saved = tokio::task::spawn_blocking(move || -> Result<Option<String>, LocalError> {
        let _guard = default_pref_lock().lock().unwrap_or_else(|e| e.into_inner());
        match target {
            None => {
                clear_default_profile_pref(&home)?;
                Ok(None)
            }
            Some(id) => {
                let mgr = facet_manager(&home)?;
                let canonical = if let Some(sid) = id.strip_prefix('@') {
                    let server = mgr.store().server(sid).map_err(facet_err)?;
                    format!("@{}", server.id)
                } else {
                    let profile = mgr.store().profile(&id).map_err(facet_err)?;
                    profile.id
                };
                save_default_profile_pref(&home, &canonical)?;
                Ok(Some(canonical))
            }
        }
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))??;
    Ok(Json(json!({
        "ok": true,
        "default_profile_id": saved,
    })))
}

async fn standalone_state(home: &Path) -> Result<Json<Value>, LocalError> {
    let home = home.to_path_buf();
    let mgr = facet_manager(&home)?;
    let bridge = Arc::clone(bridge_manager());
    let out = tokio::task::spawn_blocking(move || {
        let servers = mgr.store().servers().unwrap_or_default();
        let profiles = mgr.store().profiles().unwrap_or_default();
        let mut running_profiles = std::collections::HashSet::new();
        let mut online_servers = std::collections::HashSet::new();
        for s in &servers {
            if let Ok(ctrl) = mgr.control(&s.id) {
                if let Ok(info) = ctrl.info() {
                    online_servers.insert(s.id.clone());
                    for b in info.browsers {
                        if !b.profile.id.is_empty() {
                            if b.state != "stopped" {
                                running_profiles.insert((s.id.clone(), b.profile.id));
                            }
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
                json!({
                    "id": s.id,
                    "name": s.name,
                    "address": addr,
                    "notes": s.notes,
                    "online": online_servers.contains(&s.id),
                })
            })
            .collect();
        #[cfg(not(windows))]
        let active_bridges = bridge.list();
        let profiles_json: Vec<Value> = profiles
            .iter()
            .map(|p| {
                let summary = p.fingerprint.summary();
                let running = running_profiles.contains(&(p.server.clone(), p.id.clone()));
                #[cfg(not(windows))]
                let web_active = active_bridges.iter().any(|v| v.key == p.id);
                #[cfg(windows)]
                let web_active = false;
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
        let server_ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
        let profile_ids: Vec<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
        let configured_default = load_default_profile_pref(&home);
        let resolved_default =
            resolve_default_profile(configured_default, &server_ids, &profile_ids);
        let legacy_binding_present = has_legacy_binding_file(&home);
        json!({
            "mode": "standalone",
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
            "default_profile_id": resolved_default.effective,
            "configured_default_profile_id": resolved_default.configured,
            "default_profile_invalid": resolved_default.invalid,
            "legacy_binding_present": legacy_binding_present,
            "profiles": profiles_json,
            "servers": servers_json,
            "managed": managed::read_managed_summary(&home),
            "client_releases_url": FACET_RELEASES_URL,
            "last_error": null,
        })
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?;
    Ok(Json(out))
}

// ---------------------------------------------------------------- 独立模式使用接口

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

fn validate_web_url(raw: &str) -> Result<String, LocalError> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 8192 {
        return Err(LocalError::invalid("url", "url"));
    }
    let u = reqwest::Url::parse(s).map_err(|_| LocalError::invalid("url", "url"))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err(LocalError::invalid("url", "url"));
    }
    Ok(s.to_string())
}

async fn profile_open_url(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<OpenUrlReq>,
) -> Result<Json<Value>, LocalError> {
    let target_url = validate_web_url(&req.url)?;
    match resolve_mode(&app.paths.home) {
        BrowserMode::Standalone => {
            let mgr = facet_manager(&app.paths.home)?;
            tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
                let profile = mgr
                    .store()
                    .profile(&id)
                    .map_err(|_| LocalError::new("PROFILE_NOT_FOUND"))?;
                let sid = pick_server_id(&mgr, &id)
                    .ok_or_else(|| LocalError::new("PROFILE_NOT_FOUND"))?;
                let ctrl = mgr.control(&sid).map_err(facet_err)?;
                let running = ctrl.info().map_err(facet_err)?.browsers.iter()
                    .any(|b| b.profile.id == id && b.state != "stopped");
                if !running {
                    if !req.auto_start {
                        return Ok(json!({"result":"stopped","profile_id":id,"profile_name":profile.name}));
                    }
                    mgr.launch(&id, Some(&sid), false).map_err(facet_err)?;
                }
                // Only an explicit "workspace required" response guarantees
                // that open_url did not already dispatch the navigation.
                let workspace = match ctrl.open_url(&target_url, Some(&id)) {
                    Ok(_) => false,
                    Err(facet_sdk::Error::Server(code)) if code == "WORKSPACE_REQUIRED" => {
                        ctrl.request("workspace", json!({"profile":id,
                            "body":{"op":"create","url":target_url}}), Duration::from_secs(20))
                            .map_err(facet_err)?;
                        true
                    }
                    Err(err) => return Err(facet_err(err)),
                };
                Ok(json!({
                    "result": "opened", "started": !running, "workspace": workspace,
                    "profile_id": id, "profile_name": profile.name,
                }))
            })
            .await
            .map_err(|_| LocalError::new("INTERNAL"))?
            .map(Json)
        }
        BrowserMode::None => Err(not_configured()),
    }
}

#[derive(Deserialize, Default)]
#[cfg_attr(windows, allow(dead_code))]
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
    #[cfg_attr(windows, allow(unused_variables))]
    let req = body.map(|j| j.0).unwrap_or_default();
    match resolve_mode(&app.paths.home) {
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
        BrowserMode::Standalone => {
            let bridge = Arc::clone(bridge_manager());
            let _ = tokio::task::spawn_blocking(move || bridge.delete(&id)).await;
            Ok(Json(json!({ "ok": true, "active": false })))
        }
        BrowserMode::None => Err(not_configured()),
    }
}

// ---------------------------------------------------------------- 同源本机桥接 HTTP/WS 反代

fn parse_loopback_http(upstream: &str) -> Option<(String, String)> {
    let raw = upstream.trim().trim_end_matches('/');
    let u = reqwest::Url::parse(raw).ok()?;
    if u.scheme() != "http"
        || !u.username().is_empty()
        || u.password().is_some()
        || (u.path() != "/" && !u.path().is_empty())
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return None;
    }
    let host = u.host_str()?;
    let is_loopback = host.eq_ignore_ascii_case("localhost")
        || match host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
        {
            Ok(ip) => ip.is_loopback(),
            Err(_) => false,
        };
    if !is_loopback {
        return None;
    }
    let (base, authority) = match u.port() {
        Some(p) => (format!("http://{host}:{p}"), format!("{host}:{p}")),
        None => (format!("http://{host}"), format!("{host}:80")),
    };
    Some((base, authority))
}

fn local_bridge_client(timeout: Duration) -> Result<reqwest::Client, LocalError> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()
        .map_err(|_| LocalError::new("INTERNAL"))
}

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
    profile_web_proxy_mode(app, id, subpath, req, resolve_mode(&app.paths.home), None).await
}

async fn profile_web_proxy_mode(
    _app: &App,
    id: &str,
    subpath: &str,
    req: Request,
    mode: BrowserMode,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> Response {
    let (upstream_base, authority) = match mode {
        BrowserMode::Standalone => {
            let Some(view) = bridge_manager().get_and_touch(id) else {
                return Response::builder()
                    .status(StatusCode::CONFLICT)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"error":"WEB_SESSION_INACTIVE"}"#))
                    .unwrap();
            };
            let Some(parsed) = parse_loopback_http(&view.upstream) else {
                return Response::builder()
                    .status(StatusCode::BAD_GATEWAY)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"error":"UPSTREAM_NETWORK"}"#))
                    .unwrap();
            };
            parsed
        }
        BrowserMode::None => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"error":"BROWSER_NOT_BOUND"}"#))
                .unwrap();
        }
    };

    let clean_sub = format!("/{}", subpath.trim_start_matches('/'));
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let target_path = format!("{clean_sub}{query}");

    let is_upgrade = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_upgrade {
        return proxy_ws_http1(authority, target_path, req, cancel).await;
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

    let Ok(client) = local_bridge_client(Duration::from_secs(30)) else {
        return Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from("proxy error"))
            .unwrap();
    };
    let mut rb = client
        .request(method, format!("{upstream_base}{target_path}"))
        .body(body_bytes);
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
    mut req: Request,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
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
            if let Some(mut rx) = cancel {
                if *rx.borrow() {
                    return;
                }
                let wait_cancel = async {
                    loop {
                        if rx.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                        if *rx.borrow_and_update() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut c_io, &mut u_io) => {}
                    _ = wait_cancel => {}
                }
            } else {
                let _ = tokio::io::copy_bidirectional(&mut c_io, &mut u_io).await;
            }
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

// ---------------------------------------------------------------- Managed Facet 启动通道（owner-only）

fn managed_key_or_err(key: &str) -> Result<String, LocalError> {
    managed::validate_workspace_key(key).map_err(|e| LocalError {
        status: StatusCode::BAD_REQUEST,
        code: e,
        params: Default::default(),
    })
}

async fn managed_status(
    State(app): State<App>,
    caller: crate::members::Caller,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let home = app.paths.home.clone();
    let out = tokio::task::spawn_blocking(move || managed::read_managed_summary(&home))
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?;
    Ok(Json(out))
}

#[derive(Deserialize, Default)]
struct ManagedAuthorizeReq {
    scope: Option<String>,
    ttl_sec: Option<u64>,
}

async fn managed_authorize(
    State(app): State<App>,
    caller: crate::members::Caller,
    AxumPath(key): AxumPath<String>,
    body: Option<Json<ManagedAuthorizeReq>>,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let ws = managed_key_or_err(&key)?;
    let req = body.map(|j| j.0).unwrap_or_default();
    let scope = req
        .scope
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| managed::DEFAULT_MANAGED_SCOPE.to_string());
    let ttl_ms = req.ttl_sec.unwrap_or(300).clamp(30, 900) * 1000;
    let home = app.paths.home.clone();
    let ticket = tokio::task::spawn_blocking(move || -> Result<managed::OwnerAuthorityTicket, LocalError> {
        let auth = managed::authority_for(&home);
        let t = auth
            .issue_owner_ticket(&ws, &scope, ttl_ms)
            .map_err(|e| LocalError {
                status: StatusCode::BAD_REQUEST,
                code: e,
                params: Default::default(),
            })?;
        if let Err(e) = managed::append_audit(
            &managed::managed_root(&home),
            json!({
                "event": "authorize_issued",
                "workspace_key": t.workspace_key,
                "scope": t.scope,
                "nonce": t.nonce,
                "issuer": t.issuer,
                "expires_at_ms": t.expires_at_ms,
                "at_ms": crate::util::system_ms(),
            }),
        ) {
            tracing::error!(error = %e, "failed to append authorize audit log");
        }
        Ok(t)
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))??;
    Ok(Json(json!({
        "ok": true,
        "nonce": ticket.nonce,
        "expires_at_ms": ticket.expires_at_ms,
        "ticket": ticket,
    })))
}

#[derive(Deserialize, Default)]
struct ManagedStartReq {
    ticket: Option<managed::OwnerAuthorityTicket>,
}

async fn managed_start(
    State(app): State<App>,
    caller: crate::members::Caller,
    AxumPath(key): AxumPath<String>,
    body: Option<Json<ManagedStartReq>>,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let ws = managed_key_or_err(&key)?;
    let ticket = body.and_then(|j| j.0.ticket);
    if ticket.is_none() {
        return Err(LocalError {
            status: StatusCode::FORBIDDEN,
            code: "MISSING_AUTHORITY".into(),
            params: Default::default(),
        });
    }
    let home = app.paths.home.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        let tomb_path = managed::tombstone_path_for(&home, &ws);
        if tomb_path.is_file() {
            let cause = std::fs::read_to_string(&tomb_path).unwrap_or_else(|_| "UNKNOWN".into());
            return Err(LocalError {
                status: StatusCode::CONFLICT,
                code: format!("RESULT_UNKNOWN: {cause}"),
                params: Default::default(),
            });
        }
        if let Some(existing) = managed::get_runtime(&home, &ws) {
            match existing.lane.state() {
                managed::LaneState::ResultUnknown { .. } => {
                    return Err(LocalError {
                        status: StatusCode::CONFLICT,
                        code: "RESULT_UNKNOWN".into(),
                        params: Default::default(),
                    });
                }
                managed::LaneState::Running { .. }
                | managed::LaneState::StartingService { .. }
                | managed::LaneState::EnrollmentDispatching { .. }
                | managed::LaneState::Revoking { .. } => {
                    return Err(LocalError {
                        status: StatusCode::CONFLICT,
                        code: "LANE_BUSY".into(),
                        params: Default::default(),
                    });
                }
                _ => {}
            }
        }

        // Validate ticket signature/expiry/nonce BEFORE consuming lease or spawning.
        let auth = managed::authority_for(&home);
        let scope = managed::DEFAULT_MANAGED_SCOPE;
        let bins = managed::resolve_managed_binaries(&home);
        let (Some(facet_server_bin), Some(browser_bin)) =
            (bins.facet_server_path, bins.facet_browser_path)
        else {
            return Err(LocalError {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: if bins.facet_server.is_none() {
                    "FACET_SERVER_MISSING".into()
                } else {
                    "FACET_BROWSER_MISSING".into()
                },
                params: Default::default(),
            });
        };

        let leases = managed::leases_for(&home);
        let witness = managed::witness_for(&home);
        let state_root = managed::managed_root(&home).join("state");
        let audit_path = managed::audit_log_path_for(&home);
        let freeze = Arc::new(managed::LocalProcessFreezeVerifier::new(
            state_root.clone(),
            leases.clone(),
        ));
        let launcher = Arc::new(managed::StandaloneFacetLauncher {
            facet_server_bin,
            browser_bin,
            state_root,
            listen_addr: "127.0.0.1:0".into(),
        });
        let ticket_auth = Arc::new(managed::TicketBoundAuthorityVerifier::new(
            auth,
            scope,
            ticket,
        ));
        let lane = Arc::new(
            managed::ManagedStartupLane::new(
                ws.clone(),
                Some(tomb_path),
                ticket_auth,
                leases,
                freeze,
                witness.clone(),
                launcher,
            )
            .with_audit_log_path(audit_path),
        );
        let rt = Arc::new(managed::ManagedRuntime::new(
            home.clone(),
            ws.clone(),
            lane.clone(),
            witness,
        ));
        managed::insert_runtime(&home, &ws, rt.clone());

        let state = lane.start();
        match &state {
            managed::LaneState::Running { .. } => {
                let link_file = lane
                    .service_handle()
                    .and_then(|h| h.link_file())
                    .ok_or_else(|| LocalError {
                        status: StatusCode::INTERNAL_SERVER_ERROR,
                        code: "FACET_LINK_MISSING".into(),
                        params: Default::default(),
                    })?;
                let link = std::fs::read_to_string(&link_file).map_err(|_| LocalError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    code: "FACET_LINK_UNREADABLE".into(),
                    params: Default::default(),
                })?;
                let mgr = facet_manager(&home)?;
                let srv = mgr
                    .store()
                    .add_server(&format!("managed-{ws}"), link.trim())
                    .map_err(facet_err)?;
                managed::register_server_binding(&home, &srv.id, rt.clone());
                let _ = managed::append_audit(
                    &managed::managed_root(&home),
                    json!({
                        "event": "started",
                        "workspace_key": ws,
                        "server_id": srv.id,
                        "at_ms": crate::util::system_ms(),
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "server_id": srv.id,
                    "lane": rt.snapshot(),
                }))
            }
            managed::LaneState::PreflightRefused { reason, .. } => {
                let status = match reason {
                    managed::RefusalReason::MissingAuthority(_) => StatusCode::FORBIDDEN,
                    managed::RefusalReason::PriorEnrollmentExists(_)
                    | managed::RefusalReason::ResultUnknownLatched(_)
                    | managed::RefusalReason::LeaseUnavailable(_)
                    | managed::RefusalReason::StopBarrierTripped => StatusCode::CONFLICT,
                    _ => StatusCode::BAD_REQUEST,
                };
                Err(LocalError {
                    status,
                    code: reason.code().into(),
                    params: Default::default(),
                })
            }
            managed::LaneState::ResultUnknown { .. } => Err(LocalError {
                status: StatusCode::CONFLICT,
                code: "RESULT_UNKNOWN".into(),
                params: Default::default(),
            }),
            managed::LaneState::StartupFailed { error, .. } => Err(LocalError {
                status: StatusCode::BAD_GATEWAY,
                code: error.clone(),
                params: Default::default(),
            }),
            _ => Ok(json!({
                "ok": false,
                "lane": rt.snapshot(),
            })),
        }
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))??;
    Ok(Json(result))
}

async fn managed_revoke(
    State(app): State<App>,
    caller: crate::members::Caller,
    AxumPath(key): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let ws = managed_key_or_err(&key)?;
    let home = app.paths.home.clone();
    let Some(rt) = managed::get_runtime(&home, &ws) else {
        return Err(LocalError {
            status: StatusCode::NOT_FOUND,
            code: "MANAGED_LANE_NOT_FOUND".into(),
            params: Default::default(),
        });
    };
    // ① Synchronously close IoGate and broadcast revoke_rx to sever all active WebSockets FIRST.
    let pending = rt.lane.begin_revoke(managed::RevokeReason::ExplicitRevoke);
    // ② Clean up associated VIEWERS & BINDINGS and revoke viewer tokens.
    if let Some(sid) = rt.server_id() {
        workspaces::revoke_server_viewers_and_bindings(&home, &sid).await;
    }
    // ③ Terminate/reap facet-server process tree + ④ release lease and write audit log.
    if let Some(mut p) = pending {
        let lane = rt.lane.clone();
        tokio::task::spawn_blocking(move || {
            p.terminate_and_reap();
            p.finalize(&lane);
        })
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?;
    }
    Ok(Json(json!({
        "ok": true,
        "lane": rt.snapshot(),
    })))
}

async fn managed_stop_barrier(
    State(app): State<App>,
    caller: crate::members::Caller,
    AxumPath(key): AxumPath<String>,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let ws = managed_key_or_err(&key)?;
    let home = app.paths.home.clone();
    let Some(rt) = managed::get_runtime(&home, &ws) else {
        return Err(LocalError {
            status: StatusCode::NOT_FOUND,
            code: "MANAGED_LANE_NOT_FOUND".into(),
            params: Default::default(),
        });
    };
    // ① Synchronously close IoGate + broadcast revoke_rx + trip stop barrier.
    let pending = rt.lane.begin_stop_barrier();
    // ② Tear down viewers & bindings.
    if let Some(sid) = rt.server_id() {
        workspaces::revoke_server_viewers_and_bindings(&home, &sid).await;
    }
    // ③ Reap process tree + ④ release lease & audit.
    if let Some(mut p) = pending {
        let lane = rt.lane.clone();
        tokio::task::spawn_blocking(move || {
            p.terminate_and_reap();
            p.finalize(&lane);
        })
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?;
    }
    Ok(Json(json!({
        "ok": true,
        "lane": rt.snapshot(),
    })))
}

#[derive(Deserialize)]
struct ManagedReconcileReq {
    truth: String,
    #[serde(default)]
    note: String,
}

async fn managed_reconcile(
    State(app): State<App>,
    caller: crate::members::Caller,
    AxumPath(key): AxumPath<String>,
    Json(req): Json<ManagedReconcileReq>,
) -> Result<Json<Value>, LocalError> {
    require_owner_human(&caller)?;
    let ws = managed_key_or_err(&key)?;
    let truth = match req.truth.trim() {
        "confirmed_absent" => managed::ReconcileTruth::ConfirmedAbsent,
        "cleaned_up_external" => managed::ReconcileTruth::CleanedUpExternal(req.note.trim().to_string()),
        _ => return Err(LocalError::invalid("truth", "invalid")),
    };
    let home = app.paths.home.clone();
    let out = tokio::task::spawn_blocking(move || -> Result<Value, LocalError> {
        if let Some(rt) = managed::get_runtime(&home, &ws) {
            if matches!(rt.lane.state(), managed::LaneState::ResultUnknown { .. }) {
                rt.lane.reconcile(truth).map_err(|e| LocalError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    code: e,
                    params: Default::default(),
                })?;
                return Ok(json!({
                    "ok": true,
                    "workspace_key": ws,
                    "reconciled": true,
                    "lane": rt.snapshot(),
                }));
            }
        }
        // Handle disk tombstone / unreconciled witness record after a restart.
        let tomb_path = managed::tombstone_path_for(&home, &ws);
        let has_tomb = tomb_path.is_file();
        let witness = managed::witness_for(&home);
        let has_witness = witness
            .has_unreconciled_readonly(&ws)
            .unwrap_or(true);
        if !has_tomb && !has_witness {
            return Err(LocalError {
                status: StatusCode::CONFLICT,
                code: "NOT_IN_RESULT_UNKNOWN".into(),
                params: Default::default(),
            });
        }
        let previous_cause = std::fs::read_to_string(&tomb_path).ok();
        managed::append_audit(
            &managed::managed_root(&home),
            json!({
                "event": "reconcile",
                "workspace_key": ws,
                "truth": truth.as_str(),
                "note": truth.note(),
                "previous_cause": previous_cause,
                "at_ms": crate::util::system_ms(),
            }),
        )
        .map_err(|e| LocalError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: e,
            params: Default::default(),
        })?;
        match std::fs::remove_file(&tomb_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(LocalError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    code: format!("TOMBSTONE_REMOVE_FAILED: {e}"),
                    params: Default::default(),
                });
            }
        }
        witness
            .reconcile_workspace(&ws, &truth)
            .map_err(|e| LocalError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: e,
                params: Default::default(),
            })?;
        Ok(json!({
            "ok": true,
            "workspace_key": ws,
            "reconciled": true,
        }))
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))??;
    Ok(Json(out))
}

// ---------------------------------------------------------------- Standalone 管理接口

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
    let p = mgr.store().profile(profile_id).ok()?;
    if !p.server.is_empty() {
        return Some(p.server);
    }
    let servers = mgr.store().servers().ok()?;
    if servers.len() == 1 {
        return servers.into_iter().next().map(|s| s.id);
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[test]
    fn default_resolution_never_picks_first_on_multiple_or_falls_back_on_stale() {
        // 无配置且无目标
        let r = resolve_default_profile(None, &[], &[]);
        assert_eq!(r.effective, None);
        assert!(!r.invalid);

        // 单一内置目标且无显式配置
        let r = resolve_default_profile(None, &["s1"], &[]);
        assert_eq!(r.effective.as_deref(), Some("@s1"));
        assert!(!r.invalid);

        // 多个目标无默认不选首项（服务器内置 + 自定义配置）
        let r = resolve_default_profile(None, &["s1"], &["p1"]);
        assert_eq!(r.effective, None);
        assert!(!r.invalid);

        // 多个服务器无默认不选首项
        let r = resolve_default_profile(None, &["s1", "s2"], &[]);
        assert_eq!(r.effective, None);
        assert!(!r.invalid);

        // 显式默认有效（内置 @serverID 与自定义 profile）
        let r = resolve_default_profile(Some("@s2".into()), &["s1", "s2"], &["p1"]);
        assert_eq!(r.effective.as_deref(), Some("@s2"));
        assert!(!r.invalid);

        let r = resolve_default_profile(Some("p1".into()), &["s1"], &["p1", "p2"]);
        assert_eq!(r.effective.as_deref(), Some("p1"));
        assert!(!r.invalid);

        // 失效默认不能回落到另一个身份（即使只剩 1 个目标）
        let r = resolve_default_profile(Some("p_deleted".into()), &["s1"], &[]);
        assert_eq!(r.effective, None);
        assert_eq!(r.configured.as_deref(), Some("p_deleted"));
        assert!(r.invalid);

        let r = resolve_default_profile(Some("@s_deleted".into()), &["s2"], &[]);
        assert_eq!(r.effective, None);
        assert_eq!(r.configured.as_deref(), Some("@s_deleted"));
        assert!(r.invalid);
    }

    #[test]
    fn default_pref_atomic_roundtrip_under_facet_subdir() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_default_profile_pref(dir.path()), None);
        save_default_profile_pref(dir.path(), "@srv1").unwrap();
        let file = dir.path().join("facet").join(DEFAULT_PROFILE_FILE);
        assert!(file.exists());
        assert_eq!(load_default_profile_pref(dir.path()).as_deref(), Some("@srv1"));
        save_default_profile_pref(dir.path(), "prof-2").unwrap();
        assert_eq!(load_default_profile_pref(dir.path()).as_deref(), Some("prof-2"));
        clear_default_profile_pref(dir.path()).unwrap();
        assert_eq!(load_default_profile_pref(dir.path()), None);
        assert!(!file.exists());
        std::fs::write(file, b"{").unwrap();
        let invalid = resolve_default_profile(load_default_profile_pref(dir.path()), &["new"], &[]);
        assert!(invalid.invalid && invalid.effective.is_none());
    }

    #[test]
    fn loopback_proxy_rejects_non_local_upstreams() {
        assert_eq!(
            parse_loopback_http("http://127.0.0.1:18080/"),
            Some(("http://127.0.0.1:18080".into(), "127.0.0.1:18080".into()))
        );
        assert_eq!(
            parse_loopback_http("http://localhost:8080"),
            Some(("http://localhost:8080".into(), "localhost:8080".into()))
        );
        assert_eq!(
            parse_loopback_http("http://[::1]:8080"),
            Some(("http://[::1]:8080".into(), "[::1]:8080".into()))
        );
        assert!(parse_loopback_http("https://127.0.0.1:8080").is_none());
        assert!(parse_loopback_http("http://10.0.0.1:8080").is_none());
        assert!(parse_loopback_http("http://example.com:8080").is_none());
    }

    #[tokio::test]
    async fn legacy_binding_returns_410_and_never_touches_file() {
        let resp = legacy_binding_gone().await.into_response();
        assert_eq!(resp.status(), StatusCode::GONE);

        let dir = tempfile::tempdir().unwrap();
        let app = crate::ssh_transfer::e2e::app(
            dir.path(),
            "http://127.0.0.1:9",
            "dev",
            ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
        );
        let s0 = get_state(State(app.clone())).await.unwrap().0;
        assert_eq!(s0["mode"], "none");
        assert_eq!(s0["legacy_binding_present"], false);

        let legacy_path = dir.path().join(LEGACY_BINDING_FILE);
        let raw = br#"{"endpoint":"http://127.0.0.1:1333","access_key":"dbk_untouched"}"#;
        std::fs::write(&legacy_path, raw).unwrap();

        let s1 = get_state(State(app.clone())).await.unwrap().0;
        assert_eq!(s1["mode"], "none");
        assert_eq!(s1["legacy_binding_present"], true);
        assert_eq!(std::fs::read(&legacy_path).unwrap(), raw);
    }

    #[tokio::test]
    async fn put_default_requires_owner_human_and_validates_target() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::ssh_transfer::e2e::app(
            dir.path(),
            "http://127.0.0.1:9",
            "dev",
            ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
        );
        let mcp_caller = app
            .members
            .caller(
                crate::members::OWNER,
                crate::members::Via::Mcp {
                    session: Some("s1".into()),
                },
            )
            .unwrap();
        assert_eq!(
            put_default_profile(State(app.clone()), mcp_caller, Json(json!({"profile_id": "@s1"})))
                .await
                .unwrap_err()
                .code,
            "ROLE_FORBIDDEN"
        );
        let internal_caller = app
            .members
            .caller(crate::members::OWNER, crate::members::Via::Internal)
            .unwrap();
        assert_eq!(
            put_default_profile(
                State(app.clone()),
                internal_caller,
                Json(json!({"profile_id": "@s1"}))
            )
            .await
            .unwrap_err()
            .code,
            "ROLE_FORBIDDEN"
        );

        let human = app
            .members
            .caller(crate::members::OWNER, crate::members::Via::Machine)
            .unwrap();
        assert_eq!(
            put_default_profile(State(app.clone()), human.clone(), Json(json!({})))
                .await
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            put_default_profile(State(app.clone()), human.clone(), Json(json!({"profile_id": "@"})))
                .await
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            put_default_profile(
                State(app.clone()),
                human.clone(),
                Json(json!({"profile_id": "@missing"}))
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            put_default_profile(
                State(app.clone()),
                human,
                Json(json!({"profile_id": "missing"}))
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn managed_routes_enforce_owner_human_readonly_state_and_reconcile() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::ssh_transfer::e2e::app(
            dir.path(),
            "http://127.0.0.1:9",
            "dev",
            ed25519_dalek::SigningKey::from_bytes(&[11; 32]),
        );

        let mcp_caller = app
            .members
            .caller(
                crate::members::OWNER,
                crate::members::Via::Mcp {
                    session: Some("s1".into()),
                },
            )
            .unwrap();
        let internal_caller = app
            .members
            .caller(crate::members::OWNER, crate::members::Via::Internal)
            .unwrap();
        let human = app
            .members
            .caller(crate::members::OWNER, crate::members::Via::Machine)
            .unwrap();

        // MCP and Internal MUST be rejected on every managed route.
        assert_eq!(
            managed_status(State(app.clone()), mcp_caller.clone())
                .await
                .unwrap_err()
                .code,
            "ROLE_FORBIDDEN"
        );
        assert_eq!(
            managed_status(State(app.clone()), internal_caller)
                .await
                .unwrap_err()
                .code,
            "ROLE_FORBIDDEN"
        );
        assert_eq!(
            managed_authorize(
                State(app.clone()),
                mcp_caller.clone(),
                AxumPath("ws1".into()),
                None
            )
            .await
            .unwrap_err()
            .code,
            "ROLE_FORBIDDEN"
        );
        assert_eq!(
            managed_start(
                State(app.clone()),
                mcp_caller,
                AxumPath("ws1".into()),
                None
            )
            .await
            .unwrap_err()
            .code,
            "ROLE_FORBIDDEN"
        );

        // Read-only status & /browser/state include `managed` and create ZERO files.
        let s = get_state(State(app.clone())).await.unwrap().0;
        assert!(s.get("managed").is_some());
        let ms = managed_status(State(app.clone()), human.clone())
            .await
            .unwrap()
            .0;
        assert!(ms.get("binaries").is_some());
        assert!(!managed::managed_root(&app.paths.home).exists());

        // Start without ticket MUST fail closed with MISSING_AUTHORITY and zero writes.
        let start_err = managed_start(
            State(app.clone()),
            human.clone(),
            AxumPath("ws1".into()),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(start_err.status, StatusCode::FORBIDDEN);
        assert_eq!(start_err.code, "MISSING_AUTHORITY");
        assert!(!managed::managed_root(&app.paths.home).exists());

        // Path traversal key MUST be rejected.
        let bad_key = managed_authorize(
            State(app.clone()),
            human.clone(),
            AxumPath("../evil".into()),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(bad_key.status, StatusCode::BAD_REQUEST);

        // Explicit owner authorize returns a signed ticket.
        let auth_res = managed_authorize(
            State(app.clone()),
            human.clone(),
            AxumPath("ws1".into()),
            None,
        )
        .await
        .unwrap()
        .0;
        assert_eq!(auth_res["ok"], true);
        assert!(auth_res["ticket"]["signature_b64"].as_str().is_some());
        assert!(auth_res["nonce"].as_str().is_some());

        // Simulated disk tombstone from prior crash -> reconcile clears it and logs audit.
        let tomb = managed::tombstone_path_for(&app.paths.home, "ws_crash");
        managed::write_private_atomic_synced(&tomb, b"EOF_AFTER_COMMIT").unwrap();
        let ms2 = managed_status(State(app.clone()), human.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(ms2["tombstones"].as_array().unwrap().len(), 1);
        assert_eq!(ms2["tombstones"][0]["workspace_key"], "ws_crash");

        let rec = managed_reconcile(
            State(app.clone()),
            human,
            AxumPath("ws_crash".into()),
            Json(ManagedReconcileReq {
                truth: "confirmed_absent".into(),
                note: "checked".into(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(rec["reconciled"], true);
        assert!(!tomb.exists());
        let audit_raw =
            std::fs::read_to_string(managed::audit_log_path_for(&app.paths.home)).unwrap();
        assert!(audit_raw.contains("ws_crash"));
        assert!(audit_raw.contains("confirmed_absent"));

        // legacy browser_binding.json must never be created or touched.
        assert!(!app.paths.home.join(LEGACY_BINDING_FILE).exists());
    }
}

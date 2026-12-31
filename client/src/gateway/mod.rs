//! 本机网关：同一套路由挂在两个入口上。
//!
//! - **直接入口**（默认 `0.0.0.0:1234`）：浏览器直接连到这台机器打开管理台。按来源 IP 放行：
//!   本机总是可以；局域网、白名单要用户在设置里允许，并可要求访问码；Host 只接受本机、IP 与局域网名字
//!   （防 DNS 重绑定）。见 `access.rs`。
//! - **远程入口**（随机端口，rathole 的 `local_addr`）：每个请求必须带平台签名的会话凭证和引用它的
//!   网关令牌 v3（服务端 docs/04 §4.4，见 `remote.rs`），校验后进入管理台/终端路由。
//!
//! 路由：`/api/*` 本机接口；`/mcp` AI 助手用的 MCP 接口（只限本机，见 `mcp.rs`）；`/i/{id}/…` 终端（由 looklook-termd 提供）；`/fonts/*` 终端字体；其余为管理台页面。

pub mod access;
mod api;
mod session_focus;

pub use api::create_session;
pub(crate) mod assets;
mod chat;
mod orchestration;
mod branch;
mod input_tap;
pub mod local_mux;
mod shared_mux;
pub mod translator_api;
mod notify;
pub mod ops_api;
pub mod resource_api;
pub mod assistant;
pub mod mcp;
pub mod mcp_workspace;
pub mod plugins;
pub mod workbenches;
mod workbench_runner;
mod push;
pub mod traffic;
pub(crate) mod proxy;
pub mod remote;
pub(crate) mod term_zstd;
mod termd_ws;
#[cfg(test)]
pub(crate) use termd_ws::tests::test_app as test_app_with_termd;

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get};
use axum::Router;
use looklook_protocol::edge_auth;
use looklook_protocol::gateway_token::{self, Kind};

use crate::account::Account;
use crate::error::LocalError;
use crate::instances::Instances;
use crate::paths::Paths;
use crate::store::Store;

pub use proxy::{client as proxy_client, HttpClient};
pub use api::local_only;

/// 请求从哪个入口进来。
#[derive(Debug, Clone)]
pub enum Access {
    Local,
    /// 经平台转发（中转 HTTP 通道）。个人独享站为 `org_ctx: None`（`Actor::Owner`）；
    /// 组织共享云机站（`Kind::OrgHost`）带入已验签的组织成员上下文（`Actor::SharedMember`）。
    Remote { host: String, proto: String, org_ctx: Option<crate::actor::OrgSessionCtx> },
    /// 经 WebRTC 或直连 mux 通道（服务端 docs/06 / docs/09）：只有已授权的连接才能发请求。
    Rtc { origin: String, org_ctx: Option<crate::actor::OrgSessionCtx> },
}

impl Access {
    pub fn is_local(&self) -> bool {
        matches!(self, Access::Local)
    }
}

pub struct Inner {
    pub account: Arc<Account>,
    pub instances: Arc<Instances>,
    pub updater: Arc<crate::updater::Updater>,
    pub metrics: Arc<crate::metrics::Metrics>,
    /// 后台线路测速（自动选择、偏慢提示）
    pub relay_watch: Arc<crate::relay_watch::RelayWatch>,
    /// 终端文件传输：进行中的分块上传（docs/FILE_TRANSFER.md §4）
    pub transfers: Arc<crate::transfer::Transfers>,
    /// Claude Code 对话界面（docs/CLAUDE_UI.md）
    pub chat: Arc<crate::chat::Chat>,
    pub store: Arc<Store>,
    pub paths: Paths,
    pub ui_addr: SocketAddr,
    pub http: HttpClient,
    /// 直接访问控制（局域网、白名单、访问码、打开地址），改设置时同步更新
    pub access: RwLock<access::AccessConfig>,
    pub limiter: access::Limiter,
    /// 白名单里域名（DDNS）的解析结果
    pub resolved: Arc<access::Resolved>,
    /// 这台机器的局域网 IP（启动时取一次，只用于显示）
    pub lan_ips: Vec<IpAddr>,
    /// 远程入口的凭证缓存与 jti 去重
    pub remote: remote::Verifier,
    /// 管理台经 WebRTC 的连接（src/rtc）
    pub rtc: Arc<crate::rtc::Rtc>,
    /// 本机 App 连同一账户其他电脑的连接（src/rtc/outbound.rs）
    pub outbound: Arc<crate::rtc::outbound::Outbound>,
    /// 从另一台电脑导入 SSH 主机：进行中的导出与导入（src/ssh_transfer.rs）
    pub ssh_transfer: crate::ssh_transfer::SshTransfer,
    /// 设置在电脑之间同步（src/settings_sync.rs）
    pub sync: Arc<crate::settings_sync::Syncer>,
    /// 飞书通知（src/notify.rs）
    pub notify: Arc<crate::notify::Notifier>,
    /// 插件（src/plugins.rs）
    pub plugins: Arc<crate::plugins::Plugins>,
    /// 公网 HTTPS 直连（src/direct_tls.rs）
    pub direct: Arc<crate::direct_tls::Direct>,
    /// 共享电脑：按地址加进来的其他看看（src/shared_pcs.rs）
    pub shared: Arc<crate::shared_pcs::SharedPcs>,
    /// 共享云机单写者会话接管锁（crate::actor）
    pub controllers: crate::actor::SessionControllers,
    /// 云端团队空间薄适配层与正在运行的云端任务表（crate::cloud_space）
    pub cloud: crate::cloud_space::CloudSpace,
    /// Claude 翻译官（输入出口语言翻译 + 输出块 sidecar 缓存）
    pub translator: Arc<crate::translator::Translator>,
    /// 双向 SDK ↔ API 协议桥（让本地原生 Claude Code / Codex 直连云端原生会话）
    pub sdk_bridge: Arc<crate::sdk_bridge::SdkBridge>,
}

impl Inner {
    pub fn access(&self) -> access::AccessConfig {
        self.access.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 把浏览器打开地址写到 `run/open`（`looklook open`、托盘菜单使用），返回不带结尾 `/` 的地址。
    pub fn write_open_file(&self) -> std::io::Result<String> {
        let base = match self.access().open_host() {
            Some(h) => format!("http://{}:{}", h.url_host(), self.ui_addr.port()),
            None => format!("http://{}", self.ui_addr),
        };
        std::fs::write(self.paths.home.join("run").join("open"), &base)?;
        Ok(base)
    }

    /// 管理台的访问情况，界面据此显示端口、局域网地址与安全提醒。
    pub fn console_info(&self) -> serde_json::Value {
        let c = self.access();
        let lan_ips = access::own_lan_ips();
        serde_json::json!({
            "port": self.ui_addr.port(),
            "lan_ips": lan_ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
            "in_container": access::in_container(),
            "allow_lan": c.allow_lan,
            "allowed_ips": c.allowed_ips.len(),
            "code_enabled": c.code_enabled,
        })
    }
}

pub type App = Arc<Inner>;

// The platform reserves and strips X-LL-* before proxying browser requests.
pub const CLIENT_HEADER: &str = "x-looklook-client";

pub fn router(app: App) -> Router {
    Router::new()
        .nest("/api", api::routes(app.clone()))
        .route("/i/{id}", get(|axum::extract::Path(id): axum::extract::Path<String>| async move { Redirect::permanent(&format!("/i/{id}/")) }))
        .route("/i/{id}/", any(terminal))
        .route("/i/{id}/{*rest}", any(terminal))
        // 插件的页面和画面（`/p/<名>/…` → 插件的 Unix Socket），见 plugins.rs
        .merge(plugins::page_routes())
        .merge(crate::sdk_bridge::SdkBridge::data_routes())
        .route(looklook_protocol::rtc::OFFER_PATH, axum::routing::post(crate::rtc::offer))
        .route(looklook_protocol::multipath::FAST_RELAY_PATH, get(crate::rtc::multipath::fast_relay_entry))
        .route(mcp::PATH, axum::routing::post(mcp::handle).get(mcp::not_allowed).delete(mcp::not_allowed))
        // 助理的大脑用的工具（只认它的令牌，见 assistant.rs）
        .route(assistant::MCP_PATH, axum::routing::post(assistant::mcp).get(assistant::mcp_not_allowed).delete(assistant::mcp_not_allowed))
        .route(crate::chat::hooks::PATH, axum::routing::post(chat::hook))
        .route("/fonts/{*path}", get(assets::font))
        .route("/static/term.js", get(assets::term_js))
        .route("/static/web.js", get(assets::web_js))
        .fallback(assets::ui)
        .merge(workbenches::public_routes())
        // 统一身份与权限闸口（actor.rs）：本机与个人独享恒为 Owner；共享云机按 ActorCap/OrgHost 验签并硬拦截 shared_pcs 访问云端/平台
        .layer(middleware::from_fn_with_state(app.clone(), crate::actor::actor_gate))
        .layer(middleware::from_fn_with_state(app.clone(), to_shared))
        .layer(middleware::from_fn_with_state(app.clone(), remote_gate))
        .layer(middleware::from_fn(http_gzip_middleware))
        .layer(middleware::from_fn(security_headers))
        .with_state(app)
}

async fn http_gzip_middleware(req: Request, next: Next) -> Response {
    use std::io::Write;
    use futures_util::StreamExt;

    let req_path = req.uri().path().to_string();
    let method = req.method().clone();
    let wants_gzip = method != Method::HEAD
        && req.headers().get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
    let resp = next.run(req).await;
    if !wants_gzip || resp.status() == StatusCode::SWITCHING_PROTOCOLS || resp.headers().contains_key(header::CONTENT_ENCODING) {
        return resp;
    }
    let ct = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let is_sse = ct.starts_with("text/event-stream");
    let compressible = is_sse || ct.starts_with("text/") || ["json", "javascript", "xml", "wasm"].iter().any(|k| ct.contains(k));
    if !compressible {
        return resp;
    }
    if !is_sse {
        if let Some(len) = resp.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
            if len < 1024 {
                return resp;
            }
        }
    }
    let (mut parts, body) = resp.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts.headers.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let stream = futures_util::stream::unfold((body.into_data_stream(), Some(encoder), is_sse, req_path), |(mut s, mut enc, is_sse, path)| async move {
        let Some(mut z) = enc.take() else { return None };
        loop {
            match s.next().await {
                Some(Ok(chunk)) => {
                    let raw = chunk.len() as u64;
                    if z.write_all(&chunk).is_err() {
                        return None;
                    }
                    if is_sse && z.flush().is_err() {
                        return None;
                    }
                    let out = std::mem::take(z.get_mut());
                    traffic::record_bytes("", &path, raw, out.len() as u64);
                    if !out.is_empty() {
                        return Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(out)), (s, Some(z), is_sse, path)));
                    }
                }
                Some(Err(e)) => return Some((Err(std::io::Error::other(e)), (s, None, is_sse, path))),
                None => {
                    let tail = z.finish().unwrap_or_default();
                    traffic::record_bytes("", &path, 0, tail.len() as u64);
                    if tail.is_empty() {
                        return None;
                    }
                    return Some((Ok(axum::body::Bytes::from(tail)), (s, None, is_sse, path)));
                }
            }
        }
    });
    Response::from_parts(parts, axum::body::Body::from_stream(stream))
}

/// 本机、局域网打开不需要账户；远程打开（专属地址、WebRTC）要登录且会员有效。
/// 不能用时只留状态接口，远程页面据此说明原因、引导续费。
async fn remote_gate(State(app): State<App>, req: Request, next: Next) -> Response {
    let local = req.extensions().get::<Access>().is_none_or(Access::is_local);
    if local || req.uri().path() == "/api/status" || req.uri().path().starts_with(crate::sdk_bridge::BRIDGE_PREFIX) {
        return next.run(req).await;
    }
    let gate = app.account.gate();
    if gate.allowed() {
        return next.run(req).await;
    }
    if req.uri().path() == looklook_protocol::rtc::OFFER_PATH
        || req.uri().path() == looklook_protocol::multipath::FAST_RELAY_PATH
    {
        let status = if matches!(gate, crate::account::Gate::LoggedOut) {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::FORBIDDEN
        };
        return (status, axum::Json(serde_json::json!({ "error": gate.reject_code() }))).into_response();
    }
    if req.uri().path().starts_with("/api/") {
        return LocalError::locked(gate.reason()).into_response();
    }
    let kind = match gate.reason() {
        Some("MEMBERSHIP_EXPIRED") => "locked_expired",
        Some(crate::account::OFFLINE_TOO_LONG) => "locked_offline",
        _ => "locked",
    };
    assets::message_page(StatusCode::FORBIDDEN, kind)
}

/// 管理台、终端页只允许同源嵌入（本机直连的终端页改用 CSP `frame-ancestors`，见 `terminal`）；地址里的一次性口令不随 Referer 泄露。
async fn security_headers(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.entry("x-frame-options").or_insert(HeaderValue::from_static("SAMEORIGIN"));
    }
    h.entry("x-content-type-options").or_insert(HeaderValue::from_static("nosniff"));
    h.entry("referrer-policy").or_insert(HeaderValue::from_static("no-referrer"));
    r
}

/// 是否包含反向代理或内网穿透软件附加的转发头。
fn has_proxy_headers(h: &HeaderMap) -> bool {
    const KEYS: &[&str] = &[
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
        "cf-connecting-ip",
        "true-client-ip",
    ];
    KEYS.iter().any(|k| h.contains_key(*k))
}

/// Host 头主机名（去掉端口与方括号后）是否为本机回环。
fn is_loopback_host(name: &str) -> bool {
    let n = name.trim_end_matches('.');
    n.eq_ignore_ascii_case("localhost")
        || n.to_ascii_lowercase().ends_with(".localhost")
        || n.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// 直接入口：按来源 IP 放行，识别反代/穿透来源强制认证，检查 Host，需要时检查访问码。
pub async fn local_guard(State(app): State<App>, mut req: Request, next: Next) -> Response {
    use looklook_protocol::direct as dp;
    // 没有连接信息只会出现在测试里，按本机处理。
    let conn = req.extensions().get::<ConnectInfo<Conn>>().map(|c| c.0);
    let peer_ip = conn.map(|c| c.remote.ip().to_canonical()).unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let tls = conn.is_some_and(|c| c.tls);
    let path = req.uri().path();
    if req.method() == Method::GET && path.starts_with(dp::ACME_CHALLENGE_PREFIX) {
        return app.direct.challenge(path);
    }
    if req.method() == Method::GET && path == dp::PING_PATH && tls {
        return ([(header::CACHE_CONTROL, "no-store")], dp::PING_BODY).into_response();
    }

    let cfg = app.access();
    let custom_hosts = app.direct.custom_hosts();
    let req_host = host_name(req.headers());
    let proxied = has_proxy_headers(req.headers());
    let custom_match = req_host.and_then(|h| app.direct.match_custom_host(h));
    let is_custom_host = custom_match.is_some();
    let is_custom_public = custom_match.as_ref().is_some_and(|m| m.kind != looklook_protocol::direct::EndpointKind::Lan);
    let is_https_custom = custom_match.as_ref().is_some_and(|m| !m.explicit_http);

    // 真正的本机直连（免密）：不能是 TLS 端口转发，不能带反代头，也不能是穿透域名；
    // 回环来源还要求 Host 本身是 localhost / 127.0.0.1 / ::1（或用户设的本机 open_host），防止 frpc/cloudflared 转到 127.0.0.1 时绕过认证。
    let open_host = cfg.open_host();
    let loopback_host_ok = req_host.is_some_and(|h| is_loopback_host(h) || open_host.as_ref().is_some_and(|oh| oh.matches(&h.trim_end_matches('.').to_ascii_lowercase())));
    let genuine_loopback = peer_ip.is_loopback() && !tls && !proxied && !is_custom_public && loopback_host_ok;
    let same_host = !tls
        && !proxied
        && !is_custom_public
        && (conn.and_then(|c| c.local).is_some_and(|l| !peer_ip.is_loopback() && l.ip().to_canonical() == peer_ip) || access::local_from(peer_ip));

    let mut peer = if genuine_loopback || same_host {
        access::Peer::Local
    } else if is_custom_public || proxied {
        // 凡是匹配外部穿透/公网域名，或带反代转发头的请求，一律按公网入口强制要求认证，绝不当成免密本机或免密局域网
        if (tls && app.direct.accepts_public()) || is_custom_host {
            access::Peer::Public
        } else {
            access::Peer::Denied
        }
    } else {
        let mut p = access::classify(peer_ip, &cfg, false, &app.resolved.ips(&cfg));
        if p == access::Peer::Local {
            // peer_ip 是 127.0.0.1 但没过 genuine_loopback（例如 frp TCP 隧道带了外部 Host 或走 TLS）
            p = if (tls && app.direct.accepts_public()) || is_custom_host {
                access::Peer::Public
            } else {
                access::Peer::Denied
            };
        }
        if p == access::Peer::Denied && app.resolved.refresh_if_stale(&cfg).await {
            p = access::classify(peer_ip, &cfg, false, &app.resolved.ips(&cfg));
        }
        if p == access::Peer::Denied && tls && app.direct.accepts_public() {
            p = access::Peer::Public;
        }
        p
    };

    if !req_host.is_some_and(|n| access::host_allowed_with_custom(n, open_host.as_ref(), &custom_hosts)) {
        if peer == access::Peer::Denied {
            return assets::denied_page(&peer_ip.to_string());
        }
        return (StatusCode::FORBIDDEN, "forbidden host").into_response();
    }
    // 连通性探活：Host 已通过校验且来源不是 Denied（支持反代明文 HTTP 转发与局域网测试；反代漏传 Host 会在上面直接 403）
    if req.method() == Method::GET && path == dp::PING_PATH && peer != access::Peer::Denied {
        return ([(header::CACHE_CONTROL, "no-store")], dp::PING_BODY).into_response();
    }
    // 浏览器经本机回环、局域网/公网 TLS，或用户配置的 HTTPS 穿透/反代连 `/__looklook/mux`（凭平台签发的 DirectGrant 认证）
    if (tls || genuine_loopback || is_https_custom) && req.method() == Method::GET && req.uri().path() == dp::MUX_PATH {
        if peer == access::Peer::Denied && (is_https_custom || (tls && (cfg.allow_lan || app.direct.accepts_public()))) {
            peer = access::Peer::Public;
        }
        if peer != access::Peer::Denied {
            return crate::rtc::mux::entry(&app, peer_ip, tls, is_https_custom, req).await;
        }
    }
    // 移动端多路径直连 `/__looklook/mp`（LL-MP v1 → LL-Mux v2，凭平台签发的 DirectGrant 认证）
    if (tls || genuine_loopback || is_https_custom)
        && req.method() == Method::GET
        && req.uri().path() == looklook_protocol::multipath::DIRECT_MP_PATH
    {
        if peer == access::Peer::Denied && (is_https_custom || (tls && (cfg.allow_lan || app.direct.accepts_public()))) {
            peer = access::Peer::Public;
        }
        if peer != access::Peer::Denied {
            return crate::rtc::multipath::direct_mp_entry(&app, peer_ip, tls, is_https_custom, req).await;
        }
    }
    if peer == access::Peer::Denied {
        return assets::denied_page(&peer_ip.to_string());
    }
    if (tls || is_https_custom) && req.uri().path() == dp::CLIENT_PATH {
        return direct_entry(&app, peer_ip, req).await;
    }
    let site = req.method() == Method::GET && req.uri().path().starts_with("/api/fs/site/");
    let bridge = req.uri().path().starts_with(crate::sdk_bridge::BRIDGE_PREFIX);
    let secure_cookie = tls || is_https_custom || req.headers().get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https");
    let direct_cookie = own_cookies(req.headers(), crate::direct_tls::COOKIE)
        .find(|v| app.direct.cookie_ok(Some(v), &cfg, &app.account))
        .map(str::to_owned);
    let access_cookie = own_cookies(req.headers(), access::COOKIE)
        .find(|v| ct_eq(v, &cfg.cookie_value()))
        .map(str::to_owned);
    let valid_cookie = direct_cookie.as_deref().or(access_cookie.as_deref());
    let tunnel = custom_match.as_ref().map(|m| access::TunnelHost { host: &m.host, trust_forwarded: m.trust_forwarded });
    let visitor = access::visitor_key(peer, peer_ip, req.headers(), valid_cookie, tunnel);
    let client_ip = if peer != access::Peer::Local && peer_ip.is_loopback() && tunnel.is_some_and(|t| t.trust_forwarded) {
        access::forwarded_ip(req.headers()).unwrap_or(peer_ip)
    } else {
        peer_ip
    };
    if req.method() == Method::GET && req.uri().path() == shared_mux::PATH {
        if peer == access::Peer::Local || !(tls || is_https_custom) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let key = access::visitor_key(peer, peer_ip, req.headers(), None, tunnel);
        return shared_mux::entry(app, req, key, client_ip, peer == access::Peer::Public);
    }
    if !site && !bridge && peer == access::Peer::Public && direct_cookie.is_none() {
        if req.uri().path() == access::FORM_PATH && req.method() == Method::POST {
            if req.headers().contains_key(header::ORIGIN) && !origin_matches(req.headers(), &Access::Local) {
                return StatusCode::FORBIDDEN.into_response();
            }
            let name = cookie_name(req.headers(), crate::direct_tls::COOKIE);
            return submit_public_code(&app, &cfg, &visitor, client_ip, secure_cookie, &name, req).await;
        }
        if req.uri().path().starts_with("/api/") {
            return LocalError::new("ACCESS_CODE_REQUIRED").into_response();
        }
        let next_path = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
        let short = (!crate::direct_tls::public_code_ok(&cfg)).then_some(access::CodeError::Short);
        return assets::code_page(next_path, short);
    }
    if !site && !bridge && peer.needs_code(&cfg) && access_cookie.is_none() {
        if req.uri().path() == access::FORM_PATH && req.method() == Method::POST {
            if req.headers().contains_key(header::ORIGIN) && !origin_matches(req.headers(), &Access::Local) {
                return StatusCode::FORBIDDEN.into_response();
            }
            return submit_code(&app, &cfg, &visitor, client_ip, secure_cookie, req).await;
        }
        if req.uri().path().starts_with("/api/") {
            return LocalError::new("ACCESS_CODE_REQUIRED").into_response();
        }
        let next_path = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
        return assets::code_page(next_path, None);
    }
    req.extensions_mut().insert(Access::Local);
    req.extensions_mut().insert(peer);
    req.extensions_mut().insert(access::VisitorKey(visitor));
    next.run(req).await
}

/// 一小时内全局访问码失败超过阈值时，通过已有通知渠道给主人发一次安全提醒。
fn notify_code_abuse(app: &App) {
    app.notify.alert_owner(
        app,
        "访问码失败次数过多",
        "Too many failed access code attempts",
        "过去一小时内这台电脑的访问码累计输错超过 100 次，已自动放慢每次校验速度（正确访问码仍可登录，不会锁死）。如非本人操作，建议检查公网入口或更换访问码。",
        "More than 100 failed access code attempts in the past hour. Submissions are now slowed down automatically (valid codes still work). Check your public endpoints or rotate the access code if unexpected.",
    );
}

/// 访问码表单：按 `visitor_key` 指数退避，全局超阈值只降速不锁死；对了就发 Cookie 并回到原来的页面。
async fn submit_code(app: &App, cfg: &access::AccessConfig, visitor_key: &str, ip: IpAddr, secure_cookie: bool, req: Request) -> Response {
    use axum::extract::FromRequest;
    let name = cookie_name(req.headers(), access::COOKIE);
    let form = axum::Form::<std::collections::HashMap<String, String>>::from_request(req, &()).await.map(|f| f.0).unwrap_or_default();
    let field = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    // 只回到本站的相对路径
    let next = Some(field("next")).filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\")).unwrap_or("/");
    if let Some(wait) = app.limiter.retry_after(visitor_key) {
        return assets::code_page(next, Some(access::CodeError::Wait(wait)));
    }
    if app.limiter.global_slow(visitor_key) {
        tokio::time::sleep(app.limiter.slow_delay()).await;
    }
    if !cfg.code_matches(field("code")) {
        let out = app.limiter.fail(visitor_key);
        if out.global_alert {
            tracing::warn!(fails = out.global_fails, "访问码一小时内累计失败超过阈值，已开启提交降速并通知主人");
            notify_code_abuse(app);
        }
        tracing::warn!(%ip, visitor = %visitor_key, "访问码错误");
        let err = match out.wait_secs {
            Some(s) => access::CodeError::WrongWait(s),
            None => access::CodeError::Wrong,
        };
        return assets::code_page(next, Some(err));
    }
    app.limiter.clear(visitor_key);
    let mut r = Redirect::to(next).into_response();
    let secure = if secure_cookie { "; Secure" } else { "" };
    let c = format!("{name}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000{secure}", cfg.cookie_value());
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&c).expect("cookie"));
    r
}

/// 公网 / 穿透来源提交访问码（docs/09 §4.3、TRANSPORT_DESIGN §8）：至少 12 位，按 `visitor_key` 指数退避，全局超阈值只降速不锁死，对了发 `ll_direct`。
async fn submit_public_code(app: &App, cfg: &access::AccessConfig, visitor_key: &str, ip: IpAddr, secure_cookie: bool, name: &str, req: Request) -> Response {
    use axum::extract::FromRequest;
    let form = axum::Form::<std::collections::HashMap<String, String>>::from_request(req, &()).await.map(|f| f.0).unwrap_or_default();
    let field = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    let next = Some(field("next")).filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\")).unwrap_or("/");
    match app.direct.submit_code_ext(cfg, &app.limiter, visitor_key, ip, field("code"), next, secure_cookie, name, || notify_code_abuse(app)).await {
        Ok(r) => r,
        Err(e) => assets::code_page(next, Some(e)),
    }
}

/// `/__looklook/direct`（docs/09 §5）：GET 返回页面；POST 提交平台签的票据（`{"grant": "..."}`）。
async fn direct_entry(app: &App, ip: IpAddr, req: Request) -> Response {
    if req.method() == Method::GET {
        return crate::direct_tls::grant_page();
    }
    if req.method() != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let origin = format!("https://{host}");
    let name = cookie_name(req.headers(), crate::direct_tls::COOKIE);
    // 只接受本页面自己发的请求
    if req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()).is_some_and(|o| !o.eq_ignore_ascii_case(&origin)) {
        return LocalError::new("CSRF_FAILED").into_response();
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), 16 * 1024).await else { return StatusCode::PAYLOAD_TOO_LARGE.into_response() };
    #[derive(serde::Deserialize)]
    struct Body {
        grant: String,
    }
    let Ok(b) = serde_json::from_slice::<Body>(&body) else { return StatusCode::BAD_REQUEST.into_response() };
    app.direct.accept_grant(&app.account, ip, &origin, &b.grant, &name)
}

/// 远程入口：验证会话凭证与网关令牌后进入管理台/终端路由。
async fn relay_entry(app: App, inner: Router, mut req: Request) -> Response {
    let header = |h: &HeaderMap, name: &str| h.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (cap, token) = (header(req.headers(), edge_auth::CAP_HEADER), header(req.headers(), gateway_token::HEADER));
    let remote = match app.remote.verify(&app.account, &cap, &token) {
        Ok(r) => r,
        Err(why) => {
            tracing::debug!(why, "远程请求未通过校验");
            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
        }
    };
    req.headers_mut().remove(gateway_token::HEADER);
    req.headers_mut().remove(edge_auth::CAP_HEADER);
    let proto = req
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .filter(|p| *p == "http" || *p == "https")
        .unwrap_or("https")
        .to_string();
    let org_ctx = match remote.kind {
        Kind::UserHost => None,
        Kind::OrgHost => remote.org_ctx.clone(),
    };
    req.extensions_mut().insert(remote.clone());
    req.extensions_mut().insert(Access::Remote { host: remote.host, proto, org_ctx });
    use tower::ServiceExt;
    inner.oneshot(req).await.into_response()
}

/// 终端：`/i/{id}/…` → 对应 looklook-termd。
async fn terminal(State(app): State<App>, req: Request) -> Response {
    let access = req.extensions().get::<Access>().cloned().unwrap_or(Access::Local);
    let id = req.uri().path().trim_start_matches("/i/").split('/').next().unwrap_or("").to_string();
    let Some(session_id) = app.instances.endpoint(&id).await else {
        return assets::message_page(StatusCode::SERVICE_UNAVAILABLE, "not_running");
    };
    if proxy::is_websocket(req.headers()) && !origin_matches(req.headers(), &access) {
        return (StatusCode::FORBIDDEN, "origin").into_response();
    }
    // 手机上本地翻看、选择文字用的回滚区（src-term/touch.js）。跟终端页同一个地址下，本机、中转、WebRTC 都能取到。
    if req.method() == Method::GET && req.uri().path() == format!("/i/{id}/ll-history") {
        let query = req.uri().query().unwrap_or("").to_string();
        let q = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')?.parse::<usize>().ok());
        let n = q("n").unwrap_or(2000);
        let since = q("since").zip(q("w"));
        return match app.instances.history(&id, n.min(10000), since).await {
            Some(v) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(v)).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let index = req.method() == Method::GET && req.uri().path() == format!("/i/{id}/");
    if index {
        let boot = termd_ws::term_boot_tag(&app, &id);
        if let Some(page) = assets::term_page(Some(&boot)) {
            return page;
        }
    }

    let p = req.uri().path();
    if p == format!("/i/{id}/token") && req.method() == Method::GET {
        return ([(header::CACHE_CONTROL, "no-store")], axum::Json(serde_json::json!({ "token": "" }))).into_response();
    }
    if p == format!("/i/{id}/ws") && proxy::is_websocket(req.headers()) {
        return termd_ws::serve_legacy_ws(app, id, session_id, req).await;
    }
    if p == format!("/i/{id}/term") && proxy::is_websocket(req.headers()) {
        return termd_ws::serve_term_ws(app, id, session_id, req).await;
    }
    if p == format!("/i/{id}/term-history") {
        return termd_ws::serve_term_history(app, id, session_id, req).await;
    }
    assets::message_page(StatusCode::NOT_FOUND, "not_found")
}

/// 写请求与 WebSocket 的来源检查：`Origin` 必须是当前站点本身。
pub fn origin_matches(h: &HeaderMap, access: &Access) -> bool {
    let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        // 非浏览器请求没有 Origin；本机入口已有访问口令，远程入口已有网关令牌。
        return true;
    };
    match access {
        // 同一个端口同时提供 HTTP 和 HTTPS（docs/09 §4.2），两个源都是这台电脑自己的页面
        Access::Local => {
            let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
            origin.eq_ignore_ascii_case(&format!("http://{host}")) || origin.eq_ignore_ascii_case(&format!("https://{host}"))
        }
        // 平台转发的主机名不带端口（开发环境的非标准端口会出现在 Origin 里），只比较协议与主机名。
        Access::Remote { host, proto, .. } => origin
            .split_once("://")
            .is_some_and(|(scheme, rest)| scheme.eq_ignore_ascii_case(proto) && strip_port(rest).eq_ignore_ascii_case(strip_port(host))),
        // 通道上的请求由 Service Worker 转来，浏览器不会带 Origin；带了就必须是稳定地址本身。
        Access::Rtc { origin: own, .. } => origin.eq_ignore_ascii_case(own),
    }
}

fn strip_port(hostport: &str) -> &str {
    match hostport.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => hostport,
    }
}

/// 请求头 Host 里的主机名（去掉端口与 IPv6 方括号）。
fn host_name(h: &HeaderMap) -> Option<&str> {
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok())?;
    Some(if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map(|(n, _)| n).unwrap_or(host)
    })
}



pub fn cookie<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| kv.trim().strip_prefix(name).and_then(|r| r.strip_prefix('=')))
}

/// 浏览器的 Cookie 不分端口：同一个域名 / IP 上不同端口的几个看看共用一个 Cookie 罐，同名 Cookie 会互相覆盖
/// （开了访问码的两个实例来回顶掉对方的登录）。所以看看自己发的 Cookie 在地址带端口时名字后面加 `_端口`。
pub fn cookie_name(h: &HeaderMap, base: &str) -> String {
    match host_port(h) {
        Some(p) => format!("{base}_{p}"),
        None => base.to_string(),
    }
}

/// 读看看自己的 Cookie：先带端口的名字，再升级前发的老名字（值照样校验，别的实例发的对不上）。
pub fn own_cookies<'a>(h: &'a HeaderMap, base: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let named = host_port(h).and_then(|p| cookie(h, &format!("{base}_{p}")));
    named.into_iter().chain(cookie(h, base))
}

/// 这个 Cookie 名是不是看看自己的 `base`（含带端口的）。
pub fn is_own_cookie(name: &str, base: &str) -> bool {
    name.strip_prefix(base).is_some_and(|r| r.is_empty() || r.strip_prefix('_').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
}

/// `Host` 里的端口（`[::1]:1234` / `a.b:1234`；没写端口返回 None）
fn host_port(h: &HeaderMap) -> Option<&str> {
    let host = h.get(header::HOST)?.to_str().ok()?;
    let rest = match host.strip_prefix('[') {
        Some(r) => r.split_once(']')?.1,
        None => host,
    };
    let p = rest.rsplit_once(':')?.1;
    (!p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit())).then_some(p)
}

pub(crate) fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 连接两端的地址：判断“从这台机器自己连过来”（两端同一个 IP）要用到本端地址。
#[derive(Debug, Clone, Copy)]
pub struct Conn {
    pub remote: SocketAddr,
    pub local: Option<SocketAddr>,
    /// 这条连接是 HTTPS（公网直连，docs/09）
    pub tls: bool,
}

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, tokio::net::TcpListener>> for Conn {
    fn connect_info(s: axum::serve::IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        // 每个新连接调用一次，顺便关掉 Nagle：终端按键与回显都是小包，不能攒着等确认
        // （macOS / Windows 的回环上能多等几十到两百毫秒）。
        let _ = s.io().set_nodelay(true);
        Conn { remote: *s.remote_addr(), local: s.io().local_addr().ok(), tls: false }
    }
}

pub async fn serve(listener: tokio::net::TcpListener, app: axum::Router, shutdown: tokio_util::sync::CancellationToken) {
    // 带上连接的来源地址，直接入口按来源 IP 放行。
    let r = axum::serve(listener, app.into_make_service_with_connect_info::<Conn>()).with_graceful_shutdown(async move { shutdown.cancelled().await }).await;
    if let Err(e) = r {
        tracing::error!(error = %e, "网关退出");
    }
}

/// 管理台入口（docs/09 §4.2）：同一个端口同时提供 HTTP 和 HTTPS。每条连接先看第一个字节，`0x16`（TLS ClientHello）
/// 就做 TLS 握手（证书由 [`crate::direct_tls`] 热替换），其余按明文 HTTP 处理。没有证书时 TLS 握手失败，和以前一样只有 HTTP。
pub async fn serve_console(listener: tokio::net::TcpListener, app: axum::Router, direct: Arc<crate::direct_tls::Direct>, shutdown: tokio_util::sync::CancellationToken) {
    let acceptor = tokio_rustls::TlsAcceptor::from(direct.tls_config());
    loop {
        let (stream, remote) = tokio::select! {
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(e) => {
                    // 文件描述符用完之类：歇一下再接
                    tracing::debug!(error = %e, "管理台 accept 失败");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = shutdown.cancelled() => break,
        };
        let _ = stream.set_nodelay(true);
        let local = stream.local_addr().ok();
        let (app, acceptor, shutdown) = (app.clone(), acceptor.clone(), shutdown.clone());
        tokio::spawn(async move {
            let mut first = [0u8; 1];
            // 浏览器预连接的 socket 可能过一会儿才发请求
            let tls = match tokio::time::timeout(std::time::Duration::from_secs(60), stream.peek(&mut first)).await {
                Ok(Ok(1)) => first[0] == 0x16,
                _ => return,
            };
            let conn = Conn { remote, local, tls };
            if tls {
                let Ok(Ok(s)) = tokio::time::timeout(std::time::Duration::from_secs(15), acceptor.accept(stream)).await else { return };
                serve_conn(s, conn, app, shutdown).await;
            } else {
                serve_conn(stream, conn, app, shutdown).await;
            }
        });
    }
}

async fn serve_conn<S>(io: S, conn: Conn, app: axum::Router, shutdown: tokio_util::sync::CancellationToken)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use tower::ServiceExt;
    let svc = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
        req.extensions_mut().insert(ConnectInfo(conn));
        app.clone().oneshot(req.map(axum::body::Body::new))
    });
    let builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
    let c = builder.serve_connection_with_upgrades(TokioIo::new(io), svc);
    tokio::pin!(c);
    tokio::select! {
        _ = c.as_mut() => {}
        _ = shutdown.cancelled() => {
            c.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), c).await;
        }
    }
}

pub fn local_app(app: App) -> Router {
    router(app.clone())
        .merge(plugins::host_routes().with_state(app.clone()))
        .layer(middleware::from_fn_with_state(app.clone(), to_peer))
        .layer(middleware::from_fn_with_state(app, local_guard))
}

// Bind every relative Selkies asset and WebSocket to the same device as the
// iframe. The device is never remembered by profile name, even across tabs.
// This alias grants no route to writes or to an arbitrary upstream path.
fn viewer_destination(req: &Request) -> Result<Option<(String, String)>, LocalError> {
    use std::sync::LazyLock;
    let Some(suffix) = req.uri().path().strip_prefix("/api/browser/peer/") else {
        return Ok(None);
    };
    static VIEWER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^([A-Za-z0-9_-]{1,128})/(profiles/(?:%40|@)?[A-Za-z0-9_-]{1,64}/",
            r"(?:workspace-view/[A-Za-z0-9_-]{1,64}/)?web/(?:[A-Za-z0-9_~.-]+/)*[A-Za-z0-9_~.-]*)$"
        )).unwrap()
    });
    let reject = || LocalError::new("NOT_FOUND");
    let captures = VIEWER.captures(suffix).ok_or_else(reject)?;
    let query = req.uri().query().unwrap_or_default();
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        || req.headers().contains_key(looklook_protocol::DEVICE_HEADER)
        || req.headers().contains_key(crate::shared_pcs::SHARED_HEADER)
        || query.split('&').any(|kv| {
            let key = kv.split('=').next().unwrap_or_default();
            matches!(key, "__lldev" | "__llshared") || key.contains('%')
        })
        || &captures[1] == "self"
        || captures[2].split('/').any(|p| matches!(p, "." | ".."))
    {
        return Err(reject());
    }
    let mut path = format!("/api/browser/{}", &captures[2]);
    if !query.is_empty() {
        path.push('?');
        path.push_str(query);
    }
    Ok(Some((path, captures[1].to_owned())))
}

/// 本机管理台发给另一台电脑的请求（服务端 docs/06 §14）：带 `X-LL-Device`（不是本机），或者是那台电脑上的终端
/// （`/i/{id}…`、`/api/instances/{id}…`，按终端路由表与地址上的 `__lldev`），经 WebRTC 转给它（`rtc::outbound`）。
/// 只转发这台电脑自己（`Peer::Local`）打开的管理台的请求；写请求与 WebSocket 先在这里做和本机接口一样的来源检查，
/// 那台电脑那边不再看来源。
async fn to_peer(State(app): State<App>, req: Request, next: Next) -> Response {
    use crate::rtc::outbound;
    if req.extensions().get::<access::Peer>() != Some(&access::Peer::Local) {
        return next.run(req).await;
    }
    // 本机桌面窗口/RTC 接口、给插件的宿主接口只在本机处理，绝不转发到其他电脑
    let uri_path = req.uri().path();
    if uri_path.starts_with("/api/desktop/") || uri_path.starts_with("/api/rtc/") || uri_path.starts_with(looklook_protocol::plugin::HOST_PREFIX) {
        return next.run(req).await;
    }
    // A queued transfer, retry, or an older window can still target another
    // computer after sign-out or entering local-only mode. Never apply such
    // a request to a similarly named file or session on this machine.
    let session = app.account.session();
    let own = session.as_ref().map(|s| s.device_id.clone()).unwrap_or_else(|| "self".into());
    let pq = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let (path, hint) = match viewer_destination(&req) {
        Ok(Some((path, dev))) if dev != own => (path, Some(dev)),
        Ok(Some(_)) => return LocalError::not_found().into_response(),
        Ok(None) => outbound::take_device_hint(pq),
        Err(e) => return e.into_response(),
    };
    let header_dev = req.headers().get(looklook_protocol::DEVICE_HEADER).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let remote = header_dev.as_ref().or(hint.as_ref()).is_some_and(|d| d != &own && d != "self");
    let unavailable = || LocalError { status: StatusCode::CONFLICT, ..LocalError::new("DEVICE_OFFLINE") }.into_response();
    if header_dev.is_some() && hint.is_some() && header_dev != hint {
        return unavailable();
    }
    // 没登录也能用本机已配置的共享电脑（crate::shared_pcs）。
    if api::local_only(&app) || (session.is_none() && !app.shared.any()) {
        return if remote { unavailable() } else { next.run(req).await };
    }
    let terminal = outbound::terminal_of(req.uri().path()).map(str::to_owned);
    // 本机已有的会话一律走 127.0.0.1 本机直连，不记成别的电脑、也不经 WebRTC 转发
    if let Some(id) = terminal.as_deref() {
        if app.instances.exists(id) {
            if remote {
                return unavailable();
            }
            app.outbound.remember(id, &own);
            return next.run(req).await;
        }
    }
    // 插件（`/p/<名>/…`、`/api/plugins/<名>/…`）：插件页面在 iframe 里，第一次打开的地址带 `__lldev`，
    // 之后页面自己的请求（静态文件、接口、画面）不带，按记下的那台电脑转
    let route_key = terminal.clone().or_else(|| looklook_protocol::plugin::plugin_of_path(req.uri().path()).map(|n| format!("p:{n}")));
    if let (Some(k), Some(d)) = (&route_key, hint.as_ref().or(header_dev.as_ref())) {
        app.outbound.remember(k, d);
    }
    let target = header_dev.or(hint).or_else(|| route_key.as_deref().and_then(|k| app.outbound.owner(k)));
    let Some(dev) = target.filter(|d| *d != own && d != "self") else { return next.run(req).await };
    let ws = req.headers().get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    if ws || !matches!(*req.method(), Method::GET | Method::HEAD) {
        let marked = ws || req.headers().get(CLIENT_HEADER).and_then(|v| v.to_str().ok()) == Some("1");
        if !marked || !origin_matches(req.headers(), &Access::Local) {
            return LocalError::new("CSRF_FAILED").into_response();
        }
    }
    if crate::shared_pcs::is_shared(&dev) {
        if uri_path == "/api/cloud" || uri_path.starts_with("/api/cloud/") || uri_path == "/api/platform" || uri_path.starts_with("/api/platform/") {
            let mut e = LocalError::new("SHARED_PC_DENIED");
            e.status = StatusCode::FORBIDDEN;
            return e.into_response();
        }
        return app.shared.proxy(&dev, req, path).await;
    }
    if session.is_none() {
        return if remote { unavailable() } else { next.run(req).await };
    }
    // 后台请求不等建连（立即 503），用户操作与页面数据按请求给的期限等（docs/TRANSPORT_DESIGN_2026-12-09.md §4.2）
    let (prio, deadline) = outbound::request_class(req.headers());
    let t0 = std::time::Instant::now();
    let link = match app.outbound.link_with(&app.account, &dev, prio, deadline.unwrap_or(outbound::CONNECT_LIMIT)).await {
        Ok(l) => l,
        Err(e) => return with_timing(e.response(), t0.elapsed(), None),
    };
    if ws {
        outbound::websocket(link, req, path).await
    } else {
        let t1 = std::time::Instant::now();
        let r = outbound::http(link, req, path).await;
        with_timing(r, t1 - t0, Some(t1.elapsed()))
    }
}

/// `Server-Timing`（§11）：`c` 等连接（复用时约 0），`r` 对端出应答头。对端自己带的项接在后面（远程那台再往下转时也看得到）。
fn with_timing(mut r: Response, connect: std::time::Duration, remote: Option<std::time::Duration>) -> Response {
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
    let mut v = format!("c;dur={:.1}", ms(connect));
    if let Some(d) = remote {
        v.push_str(&format!(", r;dur={:.1}", ms(d)));
    }
    if let Some(old) = r.headers().get("server-timing").and_then(|h| h.to_str().ok()) {
        v = format!("{v}, {old}");
    }
    if let Ok(h) = HeaderValue::from_str(&v) {
        r.headers_mut().insert("server-timing", h);
    }
    r
}

/// 兜底计算请求的 `visitor_key`（未经过 `local_guard` 时，例如经平台中转或直接测试 `router`）。
fn resolve_visitor_key(app: &App, req: &Request) -> String {
    let cfg = app.access();
    let peer = req.extensions().get::<access::Peer>().copied().unwrap_or(access::Peer::Public);
    let peer_ip = req.extensions().get::<ConnectInfo<Conn>>().map(|c| c.0.remote.ip()).unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let direct_cookie = own_cookies(req.headers(), crate::direct_tls::COOKIE)
        .find(|v| app.direct.cookie_ok(Some(v), &cfg, &app.account))
        .map(str::to_owned);
    let access_cookie = own_cookies(req.headers(), access::COOKIE)
        .find(|v| ct_eq(v, &cfg.cookie_value()))
        .map(str::to_owned);
    let valid_cookie = direct_cookie.as_deref().or(access_cookie.as_deref());
    let custom_match = host_name(req.headers()).and_then(|h| app.direct.match_custom_host(h));
    let tunnel = custom_match.as_ref().map(|m| access::TunnelHost { host: &m.host, trust_forwarded: m.trust_forwarded });
    access::visitor_key(peer, peer_ip, req.headers(), valid_cookie, tunnel)
}

/// 局域网/公网直连或经手机/远程 WebRTC 连到这台电脑时，转发到它名下保存的共享电脑：
/// - 远程网页经宿主中转时，凭请求头 `X-Looklook-Shared` 或地址参数 `__llshared` 指定目标共享电脑；
/// - 局域网/公网浏览器直连到这台电脑时（`to_peer` 只服务 `Peer::Local`），`X-LL-Device` / `__lldev` 为 `x-...` 也由这里转；
/// - 终端/插件子请求不带提示头/参数时，按这位访问者记下的路由（`app.shared.route_owner`）转过去；
///   路由按访问者分开记（WebRTC 按入口源 `rtc:{origin}`，其余按 `visitor_key`），穿透/同 NAT 下也不会互相串路由；
///   插件入口页（`/p/<名>/`）不带提示时就是“这台电脑自己的插件”，清掉这位访问者对它的记忆；
/// - 本机打开的管理台由 `to_peer` 处理，这里不管；未显式指定共享电脑且本机已有该终端 ID 时在本机处理；
///   显式指定了共享电脑（`x-...`）但无权或不存在时直接报错，绝不回落到本机把宿主自己的实例列表当成共享电脑返回。
async fn to_shared(State(app): State<App>, req: Request, next: Next) -> Response {
    use crate::rtc::outbound;
    if req.extensions().get::<access::Peer>() == Some(&access::Peer::Local) {
        return next.run(req).await;
    }
    let uri_path = req.uri().path();
    if uri_path.starts_with("/api/desktop/")
        || uri_path.starts_with("/api/rtc/")
        || uri_path.starts_with(looklook_protocol::plugin::HOST_PREFIX)
    {
        return next.run(req).await;
    }
    let pq = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/").to_string();
    let (path1, shared_hint) = match viewer_destination(&req) {
        Ok(Some((path, dev))) if crate::shared_pcs::is_shared(&dev) => (path, Some(dev)),
        Ok(Some(_)) => return LocalError::not_found().into_response(),
        Ok(None) => crate::shared_pcs::take_shared_hint(&pq),
        Err(e) => return e.into_response(),
    };
    let (path2, dev_hint) = outbound::take_device_hint(&path1);
    let is_shared = |s: &&str| crate::shared_pcs::is_shared(s);
    let header_shared = req.headers().get(crate::shared_pcs::SHARED_HEADER).and_then(|v| v.to_str().ok()).filter(is_shared).map(str::to_owned);
    let header_dev = req.headers().get(looklook_protocol::DEVICE_HEADER).and_then(|v| v.to_str().ok()).filter(is_shared).map(str::to_owned);
    let shared_query = shared_hint.filter(|s| crate::shared_pcs::is_shared(s));
    let dev_shared_query = dev_hint.filter(|s| crate::shared_pcs::is_shared(s));
    let explicit = header_shared.or(shared_query).or(header_dev).or(dev_shared_query.clone());
    if explicit.is_none() && !app.shared.any() {
        return next.run(req).await;
    }
    // 共享电脑是主人的：只放行本机或本人远程（Actor::Owner），共享云机成员不得通过宿主跳板访问共享电脑；
    // 另外 `/api/cloud/*` 与 `/api/platform/*` 严禁经 `shared_pcs` 转发或访问。
    if explicit.is_some()
        && (uri_path == "/api/cloud" || uri_path.starts_with("/api/cloud/") || uri_path == "/api/platform" || uri_path.starts_with("/api/platform/"))
    {
        let mut e = LocalError::new("SHARED_PC_DENIED");
        e.status = StatusCode::FORBIDDEN;
        return e.into_response();
    }
    {
        let access = req.extensions().get::<Access>().cloned().unwrap_or(Access::Local);
        if !crate::actor::resolve(&app, req.headers(), &access).is_ok_and(|a| a.is_owner()) {
            if explicit.is_some() {
                let mut e = LocalError::new("SHARED_PC_DENIED");
                e.status = StatusCode::FORBIDDEN;
                return e.into_response();
            }
            return next.run(req).await;
        }
    }
    let terminal = outbound::terminal_of(uri_path).map(str::to_owned);
    if explicit.is_none() && terminal.as_deref().is_some_and(|id| app.instances.exists(id)) {
        return next.run(req).await;
    }
    let plugin = looklook_protocol::plugin::plugin_of_path(uri_path).map(str::to_owned);
    let plugin_entry = plugin.as_deref().is_some_and(|n| uri_path == format!("{}{n}/", looklook_protocol::plugin::PAGE_PREFIX));
    let viewer = match req.extensions().get::<Access>() {
        Some(Access::Rtc { origin, .. }) => format!("rtc:{origin}"),
        _ => req.extensions().get::<access::VisitorKey>().map(|v| v.0.clone()).unwrap_or_else(|| resolve_visitor_key(&app, &req)),
    };
    let route_key = terminal.or_else(|| plugin.as_deref().map(|n| format!("p:{n}"))).map(|k| format!("{viewer}|{k}"));
    if let Some(target) = &explicit {
        if !app.shared.has(target) {
            let mut e = LocalError::new("SHARED_PC_NOT_FOUND");
            e.status = StatusCode::NOT_FOUND;
            return e.into_response();
        }
    }
    match (&route_key, &explicit) {
        (Some(k), Some(d)) => app.shared.remember_route(k, d),
        (Some(k), None) if plugin_entry => app.shared.forget_route(k),
        _ => {}
    }
    let Some(target) = explicit.or_else(|| route_key.as_deref().and_then(|k| app.shared.route_owner(k))) else {
        return next.run(req).await;
    };
    let path = if dev_shared_query.is_some() { path2 } else { path1 };
    let access = req.extensions().get::<Access>().cloned().unwrap_or(Access::Local);
    let ws = req.headers().get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    if ws || !matches!(*req.method(), Method::GET | Method::HEAD) {
        let marked = ws || req.headers().get(CLIENT_HEADER).and_then(|v| v.to_str().ok()) == Some("1");
        if !marked || !origin_matches(req.headers(), &access) {
            return LocalError::new("CSRF_FAILED").into_response();
        }
    }
    app.shared.proxy(&target, req, path).await
}

pub fn relay_app(app: App) -> Router {
    let inner = router(app.clone());
    let revoke = {
        let app = app.clone();
        move |headers: HeaderMap, body: axum::body::Bytes| crate::rtc::revoke(State(app), headers, body)
    };
    Router::new()
        .route(looklook_protocol::PRESENCE_PATH, get(presence))
        .route(looklook_protocol::rtc::REVOKE_PATH, axum::routing::post(revoke))
        .fallback(move |req: Request| {
            let (app, inner) = (app.clone(), inner.clone());
            async move { relay_entry(app, inner, req).await }
        })
}

/// 设备在线（中转经通道请求，见 `looklook_protocol::PRESENCE_PATH`）：连上就立即回一个心跳，之后定时回，
/// 中转收到第一个心跳就把这台电脑标为在线，连接断了、心跳停了就马上标为离线。
/// 只有中转本机能连到这个端口，内容也只是心跳，不需要令牌。
/// 新中转会定期重新请求，并在请求头里说明周期：记下来给通道看门狗（`relay::presence_seen`）。
async fn presence(headers: HeaderMap) -> Response {
    use futures_util::StreamExt;
    let cycle = headers.get(looklook_protocol::PRESENCE_CYCLE_HEADER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
    crate::relay::presence_seen(cycle);
    let beats = futures_util::stream::unfold(true, |first| async move {
        if !first {
            tokio::time::sleep(std::time::Duration::from_secs(looklook_protocol::PRESENCE_BEAT_SECS)).await;
        }
        Some((Ok::<_, std::convert::Infallible>(axum::body::Bytes::from_static(b"1\n")), false))
    })
    .boxed();
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/plain"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (axum::http::HeaderName::from_static(looklook_protocol::PRESENCE_HEADER), "1"),
        ],
        axum::body::Body::from_stream(beats),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_device_paths_are_specific_to_one_device_and_a_readonly_endpoint() {
        let get = |s: &str| Request::builder().uri(s).body(axum::body::Body::empty()).unwrap();
        let route = |s: &str| viewer_destination(&get(s));
        assert_eq!(route("/api/browser/profiles/a/web/").unwrap(), None);
        for suffix in [
            "profiles/demo/web/",
            "profiles/demo/web/assets/main-v2.js?size=3",
            "profiles/%40srv/workspace-view/v_2/web/api/websockets",
        ] {
            assert_eq!(route(&format!("/api/browser/peer/x-test/{suffix}")).unwrap(),
                Some((format!("/api/browser/{suffix}"), "x-test".into())));
        }
        for suffix in [
            "self/profiles/a/web/", "b/profiles/a/start", "b/../status", "b/profiles/a/web/../start",
            "b/profiles/a/web/%252e%252e/start", "b/profiles/a/web/?__lldev=other",
            "b/profiles/a/web/?%5F%5Fllshared=x-other", "b/profiles/a/web/?__llshared=x-other",
        ] {
            assert!(route(&format!("/api/browser/peer/{suffix}")).is_err(), "{suffix}");
        }
        let mut req = get("/api/browser/peer/b/profiles/demo/web/");
        *req.method_mut() = Method::POST;
        assert!(viewer_destination(&req).is_err());
        *req.method_mut() = Method::GET;
        req.headers_mut().insert(looklook_protocol::DEVICE_HEADER, "other".parse().unwrap());
        assert!(viewer_destination(&req).is_err());
    }

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
        }
        m
    }

    /// 切到只看本机或退出登录后，排队的远程文件请求不能访问本机同名文件。
    #[tokio::test]
    async fn explicit_device_is_not_replaced_by_local_after_a_switch() {
        use tower::ServiceExt;

        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[19u8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        let call = |path: &str, target: Option<&str>| {
            let router = local_app(app.clone());
            let mut builder = Request::builder().uri(path).header(header::HOST, "127.0.0.1:1234");
            if let Some(d) = target {
                builder = builder.header(looklook_protocol::DEVICE_HEADER, d);
            }
            let mut req = builder.body(axum::body::Body::empty()).unwrap();
            req.extensions_mut().insert(ConnectInfo(Conn { remote: "127.0.0.1:53001".parse().unwrap(), local: None, tls: false }));
            async move {
                let res = router.oneshot(req).await.unwrap();
                let status = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default())
            }
        };
        app.store.set("local_only", &true).unwrap();
        let (status, result) = call("/api/desktop/downloads", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["pinned_device_downloads"], true);
        assert_eq!(call("/api/settings", Some("deva")).await.0, StatusCode::OK);
        for local_only in [true, false] {
            if !local_only {
                app.account.clear_for_test();
                app.store.set("local_only", &false).unwrap();
            }
            for (path, target) in [
                ("/api/fs/download?path=example.txt", Some("devb")),
                ("/api/fs/zip?p=%5B%5D&__lldev=devb", None),
                ("/api/instances/testdemo/download?path=a.txt", Some("x-disconnected")),
                ("/api/settings?__lldev=devb", Some("self")),
                ("/api/browser/peer/devb/profiles/notes/web/assets/main.js", None),
                ("/api/browser/peer/devb/profiles/notes/web/api/websockets", None),
            ] {
                let (status, body) = call(path, target).await;
                assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("DEVICE_OFFLINE")), "{path}");
            }
            assert_eq!(call("/api/settings", Some("self")).await.0, StatusCode::OK);
            assert_eq!(call("/api/settings", None).await.0, StatusCode::OK);
        }
    }

    /// 本机、局域网不看账户；远程打开要登录且会员有效，不能用时只留状态接口。
    #[tokio::test]
    async fn remote_needs_account_local_does_not() {
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        let call = |access: Access, path: &str| {
            let mut req = Request::builder().uri(path).body(axum::body::Body::empty()).unwrap();
            req.extensions_mut().insert(access);
            let r = router(a.clone());
            async move {
                let r = r.oneshot(req).await.unwrap();
                let status = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default(), String::from_utf8_lossy(&body).into_owned())
            }
        };
        let remote = || Access::Remote { host: "alice.looklook.test".into(), proto: "https".into(), org_ctx: None };
        let rtc = || Access::Rtc { origin: "https://alice.looklook.test".into(), org_ctx: None };

        let (st, _, _) = call(remote(), "/api/settings").await;
        assert_eq!(st, StatusCode::OK, "会员有效时远程照常");

        let mut s = a.account.session().unwrap();
        s.expires_ms = 1;
        a.account.set_for_test(s, &[]);
        let (_, v, _) = call(Access::Local, "/api/status").await;
        assert_eq!((v["account"]["allowed"].as_bool(), v["account"]["remote_allowed"].as_bool()), (Some(true), Some(false)));
        let (st, _, _) = call(Access::Local, "/api/settings").await;
        assert_eq!(st, StatusCode::OK, "会员到期不影响本机");
        let (st, v, _) = call(remote(), "/api/status").await;
        assert_eq!((st, v["account"]["allowed"].as_bool(), v["account"]["reason"].as_str()), (StatusCode::OK, Some(false), Some("MEMBERSHIP_EXPIRED")));
        for access in [remote(), rtc()] {
            let (st, v, _) = call(access, "/api/settings").await;
            assert_eq!((st, v["error"]["code"].as_str(), v["error"]["params"]["reason"].as_str()), (StatusCode::FORBIDDEN, Some("LOCKED"), Some("MEMBERSHIP_EXPIRED")));
        }
        let (st, _, html) = call(remote(), "/i/abcdefgh/").await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert!(html.contains("会员已到期"), "{html}");

        a.account.clear_for_test();
        let (_, v, _) = call(Access::Local, "/api/status").await;
        assert_eq!((v["account"]["logged_in"].as_bool(), v["account"]["allowed"].as_bool()), (Some(false), Some(true)));
        for path in ["/api/settings", "/api/instances", "/api/notify"] {
            let (st, v, _) = call(Access::Local, path).await;
            assert_eq!(st, StatusCode::OK, "没登录也能在本机用：{path} {v}");
        }
        let (st, v, _) = call(remote(), "/api/instances").await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("NOT_LOGGED_IN")));
    }

    /// 推送（设计稿 §6）：订阅先给一份和轮询接口一样的快照，变了才再推；`since` 一样时不重发；远程没登录照样拦。
    #[tokio::test]
    async fn push_events_snapshot_then_changes() {
        use http_body_util::BodyExt;
        use std::time::Duration;
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        let open = |access: Access, path: &str| {
            let mut req = Request::builder().uri(path).body(axum::body::Body::empty()).unwrap();
            req.extensions_mut().insert(access);
            router(a.clone()).oneshot(req)
        };
        // 读下一条 SSE 事件的 data（跳过保活注释）
        async fn next_data(body: &mut axum::body::Body, buf: &mut String) -> serde_json::Value {
            loop {
                if let Some(end) = buf.find("\n\n") {
                    let ev: String = buf.drain(..end + 2).collect();
                    if let Some(d) = ev.lines().find_map(|l| l.strip_prefix("data:")) {
                        return serde_json::from_str(d.trim()).unwrap();
                    }
                    continue;
                }
                let f = tokio::time::timeout(Duration::from_secs(10), body.frame()).await.expect("等推送超时").unwrap().unwrap();
                buf.push_str(&String::from_utf8_lossy(f.data_ref().unwrap()));
            }
        }

        for path in ["/api/instances/events", "/api/history/folders/events?scope=projects&per=3", "/api/assistant/summary/events"] {
            let r = open(Access::Local, path).await.unwrap();
            assert_eq!(r.headers()["content-type"], "text/event-stream", "{path}");
            let mut body = r.into_body();
            let v = next_data(&mut body, &mut String::new()).await;
            assert!(v["ver"].as_str().is_some_and(|s| s.len() == 16) && v["data"].is_object(), "{path} {v}");
        }

        let r = open(Access::Local, "/api/status/events").await.unwrap();
        let mut body = r.into_body();
        let mut buf = String::new();
        let first = next_data(&mut body, &mut buf).await;
        assert_eq!(first["data"]["account"]["logged_in"], true);
        // 账户状态变了：马上推一份新的
        a.account.clear_for_test();
        let second = next_data(&mut body, &mut buf).await;
        assert_eq!(second["data"]["account"]["logged_in"], false);
        assert_ne!(first["ver"], second["ver"]);

        // 页面已有这一版：不重发
        let ver = second["ver"].as_str().unwrap().to_string();
        let r = open(Access::Local, &format!("/api/status/events?since={ver}")).await.unwrap();
        let mut body = r.into_body();
        assert!(tokio::time::timeout(Duration::from_millis(500), body.frame()).await.is_err(), "同版本不发");

        let remote = Access::Remote { host: "alice.looklook.test".into(), proto: "https".into(), org_ctx: None };
        let r = open(remote, "/api/instances/events").await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "和 /api/instances 一样要登录");
    }

    #[test]
    fn server_timing_chains_peer_entries() {
        use std::time::Duration;
        let mut r = StatusCode::OK.into_response();
        r.headers_mut().insert("server-timing", HeaderValue::from_static("c;dur=0.5"));
        let r = with_timing(r, Duration::from_millis(12), Some(Duration::from_micros(3400)));
        assert_eq!(r.headers()["server-timing"], "c;dur=12.0, r;dur=3.4, c;dur=0.5");
        let r = with_timing(StatusCode::SERVICE_UNAVAILABLE.into_response(), Duration::ZERO, None);
        assert_eq!(r.headers()["server-timing"], "c;dur=0.0");
    }

    #[test]
    fn host_names() {
        assert_eq!(host_name(&h(&[("host", "127.0.0.1:1234")])), Some("127.0.0.1"));
        assert_eq!(host_name(&h(&[("host", "[::1]:1234")])), Some("::1"));
        assert_eq!(host_name(&h(&[("host", "nas.local")])), Some("nas.local"));
        assert_eq!(host_name(&h(&[])), None);
    }

    #[test]
    fn origins() {
        let local = Access::Local;
        assert!(origin_matches(&h(&[("host", "127.0.0.1:1234"), ("origin", "http://127.0.0.1:1234")]), &local));
        assert!(!origin_matches(&h(&[("host", "127.0.0.1:1234"), ("origin", "https://evil.example")]), &local));
        assert!(origin_matches(&h(&[("host", "127.0.0.1:1234")]), &local));
        let remote = Access::Remote { host: "alice.looklook.example".into(), proto: "https".into(), org_ctx: None };
        assert!(origin_matches(&h(&[("origin", "https://alice.looklook.example")]), &remote));
        assert!(!origin_matches(&h(&[("origin", "https://alice--k7m2q9xa.looklook.example")]), &remote));
        assert!(!origin_matches(&h(&[("origin", "http://alice.looklook.example")]), &remote));
        assert!(!origin_matches(&h(&[("origin", "https://alice.looklook.example.evil.example")]), &remote));
        let dev = Access::Remote { host: "carol.4.looklook.example".into(), proto: "http".into(), org_ctx: None };
        assert!(origin_matches(&h(&[("origin", "http://carol.4.looklook.example:31235")]), &dev));
    }

    #[test]
    fn cookies() {
        let m = h(&[("cookie", "a=1; ll_local=xyz; b=2")]);
        assert_eq!(cookie(&m, "ll_local"), Some("xyz"));
        assert_eq!(cookie(&m, "ll_loc"), None);
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
    }

    /// 同一主机不同端口的几个看看：Cookie 名按端口分开，互不覆盖；没端口用老名字，老名字也照样能读
    #[test]
    fn cookie_names_per_port() {
        assert_eq!(cookie_name(&h(&[("host", "192.168.1.5:1234")]), "ll_access"), "ll_access_1234");
        assert_eq!(cookie_name(&h(&[("host", "[fe80::1]:8443")]), "ll_access"), "ll_access_8443");
        assert_eq!(cookie_name(&h(&[("host", "home.example.com")]), "ll_access"), "ll_access");
        assert_eq!(cookie_name(&h(&[("host", "[::1]")]), "ll_access"), "ll_access");
        let m = h(&[("host", "192.168.1.5:1235"), ("cookie", "ll_access_1234=a; ll_access=old; ll_access_1235=b")]);
        assert_eq!(own_cookies(&m, "ll_access").collect::<Vec<_>>(), ["b", "old"]);
        let m = h(&[("host", "192.168.1.5:1236"), ("cookie", "ll_access_1234=a")]);
        assert_eq!(own_cookies(&m, "ll_access").count(), 0, "别的端口的 Cookie 不读");
        assert!(is_own_cookie("ll_access", "ll_access") && is_own_cookie("ll_access_1", "ll_access"));
        assert!(!is_own_cookie("ll_access_", "ll_access") && !is_own_cookie("ll_access_x", "ll_access") && !is_own_cookie("ll_accessx", "ll_access"));
    }

    /// 验证统一入口边界：
    /// 1. 本机真实回环免密；
    /// 2. 穿透/反代从 127.0.0.1 转发（带外部 Host 或 X-Forwarded-For）绝不免密，强制要求公网认证；
    /// 3. 局域网在 `allow_lan=true, code_enabled=false` 时免密不误锁；
    /// 4. 公网即使在 `code_enabled=false` 时也始终强制要求 ≥12 位访问码或平台票据。
    #[tokio::test]
    async fn local_guard_enforces_tunnel_and_public_auth_without_locking_lan() {
        use std::net::SocketAddr;
        use tower::ServiceExt;

        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);

        // 开启局域网直连（code_enabled 保持默认 false），开启公网直连，添加一条穿透地址
        {
            let mut c = a.access();
            c.allow_lan = true;
            c.code_enabled = false;
            c.save(&a.store).unwrap();
            *a.access.write().unwrap() = c;
        }
        a.direct.set_enabled(true).unwrap();
        a.direct.set_custom_urls(&["https://code.example.com".into()]).unwrap();

        let send = |remote: &str, tls: bool, headers: &[(&str, &str)], path: &str| {
            let app = local_app(a.clone());
            let remote_addr: SocketAddr = remote.parse().unwrap();
            let mut b = Request::builder().uri(path);
            for (k, v) in headers {
                b = b.header(*k, *v);
            }
            let mut req = b.body(axum::body::Body::empty()).unwrap();
            req.extensions_mut().insert(ConnectInfo(Conn { remote: remote_addr, local: None, tls }));
            async move {
                let res = app.oneshot(req).await.unwrap();
                let st = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
                (st, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default())
            }
        };

        // 1) 真实本机回环免密通过
        let (st, _) = send("127.0.0.1:54321", false, &[("host", "127.0.0.1:1234")], "/api/settings").await;
        assert_eq!(st, StatusCode::OK, "本机回环应免密放行");

        // 2) cloudflared / Caddy 转到 127.0.0.1（Host 是穿透域名）必须拦截要访问码
        let (st, v) = send(
            "127.0.0.1:54322",
            false,
            &[("host", "code.example.com"), ("x-forwarded-for", "198.51.100.8"), ("x-forwarded-proto", "https")],
            "/api/settings",
        )
        .await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("ACCESS_CODE_REQUIRED")), "穿透域名经回环转发绝不能免密");

        // 3) frpc TCP 隧道不改 Host 但也不带反代头？若带外部 Host（如 home.example.com）且未配白名单则拒绝；配进 custom_urls 则走 Public 认证
        let (st, _) = send("127.0.0.1:54323", false, &[("host", "code.example.com")], "/api/settings").await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "就算反代没加 X-Forwarded-For，只要是穿透域名也必须要求认证");

        // 4) 反代把 Host 改写成 127.0.0.1 但带了 X-Forwarded-For：拒绝免密
        let (st, _) = send(
            "127.0.0.1:54324",
            false,
            &[("host", "127.0.0.1:1234"), ("x-forwarded-for", "198.51.100.8")],
            "/api/settings",
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "带反代转发头伪装 127.0.0.1 必须拒绝");

        // 5) 局域网设备（含 Tailscale 100.64/10）在 code_enabled=false 时免密放行
        let (st, _) = send("192.168.1.50:54325", false, &[("host", "192.168.1.2:1234")], "/api/settings").await;
        assert_eq!(st, StatusCode::OK, "局域网直连默认免密，避免误锁");
        let (st, _) = send("100.88.1.9:54326", false, &[("host", "100.88.1.2:1234")], "/api/settings").await;
        assert_eq!(st, StatusCode::OK, "Tailscale CGNAT 网段按虚拟局域网直连处理");

        // 6) 公网 IP 经 TLS 连入：即使 code_enabled=false 也强制要求访问码
        let (st, v) = send("203.0.113.9:54327", true, &[("host", "203.0.113.1:1234")], "/api/settings").await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("ACCESS_CODE_REQUIRED")));
    }

    #[tokio::test]
    async fn to_shared_works_over_rtc_and_lan() {
        use tower::ServiceExt;

        let shared_mock = Router::new()
            .route("/api/ping", get(|| async { StatusCode::NO_CONTENT }))
            .route("/api/status", get(|| async { axum::Json(serde_json::json!({ "target": "linux-x86_64", "settings": { "device_name": "SharedBox" } })) }))
            .route("/api/instances", get(|| async { axum::Json(serde_json::json!({ "ok": "shared" })) }).post(|| async { axum::Json(serde_json::json!({ "created": true })) }))
            .route("/i/{id}/", get(|| async { "shared-term" }))
            .route("/p/plug/", get(|| async { "shared-plugin" }))
            .route("/p/plug/app.js", get(|| async { "shared-plugin-js" }))
            .route("/api/instances/{id}/term", get(|axum::extract::Path(id): axum::extract::Path<String>| async move { axum::Json(serde_json::json!({ "term": id })) }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shared_addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, shared_mock).await.unwrap() });

        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[10u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        {
            let mut c = a.access();
            c.allow_lan = true;
            c.code_enabled = false;
            c.save(&a.store).unwrap();
            *a.access.write().unwrap() = c;
        }
        let added = a.shared.add(&shared_addr.to_string(), "", "Lab", 1, true).await.unwrap();
        let sid = added["id"].as_str().unwrap().to_string();

        let call_rtc = |method: Method, path: &str, headers: &[(&str, &str)]| {
            let app = router(a.clone());
            let mut b = Request::builder().method(method).uri(path);
            for (k, v) in headers {
                b = b.header(*k, *v);
            }
            let mut req = b.body(axum::body::Body::empty()).unwrap();
            req.extensions_mut().insert(Access::Rtc { origin: "https://u.looklook.test".into(), org_ctx: None });
            async move {
                let r = app.oneshot(req).await.unwrap();
                let st = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (st, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default(), String::from_utf8_lossy(&body).into_owned())
            }
        };

        // 1) WebRTC 入口：带 X-Looklook-Shared 转给共享电脑；/api/rtc/shared 不递归转发
        let (st, v, _) = call_rtc(Method::GET, "/api/instances", &[(crate::shared_pcs::SHARED_HEADER, &sid)]).await;
        assert_eq!((st, v["ok"].as_str()), (StatusCode::OK, Some("shared")));

        let (st, v, _) = call_rtc(Method::GET, "/api/rtc/shared", &[(crate::shared_pcs::SHARED_HEADER, &sid)]).await;
        assert_eq!((st, v["items"][0]["id"].as_str()), (StatusCode::OK, Some(sid.as_str())));

        // 写请求校验 X-Looklook-Client 和 Origin
        let (st, v, _) = call_rtc(Method::POST, "/api/instances", &[(crate::shared_pcs::SHARED_HEADER, &sid)]).await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("CSRF_FAILED")));
        let (st, v, _) = call_rtc(
            Method::POST,
            "/api/instances",
            &[(crate::shared_pcs::SHARED_HEADER, &sid), (CLIENT_HEADER, "1"), ("origin", "https://evil.test")],
        )
        .await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("CSRF_FAILED")));
        let (st, v, _) = call_rtc(
            Method::POST,
            "/api/instances",
            &[(crate::shared_pcs::SHARED_HEADER, &sid), (CLIENT_HEADER, "1"), ("origin", "https://u.looklook.test")],
        )
        .await;
        assert_eq!((st, v["created"].as_bool()), (StatusCode::OK, Some(true)));

        // __llshared 记住终端口味，后续无提示子请求照常转发
        let (st, _, raw) = call_rtc(Method::GET, &format!("/i/rt1/?__llshared={sid}"), &[]).await;
        assert_eq!((st, raw.as_str()), (StatusCode::OK, "shared-term"));
        let (st, v, _) = call_rtc(Method::GET, "/api/instances/rt1/term", &[]).await;
        assert_eq!((st, v["term"].as_str()), (StatusCode::OK, Some("rt1")));

        // 2) 局域网直连（Peer::Lan）也能看到、管理与使用共享电脑
        let call_lan = |path: &str, headers: &[(&str, &str)]| {
            let app = local_app(a.clone());
            let mut b = Request::builder().uri(path).header("host", "192.168.1.2:1234");
            for (k, v) in headers {
                b = b.header(*k, *v);
            }
            let mut req = b.body(axum::body::Body::empty()).unwrap();
            req.extensions_mut().insert(ConnectInfo(Conn { remote: "192.168.1.50:54321".parse().unwrap(), local: None, tls: false }));
            async move {
                let r = app.oneshot(req).await.unwrap();
                let st = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (st, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default(), String::from_utf8_lossy(&body).into_owned())
            }
        };
        let (st, v, _) = call_lan("/api/rtc/devices", &[]).await;
        assert_eq!((st, v["items"].as_array().map(|arr| arr.len()), v["items"][1]["id"].as_str()), (StatusCode::OK, Some(2), Some(sid.as_str())));
        let (st, v, _) = call_lan("/api/rtc/shared", &[]).await;
        assert_eq!((st, v["items"][0]["id"].as_str()), (StatusCode::OK, Some(sid.as_str())));
        let (st, v, _) = call_lan("/api/instances", &[(looklook_protocol::DEVICE_HEADER, &sid)]).await;
        assert_eq!((st, v["ok"].as_str()), (StatusCode::OK, Some("shared")));
        let (st, _, raw) = call_lan(&format!("/i/lt1/?__lldev={sid}"), &[]).await;
        assert_eq!((st, raw.as_str()), (StatusCode::OK, "shared-term"));
        let (st, v, _) = call_lan("/api/instances/lt1/term", &[]).await;
        assert_eq!((st, v["term"].as_str()), (StatusCode::OK, Some("lt1")));

        // 插件路由按访问者分开记：远程打开了共享电脑上的插件，局域网访问者的同名插件请求不跟着转
        let (_, _, raw) = call_rtc(Method::GET, &format!("/p/plug/?__llshared={sid}"), &[]).await;
        assert_eq!(raw, "shared-plugin");
        let (_, _, raw) = call_rtc(Method::GET, "/p/plug/app.js", &[]).await;
        assert_eq!(raw, "shared-plugin-js");
        let (_, _, raw) = call_lan("/p/plug/app.js", &[]).await;
        assert_ne!(raw, "shared-plugin-js");
        // 同一位访问者回到这台电脑自己的插件（入口页不带提示）：忘掉，后面的请求留在本机
        let (_, _, raw) = call_rtc(Method::GET, "/p/plug/", &[]).await;
        assert_ne!(raw, "shared-plugin");
        let (_, _, raw) = call_rtc(Method::GET, "/p/plug/app.js", &[]).await;
        assert_ne!(raw, "shared-plugin-js");

        // /api/rtc/* 始终在本机处理；其余接口显式指定不存在的共享电脑直接报 404 SHARED_PC_NOT_FOUND，
        // 避免回落到本机把宿主自己的实例列表当成共享电脑返回导致侧栏重复。
        let (st, v, _) = call_rtc(Method::GET, "/api/rtc/devices", &[(crate::shared_pcs::SHARED_HEADER, "x-notmine")]).await;
        assert_ne!(v["error"]["code"].as_str(), Some("SHARED_PC_NOT_FOUND"), "{st}");
        let (st, v, _) = call_rtc(Method::GET, "/api/instances", &[(crate::shared_pcs::SHARED_HEADER, "x-notmine")]).await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("SHARED_PC_NOT_FOUND")));
        let (st, v, _) = call_rtc(Method::GET, "/api/instances?__llshared=x-notmine", &[]).await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("SHARED_PC_NOT_FOUND")));

        // 3) 远程入口未授权/过期时由 remote_gate 拦在 to_shared 之前
        let mut s = a.account.session().unwrap();
        s.expires_ms = 1;
        a.account.set_for_test(s, &[]);
        let (st, v, _) = call_rtc(Method::GET, "/api/instances", &[(crate::shared_pcs::SHARED_HEADER, &sid)]).await;
        assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("LOCKED")));

        // 4) 远程锁定时 RTC/快道握手端点必须返回结构化 JSON 错误码（而非 HTML 提示页），避免服务端误判为 FORBIDDEN
        let (st, v, _) = call_rtc(Method::POST, looklook_protocol::rtc::OFFER_PATH, &[]).await;
        assert_eq!((st, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("MEMBERSHIP_EXPIRED")));
        let mut s = a.account.session().unwrap();
        s.expires_ms = i64::MAX / 2;
        s.last_ok_ms = 0;
        a.account.set_for_test(s, &[]);
        let (st, v, _) = call_rtc(Method::POST, looklook_protocol::rtc::OFFER_PATH, &[]).await;
        assert_eq!((st, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("OFFLINE_TOO_LONG")));
        let (st, v, _) = call_rtc(Method::GET, looklook_protocol::multipath::FAST_RELAY_PATH, &[]).await;
        assert_eq!((st, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("OFFLINE_TOO_LONG")));
    }

    /// 访问者身份与限流（TRANSPORT_DESIGN §8）：
    /// 1. 穿透下开 trust_forwarded：两个不同 CF-Connecting-IP 互不影响；
    /// 2. 穿透下关 trust_forwarded：落入同一 tunnel 桶，只做指数退避（提示“请 N 秒后再试”）而非 15 分钟锁死；
    /// 3. 全局失败 > 100 次：只降速不拒绝正确访问码，且通知主人（一小时最多一次）；
    /// 4. 本机（Peer::Local）永不受限流与全局降速影响；
    /// 5. 局域网访问码也按 visitor_key 指数退避，且成功清零；
    /// 6. `/api/connection` 读写 trust_forwarded 开关。
    #[tokio::test]
    async fn visitor_identity_backoff_and_global_slowdown() {
        use std::net::SocketAddr;
        use std::time::{Duration, Instant};
        use tower::ServiceExt;

        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[11u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        let good_code = "K7MQ-2XRA-9WTD";
        {
            let mut c = a.access();
            c.allow_lan = true;
            c.code_enabled = true;
            c.code = good_code.into();
            c.save(&a.store).unwrap();
            *a.access.write().unwrap() = c;
        }
        a.direct.set_custom_urls(&["https://tun.example.com".into()]).unwrap();
        a.limiter.set_slow_delay(Duration::from_millis(80));

        let submit = |remote: &str, headers: &[(&str, &str)], code: &str| {
            let app = local_app(a.clone());
            let remote_addr: SocketAddr = remote.parse().unwrap();
            let mut b = Request::builder()
                .method(Method::POST)
                .uri(access::FORM_PATH)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            for (k, v) in headers {
                b = b.header(*k, *v);
            }
            let body = format!("code={code}&next=%2F");
            let mut req = b.body(axum::body::Body::from(body)).unwrap();
            req.extensions_mut().insert(ConnectInfo(Conn { remote: remote_addr, local: None, tls: false }));
            async move {
                let res = app.oneshot(req).await.unwrap();
                let st = res.status();
                let retry_after = res.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()).map(str::to_owned);
                let set_cookie = res.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).map(str::to_owned);
                let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
                (st, retry_after, set_cookie, String::from_utf8_lossy(&bytes).into_owned())
            }
        };

        // 0) 通过 /api/connection 检查 trust_forwarded 默认关，然后通过 PUT 开启
        let call_api = |method: Method, uri: &str, body: Option<serde_json::Value>| {
            let app = local_app(a.clone());
            let mut b = Request::builder().method(method).uri(uri).header("host", "127.0.0.1:1234").header(CLIENT_HEADER, "1");
            let req_body = match body {
                Some(v) => {
                    b = b.header(header::CONTENT_TYPE, "application/json");
                    axum::body::Body::from(serde_json::to_vec(&v).unwrap())
                }
                None => axum::body::Body::empty(),
            };
            let mut req = b.body(req_body).unwrap();
            req.extensions_mut().insert(ConnectInfo(Conn { remote: "127.0.0.1:50000".parse().unwrap(), local: None, tls: false }));
            async move {
                let res = app.oneshot(req).await.unwrap();
                let st = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
                (st, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default())
            }
        };
        let (st, v) = call_api(Method::GET, "/api/connection", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["trust_forwarded"], serde_json::json!([]));
        let (st, v) = call_api(Method::PUT, "/api/connection", Some(serde_json::json!({ "trust_forwarded": ["https://tun.example.com"] }))).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["trust_forwarded"], serde_json::json!(["https://tun.example.com"]));

        // 1) trust_forwarded 开：穿透下两个不同 CF-Connecting-IP 访客互不影响
        let h_alice = [("host", "tun.example.com"), ("cf-connecting-ip", "198.51.100.10")];
        let h_bob = [("host", "tun.example.com"), ("cf-connecting-ip", "198.51.100.20")];
        for i in 1..=3 {
            let (st, ra, _, html) = submit("127.0.0.1:51001", &h_alice, "WRONG-CODE-0000").await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "第 {i} 次错应 401");
            assert!(ra.is_none(), "前 3 次不等");
            assert!(html.contains("访问码不对"));
        }
        // Alice 第 4 次错 → 触发 2 秒退避，页面显示“请 2 秒后再试”
        let (st, ra, _, html) = submit("127.0.0.1:51001", &h_alice, "WRONG-CODE-0000").await;
        assert_eq!((st, ra.as_deref()), (StatusCode::UNAUTHORIZED, Some("2")));
        assert!(html.contains("请 2 秒后再试"), "{html}");
        // Alice 冷却期内再试 → 429 并提示“请 N 秒后再试”
        let (st, ra, _, html) = submit("127.0.0.1:51001", &h_alice, good_code).await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
        assert!(ra.is_some());
        assert!(html.contains("秒后再试"), "{html}");
        // 与此同时 Bob（不同 CF-Connecting-IP）完全不受 Alice 影响，一次通过
        let (st, _, sc, _) = submit("127.0.0.1:51002", &h_bob, good_code).await;
        assert!(st.is_redirection(), "Bob 不应被 Alice 拖累: {st}");
        assert!(sc.as_deref().is_some_and(|c| c.starts_with("ll_direct=c.")));

        // 2) trust_forwarded 关：落入同一 tunnel:tun.example.com 桶，只是退避不是锁死
        let (st, v) = call_api(Method::PUT, "/api/connection", Some(serde_json::json!({ "trust_forwarded": [] }))).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["trust_forwarded"], serde_json::json!([]));
        for _ in 0..3 {
            let (st, ra, _, _) = submit("127.0.0.1:51003", &h_alice, "WRONG-CODE-0000").await;
            assert_eq!((st, ra), (StatusCode::UNAUTHORIZED, None));
        }
        // Bob 用不同 CF-Connecting-IP 提交第 4 次错：因 trust 关，落在同一 tunnel 桶触发 2s 退避
        let (st, ra, _, html) = submit("127.0.0.1:51004", &h_bob, "WRONG-CODE-0000").await;
        assert_eq!((st, ra.as_deref()), (StatusCode::UNAUTHORIZED, Some("2")));
        assert!(html.contains("请 2 秒后再试"), "{html}");
        // 立刻再试返回 429，等 2 秒退避结束后正确访问码即可通过（不是 15 分钟锁死）
        let (st, _, _, _) = submit("127.0.0.1:51004", &h_alice, good_code).await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
        tokio::time::sleep(Duration::from_millis(2100)).await;
        let (st, _, sc, _) = submit("127.0.0.1:51004", &h_alice, good_code).await;
        assert!(st.is_redirection(), "退避到期后正确访问码应放行: {st}");
        assert!(sc.is_some());

        // 3) 局域网访问码也按 visitor_key 指数退避（前 3 次不等，第 4 次等 2s），且不同局域网 IP 互不影响
        let h_lan = [("host", "192.168.1.2:1234")];
        for _ in 0..3 {
            let (st, ra, _, _) = submit("192.168.1.50:52001", &h_lan, "WRONG-CODE-0000").await;
            assert_eq!((st, ra), (StatusCode::UNAUTHORIZED, None));
        }
        let (st, ra, _, html) = submit("192.168.1.50:52001", &h_lan, "WRONG-CODE-0000").await;
        assert_eq!((st, ra.as_deref()), (StatusCode::UNAUTHORIZED, Some("2")));
        assert!(html.contains("请 2 秒后再试"), "{html}");
        let (st, _, sc, _) = submit("192.168.1.51:52002", &h_lan, good_code).await;
        assert!(st.is_redirection());
        assert!(sc.as_deref().is_some_and(|c| c.starts_with("ll_access_1234=")));

        // 4) 全局超过 100 次失败：只降速不拒绝正确访问码，触发一次主人通知（一小时最多一次）
        a.direct.set_custom_trust_forwarded("https://tun.example.com", true).unwrap();
        for i in 0..=access::GLOBAL_MAX_FAILS {
            let fake_ip = format!("203.0.{}.{}", i / 250, (i % 250) + 1);
            let hdrs = [("host", "tun.example.com"), ("cf-connecting-ip", fake_ip.as_str())];
            let (st, _, _, _) = submit("127.0.0.1:53000", &hdrs, "WRONG-CODE-0000").await;
            assert_eq!(st, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(a.notify.local_notices().len(), 1, "全局超阈值应给主人发一次提醒，一小时最多一次");
        let fresh_hdrs = [("host", "tun.example.com"), ("cf-connecting-ip", "198.51.100.77")];
        let t0 = Instant::now();
        let (st, _, sc, _) = submit("127.0.0.1:53001", &fresh_hdrs, good_code).await;
        assert!(st.is_redirection(), "全局超阈值时正确访问码绝不能被拒绝: {st}");
        assert!(sc.is_some());
        assert!(t0.elapsed() >= Duration::from_millis(70), "全局超阈值时应先降速再校验");

        // 5) 本机（Peer::Local）永不受影响（恢复真实 2 秒全局降速，本机仍直接放行且不降速）
        a.limiter.set_slow_delay(access::GLOBAL_SLOW_DELAY);
        let t_local = Instant::now();
        let (st, _) = call_api(Method::GET, "/api/settings", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(t_local.elapsed() < Duration::from_millis(1000), "本机请求不应受全局 2s 降速影响");
        assert!(!a.limiter.global_slow(access::VISITOR_LOCAL));
        assert_eq!(a.limiter.retry_after(access::VISITOR_LOCAL), None);
    }

    /// `to_shared` 路由键隔离（C2）：
    /// 穿透下（对端恒为 127.0.0.1）两个不同会话 Cookie 的访客、以及开 trust_forwarded 时不同来源 IP，
    /// 各自打开共享电脑的插件/终端路由互不串扰；WebRTC 仍按 `rtc:{origin}` 隔离。
    #[tokio::test]
    async fn to_shared_isolates_visitors_behind_loopback_tunnel() {
        use tower::ServiceExt;

        let shared_mock = Router::new()
            .route("/api/ping", get(|| async { StatusCode::NO_CONTENT }))
            .route("/api/status", get(|| async { axum::Json(serde_json::json!({ "target": "linux-x86_64", "settings": { "device_name": "SharedBox" } })) }))
            .route("/p/plug/", get(|| async { "shared-plugin" }))
            .route("/p/plug/app.js", get(|| async { "shared-plugin-js" }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shared_addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, shared_mock).await.unwrap() });

        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[12u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        a.direct.set_custom_urls(&["https://tun.example.com".into()]).unwrap();
        let added = a.shared.add(&shared_addr.to_string(), "", "Lab", 1, true).await.unwrap();
        let sid = added["id"].as_str().unwrap().to_string();

        // 两个经 127.0.0.1 穿透进入的访客，持有各自的直连会话 Cookie（sidA vs sidB）
        let sess = a.account.session().unwrap();
        let exp = a.account.clock.now_ms() + 3_600_000;
        let cookie_a = format!("{}={}", crate::direct_tls::COOKIE, a.direct.test_grant_cookie(&sess.user.id, "sid-a", exp));
        let cookie_b = format!("{}={}", crate::direct_tls::COOKIE, a.direct.test_grant_cookie(&sess.user.id, "sid-b", exp));

        let call_tunnel = |path: &str, cookie_hdr: &str| {
            let app = local_app(a.clone());
            let mut req = Request::builder()
                .uri(path)
                .header("host", "tun.example.com")
                .header(header::COOKIE, cookie_hdr)
                .body(axum::body::Body::empty())
                .unwrap();
            // 两者 TCP 对端都是 127.0.0.1（模拟 frp / cloudflared）
            req.extensions_mut().insert(ConnectInfo(Conn { remote: "127.0.0.1:54001".parse().unwrap(), local: None, tls: false }));
            async move {
                let r = app.oneshot(req).await.unwrap();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                String::from_utf8_lossy(&body).into_owned()
            }
        };

        // 访客 A 打开共享电脑上的插件，记住 A 的路由
        assert_eq!(call_tunnel(&format!("/p/plug/?__lldev={sid}"), &cookie_a).await, "shared-plugin");
        assert_eq!(call_tunnel("/p/plug/app.js", &cookie_a).await, "shared-plugin-js");
        // 同为 127.0.0.1 对端的访客 B 访问同名插件：不串到访客 A 的共享电脑路由
        assert_ne!(call_tunnel("/p/plug/app.js", &cookie_b).await, "shared-plugin-js", "穿透下不同会话访客不应串路由");
        // 访客 A 回到本机插件入口后只清 A 的记忆
        assert_ne!(call_tunnel("/p/plug/", &cookie_a).await, "shared-plugin");
        assert_ne!(call_tunnel("/p/plug/app.js", &cookie_a).await, "shared-plugin-js");
    }
}

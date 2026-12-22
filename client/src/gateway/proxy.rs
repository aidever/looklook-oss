//! 反向代理：终端（ttyd）。HTTP 流式转发，WebSocket 升级后双向直通。

use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Version};
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo};

use super::assets;

pub type HttpClient = Client<HttpConnector, Body>;

pub fn client() -> HttpClient {
    let mut c = HttpConnector::new();
    c.set_connect_timeout(Some(Duration::from_secs(5)));
    c.set_nodelay(true);
    Client::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(30)).build(c)
}

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
];

pub struct Opts {
    /// 上游 Basic 认证（ttyd 的随机口令）
    pub auth: Option<String>,
    /// 在首页 `</head>` 前注入的标签：ttyd 是终端字体与辅助脚本（[`TERM_TAGS`]），网页界面是 [`WEB_TAGS`]
    pub inject: Option<&'static str>,
    /// 这是终端连接：连着的时候不自动更新（见 updater::TerminalGuard）
    pub terminal: bool,
    /// WebSocket：浏览器发来用户输入时调用（终端，见 input_tap.rs）
    pub on_input: Option<super::input_tap::OnInput>,
    /// WebSocket 连着的时候一直拿着、断开时放掉（远程浏览器据此知道有没有人在看）
    pub keep: Option<Box<dyn std::any::Any + Send>>,
}

pub fn is_websocket(h: &HeaderMap) -> bool {
    h.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

fn strip_hop_by_hop(h: &mut HeaderMap) {
    let listed: Vec<HeaderName> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for n in listed {
        h.remove(n);
    }
    for n in HOP_BY_HOP {
        h.remove(*n);
    }
}

pub async fn forward(client: &HttpClient, req: Request, port: u16, opts: Opts) -> Response {
    forward_inner(client, req, port, opts, super::term_zstd::enabled()).await
}

pub(crate) async fn forward_inner(client: &HttpClient, mut req: Request, port: u16, opts: Opts, zstd_enabled: bool) -> Response {
    let ws = is_websocket(req.headers());
    let offers_zstd = ws && opts.terminal && super::term_zstd::client_offers_zstd(req.headers());
    let want_zstd = offers_zstd && zstd_enabled;
    let client_upgrade = ws.then(|| hyper::upgrade::on(&mut req));
    let (mut parts, body) = req.into_parts();
    let pq = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    parts.uri = match format!("http://127.0.0.1:{port}{pq}").parse() {
        Ok(u) => u,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    parts.version = Version::HTTP_11;
    let h = &mut parts.headers;
    strip_hop_by_hop(h);
    // 访问码、成员会话、飞书 OAuth state 与设备固定 Cookie 只属于看看自己，不交给 ttyd 或插件/开发网页。
    for name in [super::access::COOKIE, crate::direct_tls::COOKIE, crate::members::COOKIE, "ll_fs_state", "ll_dev"] {
        strip_cookie(h, name);
    }
    if ws {
        h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        if want_zstd {
            // 本机 ttyd 只认 `tty` 子协议；zstd 已经压缩输出，不再协商 permessage-deflate（避免二次压缩）
            super::term_zstd::strip_zstd_subprotocol(h, true);
            h.remove(header::SEC_WEBSOCKET_EXTENSIONS);
        } else if offers_zstd {
            // 关闭压缩时也把 tty-zstd 去掉，避免上游 ttyd 见到未知子协议，保留客户端附带的 tty 回退
            super::term_zstd::strip_zstd_subprotocol(h, false);
        }
    }
    if let Some(a) = &opts.auth {
        if let Ok(v) = HeaderValue::from_str(a) {
            h.insert(header::AUTHORIZATION, v);
        }
    }
    if opts.inject.is_some() {
        // 要改写页面内容，请上游返回未压缩的首页。
        h.remove(header::ACCEPT_ENCODING);
    }
    let body = if ws { Body::empty() } else { body };
    let fut = client.request(Request::from_parts(parts, body));
    let mut resp = match tokio::time::timeout(Duration::from_secs(60), fut).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, port, "上游连接失败");
            return assets::message_page(StatusCode::BAD_GATEWAY, "upstream_down");
        }
        Err(_) => return assets::message_page(StatusCode::GATEWAY_TIMEOUT, "upstream_down"),
    };

    if ws && resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        // 上游 ttyd 接受 `tty` 且客户端声明支持 `tty-zstd` 时开启输出流式 zstd 压缩
        let zstd_on = want_zstd
            && resp
                .headers()
                .get(header::SEC_WEBSOCKET_PROTOCOL)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("tty"));
        if zstd_on {
            resp.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(super::term_zstd::SUBPROTOCOL));
            resp.headers_mut().remove(header::SEC_WEBSOCKET_EXTENSIONS);
        }
        // 谈好了 permessage-deflate：浏览器发来的消息是压缩的，看输入要先解压（见 input_tap.rs）
        let ext = resp.headers().get(header::SEC_WEBSOCKET_EXTENSIONS).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        let deflate = ext.contains("permessage-deflate").then(|| ext.contains("client_no_context_takeover"));
        let server_upgrade = hyper::upgrade::on(&mut resp);
        let client_upgrade = client_upgrade.expect("websocket");
        let guard = opts.terminal.then(crate::updater::TerminalGuard::new);
        let on_input = opts.on_input.clone();
        let keep = opts.keep;
        tokio::spawn(async move {
            let _guard = guard;
            let _keep = keep;
            match tokio::try_join!(client_upgrade, server_upgrade) {
                Ok((c, s)) if zstd_on => {
                    super::term_zstd::bridge(TokioIo::new(c), TokioIo::new(s), on_input).await;
                }
                Ok((c, s)) => match on_input {
                    Some(on) => {
                        let _ = tokio::io::copy_bidirectional(&mut super::input_tap::Tap::new(TokioIo::new(c), on, deflate), &mut TokioIo::new(s)).await;
                    }
                    None => {
                        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(c), &mut TokioIo::new(s)).await;
                    }
                },
                Err(e) => tracing::debug!(error = %e, "WebSocket 升级失败"),
            }
        });
        let (parts, _) = resp.into_parts();
        return Response::from_parts(parts, Body::empty());
    }

    let (mut parts, body) = resp.into_parts();
    // ttyd 的口令由网关代填，浏览器用不着也不知道。终端服务刚重启、口令刚换时上游会回 401：
    // 不能把它（连同 WWW-Authenticate）交给浏览器，否则会弹出登录框；当成暂时连不上，页面自己会重连。
    if opts.terminal && parts.status == StatusCode::UNAUTHORIZED {
        return assets::message_page(StatusCode::SERVICE_UNAVAILABLE, "upstream_down");
    }
    strip_hop_by_hop(&mut parts.headers);
    let is_html = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if let Some(tags) = opts.inject.filter(|_| parts.status == StatusCode::OK && is_html && parts.headers.get(header::CONTENT_ENCODING).is_none()) {
        // 限制改写缓冲大小（8 MiB），防止异常上游返回超大 HTML 撑爆内存
        const MAX_INJECT_BYTES: usize = 8 * 1024 * 1024;
        let bytes = match tokio::time::timeout(Duration::from_secs(30), http_body_util::Limited::new(body, MAX_INJECT_BYTES).collect()).await {
            Ok(Ok(b)) => b.to_bytes(),
            _ => return assets::message_page(StatusCode::BAD_GATEWAY, "upstream_down"),
        };
        let html = inject(&String::from_utf8_lossy(&bytes), tags);
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Response::from_parts(parts, Body::from(html));
    }
    Response::from_parts(parts, Body::new(body.map_err(axum::Error::new)))
}

/// 终端页（term.html，见 assets::term_page；没有构建产物时是 ttyd 的首页）：终端字体与辅助脚本。
pub const TERM_TAGS: &str = concat!(
    r#"<link rel="preload" href="/fonts/JetBrainsMono-Regular.woff2" as="font" type="font/woff2" crossorigin>"#,
    r#"<link rel="stylesheet" href="/fonts/fonts.css">"#,
    r#"<script src="/static/term.js"></script>"#
);

/// 插件页面首页：远程走 WebRTC 时把 WebSocket 接到启动页上（src/web-inject.js）。
/// 普通脚本在页面的模块脚本之前执行。
pub const WEB_TAGS: &str = r#"<script src="/static/web.js"></script>"#;

/// 在首页的 `</head>` 前加入 `tags`。
pub fn inject(html: &str, tags: &str) -> String {
    match html.find("</head>") {
        Some(i) => format!("{}{tags}{}", &html[..i], &html[i..]),
        None => format!("{tags}{html}"),
    }
}

fn strip_cookie(h: &mut HeaderMap, name: &str) {
    let kept: Vec<String> = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|kv| !kv.is_empty() && !kv.split('=').next().is_some_and(|k| super::is_own_cookie(k.trim(), name)))
        .map(str::to_owned)
        .collect();
    h.remove(header::COOKIE);
    if !kept.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&kept.join("; ")) {
            h.insert(header::COOKIE, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_before_head_end() {
        let out = inject("<html><head><title>x</title></head><body></body></html>", TERM_TAGS);
        assert!(out.contains(r#"<script src="/static/term.js"></script></head>"#));
        assert!(out.find("fonts.css").unwrap() < out.find("</head>").unwrap());
    }

    #[test]
    fn cookie_strip() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; ll_local=secret; b=2; ll_local_8080=x; ll_localx=3"));
        strip_cookie(&mut h, "ll_local");
        assert_eq!(h[header::COOKIE], "a=1; b=2; ll_localx=3");
    }
}

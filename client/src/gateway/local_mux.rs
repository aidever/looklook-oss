//! `/api/mux`：本机页面（本机 App、本机浏览器、局域网、HTTPS 直连）到本机网关的唯一一条多路复用连接
//! （docs/TRANSPORT_DESIGN_2026-12-09.md §3）。
//!
//! 浏览器对 http/1.1 的同一个源最多 6 条连接、所有窗口共用：以前每个接口请求、每条 SSE、每个长轮询各占一条，
//! 对话一多、或者有几个发往别的电脑的请求在等建连，界面就点不动。现在页面只开这一条 WebSocket（WebSocket 不占那 6 条），
//! 上面跑 LL-Mux 会话（[`crate::rtc::llmux`]），每个请求、订阅、终端是一条通道，帧与 DataChannel 相同，由
//! [`crate::rtc::bridge`] 处理；请求带上升级时的 Cookie、Origin、来源连接，交给 `local_app`，所以来源判断、访问码、
//! 成员权限、`to_peer` / `to_shared` 转发和页面直接发 HTTP 完全一样。

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio_tungstenite::tungstenite::{self, protocol::Role};

use super::{App, Access, Conn};
use crate::rtc::bridge;
use crate::rtc::llmux::{Session, Side};

pub async fn ws(State(app): State<App>, mut req: Request) -> Response {
    // 只给本机网关直接收到的页面（`local_guard` 放行过的）；远程入口、WebRTC 进来的请求不能再开一层
    if !matches!(req.extensions().get::<Access>(), Some(Access::Local)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(conn) = req.extensions().get::<ConnectInfo<Conn>>().map(|c| c.0) else { return StatusCode::NOT_FOUND.into_response() };
    let h = req.headers();
    let upgrade = h.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let Some(key) = h.get(header::SEC_WEBSOCKET_KEY).cloned().filter(|_| upgrade) else { return StatusCode::BAD_REQUEST.into_response() };
    // WebSocket 不受 CORS 限制：只接受这台电脑自己的页面
    if h.get(header::ORIGIN).is_none() || !super::origin_matches(h, &Access::Local) {
        return crate::error::LocalError::new("CSRF_FAILED").into_response();
    }
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("127.0.0.1").to_string();
    let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let local = bridge::LocalMux { cookie: h.get(header::COOKIE).cloned(), origin: h.get(header::ORIGIN).cloned(), conn };
    let sid = format!("local-{}", data_encoding::HEXLOWER.encode(&crate::util::random_bytes::<8>()));
    let ctx = bridge::Ctx {
        router: super::local_app(app.clone()),
        host,
        origin,
        sid,
        device: app.account.session().map(|s| s.device_id).unwrap_or_else(|| "self".into()),
        terms: app.rtc.terms.clone(),
        rtc: std::sync::Weak::new(),
        // 终端续接的上限：本机页面不受子站会话期限约束
        expires: tokio::time::Instant::now() + Duration::from_secs(86_400 * 365),
        local: Some(local),
        org_ctx: None,
    };
    let on = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(io) = on.await else { return };
        let config = tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(1024 * 1024))
            .max_frame_size(Some(1024 * 1024));
        let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(hyper_util::rt::TokioIo::new(io), Role::Server, Some(config)).await;
        serve(ws, ctx).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, tungstenite::handshake::derive_accept_key(key.as_bytes()))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// 跑一条页面连接，直到页面关掉或断开：每条通道交给 bridge。
pub(crate) async fn serve<S>(ws: tokio_tungstenite::WebSocketStream<S>, ctx: bridge::Ctx)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (session, accepted, task) = Session::over_ws(ws, Side::Server, true);
    let Some(mut accepted) = accepted else { return };
    let ctx = Arc::new(ctx);
    let mut tasks = tokio::task::JoinSet::new();
    while let Some(ch) = accepted.recv().await {
        tasks.spawn(bridge::serve((*ctx).clone(), ch));
        while tasks.try_join_next().is_some() {}
    }
    tasks.shutdown().await;
    crate::gateway::traffic::close_conn(&ctx.sid);
    session.close();
    let _ = task.await;
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::routing::{get, post};
    use serde_json::{json, Value};

    use super::*;
    use crate::rtc::frame;
    use crate::rtc::llmux::{OpenMeta, Prio};

    /// 本机页面的通道请求：带上升级时的 Cookie、Origin 与来源连接，页面给的 Cookie 被丢掉，通道的优先级变成 `x-ll-prio`
    #[tokio::test]
    async fn requests_carry_upgrade_identity() {
        let router = axum::Router::new()
            .route(
                "/api/echo",
                get(|req: Request| async move {
                    let h = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    let ip = req.extensions().get::<ConnectInfo<Conn>>().map(|c| c.0.remote.ip().to_string()).unwrap_or_default();
                    axum::Json(json!({ "cookie": h("cookie"), "origin": h("origin"), "host": h("host"), "prio": h("x-ll-prio"), "dev": h("x-ll-device"), "ip": ip }))
                }),
            )
            .route("/api/up", post(|body: axum::body::Bytes| async move { body.len().to_string() }));
        let conn = Conn { remote: "192.168.1.9:5000".parse::<SocketAddr>().unwrap(), local: None, tls: false };
        let ctx = bridge::Ctx {
            router,
            host: "192.168.1.2:1234".into(),
            origin: "http://192.168.1.2:1234".into(),
            sid: "local-t".into(),
            device: "self".into(),
            terms: Default::default(),
            rtc: std::sync::Weak::new(),
            expires: tokio::time::Instant::now() + Duration::from_secs(60),
            local: Some(bridge::LocalMux {
                cookie: Some("ll_access=abc".parse().unwrap()),
                origin: Some("http://192.168.1.2:1234".parse().unwrap()),
                conn,
            }),
            org_ctx: None,
        };
        let (a, b) = tokio::io::duplex(1 << 20);
        let (srv, cli) = tokio::join!(
            tokio_tungstenite::WebSocketStream::from_raw_socket(a, Role::Server, None),
            tokio_tungstenite::WebSocketStream::from_raw_socket(b, Role::Client, None),
        );
        tokio::spawn(serve(srv, ctx));
        let (client, _, _) = Session::over_ws(cli, Side::Client, false);
        assert!(client.ready(Duration::from_secs(5)).await, "对方是 v2");

        let mut ch = client.open(OpenMeta::new("r", Prio::Background, Some(Duration::from_secs(5)))).unwrap();
        let req = json!({ "t": "req", "m": "GET", "p": "/api/echo", "h": [["cookie", "evil=1"], ["x-ll-device", "devb"], ["host", "evil"]] });
        ch.send(&frame::ctl(&req)).unwrap();
        ch.send(&frame::ctl(&json!({ "t": "end" }))).unwrap();
        let mut body = Vec::new();
        let mut status = 0;
        while let Some(m) = ch.recv().await {
            match frame::parse(&m) {
                Some(frame::Frame::Ctl(v)) if frame::kind(&v) == "res" => status = v["s"].as_u64().unwrap(),
                Some(frame::Frame::Ctl(v)) if frame::kind(&v) == "end" => break,
                Some(frame::Frame::Data { data, .. }) => body.extend_from_slice(data),
                _ => {}
            }
        }
        assert_eq!(status, 200);
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["cookie"], "ll_access=abc", "Cookie 以升级时的为准");
        assert_eq!(v["origin"], "http://192.168.1.2:1234");
        assert_eq!(v["host"], "192.168.1.2:1234");
        assert_eq!(v["prio"], "background");
        assert_eq!(v["dev"], "devb", "页面给的 x-ll-device 照收");
        assert_eq!(v["ip"], "192.168.1.9", "来源是页面的连接");

        // 上传：请求体跨多帧
        let mut up = client.open(OpenMeta::new("r", Prio::Bulk, None)).unwrap();
        up.send(&frame::ctl(&json!({ "t": "req", "m": "POST", "p": "/api/up", "h": [] }))).unwrap();
        let chunk = vec![1u8; 60 * 1024];
        for _ in 0..20 {
            up.send(&frame::data(false, false, &chunk)).unwrap();
            while up.congested() {
                if up.event().await.is_none() {
                    panic!("通道断了");
                }
            }
        }
        up.send(&frame::ctl(&json!({ "t": "end" }))).unwrap();
        let mut got = Vec::new();
        while let Some(m) = up.recv().await {
            match frame::parse(&m) {
                Some(frame::Frame::Data { data, .. }) => got.extend_from_slice(data),
                Some(frame::Frame::Ctl(v)) if frame::kind(&v) == "end" => break,
                _ => {}
            }
        }
        assert_eq!(String::from_utf8(got).unwrap(), (20 * 60 * 1024).to_string());
    }
}

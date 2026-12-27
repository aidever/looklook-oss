//! 浏览器直连共享电脑。独立握手，绝不使用浏览器随升级请求附带的 Cookie。
//! 仅在来源和 Host 已获准后进入，首帧验证访问码，后续仍逐请求走本机网关。
use std::{net::IpAddr, time::Duration};

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::{
    self,
    protocol::{Role, WebSocketConfig},
    Message,
};

use super::{
    access::{self, CodeError},
    App, Conn,
};
use crate::rtc::bridge;

pub const PATH: &str = "/__looklook/shared-mux";

pub fn entry(app: App, mut req: Request, visitor: String, ip: IpAddr, public: bool) -> Response {
    let Some(conn) = req.extensions().get::<ConnectInfo<Conn>>().map(|c| c.0) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let h = req.headers();
    if !super::proxy::is_websocket(h) || !h.contains_key(header::ORIGIN) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(key) = h.get(header::SEC_WEBSOCKET_KEY).cloned() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(host) = h
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let on = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(io) = on.await else { return };
        let config = WebSocketConfig::default()
            .max_message_size(Some(1024 * 1024))
            .max_frame_size(Some(1024 * 1024));
        let mut ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
            hyper_util::rt::TokioIo::new(io),
            Role::Server,
            Some(config),
        )
        .await;
        let Ok(Some(Ok(Message::Text(code)))) =
            tokio::time::timeout(Duration::from_secs(8), ws.next()).await
        else {
            return;
        };
        if code.is_empty() || code.len() > 1024 {
            return;
        }
        let cfg = app.access();
        let login = app
            .direct
            .submit_code_ext(
                &cfg,
                &app.limiter,
                &visitor,
                ip,
                &code,
                "/",
                true,
                crate::direct_tls::COOKIE,
                || super::notify_code_abuse(&app),
            )
            .await;
        let response = match login {
            Ok(r) => r,
            Err(e) => {
                let reason = match e {
                    CodeError::Short => "SHARED_PC_CODE_SHORT",
                    CodeError::Wait(_) | CodeError::WrongWait(_) => "SHARED_PC_CODE_LOCKED",
                    CodeError::Wrong => "SHARED_PC_CODE_WRONG",
                };
                let _ = ws.send(Message::Text(reason.into())).await;
                return;
            }
        };
        let cookie = if public {
            let Some(value) = response
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.split(';').next())
            else {
                return;
            };
            value.to_owned()
        } else {
            format!("{}={}", access::COOKIE, cfg.cookie_value())
        };
        let Ok(cookie) = HeaderValue::from_str(&cookie) else {
            return;
        };
        let origin = format!("https://{host}");
        let Ok(origin_header) = HeaderValue::from_str(&origin) else {
            return;
        };
        let check = app.clone();
        let stamp = cfg.cookie_value();
        let router = super::local_app(app.clone()).layer(middleware::from_fn(
            move |req: Request, next: Next| {
                let path = req.uri().path();
                let allowed = (path.starts_with("/api/")
                    || path.starts_with("/i/")
                    || path.starts_with("/w/"))
                    && !path.starts_with("/api/sync")
                    && !path.starts_with("/api/rtc/")
                    && path != "/api/mux"
                    && path != "/api/cloud"
                    && !path.starts_with("/api/cloud/")
                    && path != "/api/platform"
                    && !path.starts_with("/api/platform/")
                    && check.access().cookie_value() == stamp;
                async move {
                    if !allowed {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    next.run(req).await
                }
            },
        ));
        let ctx = bridge::Ctx {
            router,
            host,
            origin,
            sid: format!(
                "shared-{}",
                data_encoding::HEXLOWER.encode(&crate::util::random_bytes::<16>())
            ),
            device: app
                .account
                .session()
                .map(|s| s.device_id)
                .unwrap_or_else(|| "self".into()),
            terms: app.rtc.terms.clone(),
            rtc: std::sync::Weak::new(),
            expires: tokio::time::Instant::now() + Duration::from_secs(86400),
            local: Some(bridge::LocalMux {
                cookie: Some(cookie),
                origin: Some(origin_header),
                conn,
            }),
            org_ctx: None,
        };
        if ws.send(Message::Text("ok".into())).await.is_err() {
            return;
        }
        super::local_mux::serve(ws, ctx).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(
            header::SEC_WEBSOCKET_ACCEPT,
            tungstenite::handshake::derive_accept_key(key.as_bytes()),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::empty())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtc::{
        frame,
        llmux::{OpenMeta, Prio, Session, Side},
    };
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    #[tokio::test]
    async fn shared_console_requires_code_and_serves_sessions_and_files() {
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "shared", key);
        const CODE: &str = "K7MQ-2XRA-9WTD";
        {
            let mut c = app.access.write().unwrap();
            c.allow_lan = true;
            c.code_enabled = true;
            c.code = CODE.into();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // 测试网关收到的 TLS 连接信息，WebSocket 只在测试进程的回环端口通信。
        let conn = Conn {
            remote: "192.168.0.4:5000".parse().unwrap(),
            local: None,
            tls: true,
        };
        let router = super::super::local_app(app.clone()).layer(axum::Extension(ConnectInfo(conn)));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let login = |code: &'static str| async move {
            let mut req = format!("ws://{addr}{PATH}").into_client_request().unwrap();
            req.headers_mut().insert(
                header::ORIGIN,
                "https://console.example.com".parse().unwrap(),
            );
            let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
            ws.send(Message::Text(code.into())).await.unwrap();
            let reply = ws.next().await.unwrap().unwrap().into_text().unwrap();
            (ws, reply)
        };
        assert_eq!(login("incorrect").await.1, "SHARED_PC_CODE_WRONG");
        let (ws, reply) = login(CODE).await;
        assert_eq!(reply, "ok");
        let (client, _, _) = Session::over_ws(ws, Side::Client, false);
        assert!(client.ready(Duration::from_secs(5)).await);
        for (path, status) in [
            ("/api/instances", 200),
            ("/api/fs/list", 200),
            ("/api/sync", 403),
            ("/api/rtc/shared", 403),
            ("/api/status", 403),
        ] {
            if path == "/api/status" {
                app.access.write().unwrap().code = "CHANGED-ACCESS-CODE".into();
            }
            let mut ch = client
                .open(OpenMeta::new(
                    "r",
                    Prio::Background,
                    Some(Duration::from_secs(5)),
                ))
                .unwrap();
            ch.send(&frame::ctl(
                &serde_json::json!({"t":"req","m":"GET","p":path,"h":[]}),
            ))
            .unwrap();
            ch.send(&frame::ctl(&serde_json::json!({"t":"end"})))
                .unwrap();
            let first = tokio::time::timeout(Duration::from_secs(10), ch.recv())
                .await
                .unwrap()
                .unwrap();
            let Some(frame::Frame::Ctl(v)) = frame::parse(&first) else {
                panic!("response")
            };
            assert_eq!(v["s"], status, "{path}: {v}");
        }
        client.close();
        server.abort();
    }
}

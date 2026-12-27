//! 本地 `127.0.0.1` Axum 网关（跨平台共享，供 Tauri 2 WebView 与原生壳层零端口漂移交互）。
//!
//! 端点：
//! - `GET /_app/health`：本地健康检查；
//! - `GET /_app/state`：返回实时 `MultipathSession` 状态快照（路径、迁移次数、RTT、恢复保护窗口）；
//! - `POST /_app/wake`：原生生命周期切回前台第 0 ms 触发抢跑；
//! - `POST /_app/network`：原生网络变化第 0 ms 触发热迁移；
//! - `GET /_app/snapshot?key=...`：0 ms 读取本地缓存快照（带 `X-LL-Cache: hit`）；
//! - `GET /api/mux`：WebSocket 入口，直连 `MultipathSession`（复用现有 `src-ui/shared/transport.js` 零改动）。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tracing::info;

use crate::cache::SnapshotCache;
use crate::pipe::PipeError;
use crate::racer::MultipathRacer;
use crate::session::MultipathSession;

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub bind_addr: SocketAddr,
    pub default_device_id: String,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            default_device_id: String::new(),
        }
    }
}

#[derive(Clone, Default)]
struct TransportTarget {
    racer: Option<Arc<MultipathRacer>>,
    default_device_id: String,
}

#[derive(Clone)]
struct GatewayState {
    session: MultipathSession,
    target: Arc<RwLock<TransportTarget>>,
    cache: Arc<SnapshotCache>,
}

pub struct LocalGateway {
    addr: SocketAddr,
    state: GatewayState,
    task: JoinHandle<()>,
}

impl LocalGateway {
    pub async fn start(
        config: GatewayConfig,
        session: MultipathSession,
        racer: Option<Arc<MultipathRacer>>,
        cache: Arc<SnapshotCache>,
    ) -> std::io::Result<Self> {
        let state = GatewayState {
            session,
            target: Arc::new(RwLock::new(TransportTarget {
                racer,
                default_device_id: config.default_device_id,
            })),
            cache,
        };

        let app = Router::new()
            .route("/_app/health", get(health))
            .route("/_app/state", get(state_handler))
            .route("/_app/wake", post(wake_handler))
            .route("/_app/network", post(network_handler))
            .route("/_app/snapshot", get(snapshot_handler))
            .route("/api/mux", get(mux_ws_handler))
            .with_state(state.clone());

        let listener = TcpListener::bind(config.bind_addr).await?;
        let addr = listener.local_addr()?;
        info!("looklook-transport local gateway listening on http://{addr}");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Ok(Self { addr, state, task })
    }

    /// 原地原子热更新多路径竞速器与默认设备 ID，保持本地监听端口不变。
    pub async fn update_transport(
        &self,
        racer: Option<Arc<MultipathRacer>>,
        default_device_id: String,
    ) {
        let mut target = self.state.target.write().await;
        target.racer = racer;
        target.default_device_id = default_device_id;
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn stop(self) {
        self.task.abort();
    }
}

/// 校验浏览器请求的 `Origin` 头，防止跨站 WebSocket 劫持（CSWSH）与本地 CSRF。
/// 原生壳层/非浏览器客户端不携带 `Origin` 头时放行。
fn is_allowed_origin(headers: &HeaderMap) -> bool {
    let Some(val) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = val.to_str() else {
        return false;
    };
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if rest.contains('/') || rest.contains('@') {
        return false;
    }
    let host = rest.split(':').next().unwrap_or("").to_ascii_lowercase();
    match scheme.to_ascii_lowercase().as_str() {
        "https" => {
            host == "tauri.localhost"
                || host == "looklook.dev"
                || (host.ends_with(".looklook.dev") && host.len() > ".looklook.dev".len())
        }
        "http" => host == "127.0.0.1" || host == "localhost" || host == "tauri.localhost",
        "tauri" => host == "localhost",
        _ => false,
    }
}

async fn health() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

async fn state_handler(
    headers: HeaderMap,
    State(st): State<GatewayState>,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "forbidden_origin").into_response();
    }
    Json(st.session.snapshot()).into_response()
}

#[derive(Deserialize)]
struct WakeQuery {
    away_ms: Option<u64>,
    dev: Option<String>,
}

async fn wake_handler(
    headers: HeaderMap,
    State(st): State<GatewayState>,
    Query(q): Query<WakeQuery>,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "forbidden_origin").into_response();
    }
    let (racer, default_dev) = {
        let t = st.target.read().await;
        (t.racer.clone(), t.default_device_id.clone())
    };
    let dev = match q.dev {
        Some(d) if !d.is_empty() => d,
        _ => default_dev,
    };
    if dev.is_empty() {
        return (StatusCode::OK, Json(json!({ "ok": true, "path": "no_device" }))).into_response();
    }
    let away = Duration::from_millis(q.away_ms.unwrap_or(5_000));
    if let Some(racer) = racer {
        match racer.on_foreground(&dev, away).await {
            Ok(path) => (StatusCode::OK, Json(json!({ "ok": true, "path": path.as_str() }))).into_response(),
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": e.to_string() })),
            ).into_response(),
        }
    } else {
        (StatusCode::OK, Json(json!({ "ok": true, "path": "none" }))).into_response()
    }
}

#[derive(Deserialize)]
struct NetQuery {
    dev: Option<String>,
}

async fn network_handler(
    headers: HeaderMap,
    State(st): State<GatewayState>,
    Query(q): Query<NetQuery>,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "forbidden_origin").into_response();
    }
    let (racer, default_dev) = {
        let t = st.target.read().await;
        (t.racer.clone(), t.default_device_id.clone())
    };
    let dev = match q.dev {
        Some(d) if !d.is_empty() => d,
        _ => default_dev,
    };
    if dev.is_empty() {
        return (StatusCode::OK, Json(json!({ "ok": true, "path": "no_device" }))).into_response();
    }
    if let Some(racer) = racer {
        match racer.on_network_changed(&dev).await {
            Ok(path) => (StatusCode::OK, Json(json!({ "ok": true, "path": path.as_str() }))).into_response(),
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": e.to_string() })),
            ).into_response(),
        }
    } else {
        (StatusCode::OK, Json(json!({ "ok": true, "path": "none" }))).into_response()
    }
}

#[derive(Deserialize)]
struct SnapshotQuery {
    key: String,
}

async fn snapshot_handler(
    headers: HeaderMap,
    State(st): State<GatewayState>,
    Query(q): Query<SnapshotQuery>,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "forbidden_origin").into_response();
    }
    match st.cache.get(&q.key) {
        Some(entry) => {
            let mut resp = (StatusCode::OK, entry.body).into_response();
            if let Ok(ct) = HeaderValue::from_str(&entry.content_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            resp.headers_mut().insert("x-ll-cache", HeaderValue::from_static("hit"));
            resp
        }
        None => (StatusCode::NOT_FOUND, "cache_miss").into_response(),
    }
}

async fn mux_ws_handler(
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    State(st): State<GatewayState>,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "forbidden_origin").into_response();
    }
    ws.on_upgrade(move |socket| pump_mux_ws(socket, st.session)).into_response()
}

async fn pump_mux_ws(socket: WebSocket, session: MultipathSession) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let sess_in = session.clone();
    let mut from_ws = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Binary(b) => {
                    let payload = Bytes::from(b);
                    loop {
                        match sess_in.send_payload(payload.clone()).await {
                            Ok(_) => break,
                            Err(PipeError::Backpressure(_)) => {
                                tokio::select! {
                                    _ = sess_in.wait_for_tx_space() => {}
                                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                                }
                            }
                            Err(_) => return,
                        }
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });

    let mut from_sess = tokio::spawn(async move {
        while let Some(payload) = session.recv_payload().await {
            if ws_tx.send(Message::Binary(payload)).await.is_err() {
                break;
            }
        }
    });

    tokio::select! {
        _ = &mut from_ws => {
            from_sess.abort();
        }
        _ = &mut from_sess => {
            from_ws.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gateway_serves_state_and_zero_ms_snapshot() {
        let session = MultipathSession::new_random();
        let cache = Arc::new(SnapshotCache::in_memory());
        cache.put("/api/status", r#"{"online":true}"#, "application/json");

        let gw = LocalGateway::start(GatewayConfig::default(), session, None, cache)
            .await
            .unwrap();
        let base = gw.base_url();

        let client = reqwest::Client::new();
        let state: serde_json::Value = client
            .get(format!("{base}/_app/state"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(state["migrations"], 0);

        let snap_resp = client
            .get(format!("{base}/_app/snapshot?key=/api/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(snap_resp.status(), StatusCode::OK);
        assert_eq!(snap_resp.headers().get("x-ll-cache").unwrap(), "hit");
        assert_eq!(snap_resp.text().await.unwrap(), r#"{"online":true}"#);

        // 热更新不改变端口
        gw.update_transport(None, "dev-123".into()).await;
        assert_eq!(gw.base_url(), base);

        gw.stop();
    }
}

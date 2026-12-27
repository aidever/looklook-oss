//! 真实 WebSocket 物理管道（`WsPhysicalPipe`）、三路真实拨号器与服务端多路径会话注册表（`MultipathRegistry`）：
//!
//! - `WsPhysicalPipe`：把 `tokio-tungstenite` 或 `axum::extract::ws::WebSocket` 适配为 [`PhysicalPipe`]；
//! - `RelayFastDialer`：0 ms 直连 `wss://<host>/_ll/relay/fast?dev=<id>`（带用户站 Cookie，40–150 ms 瞬通）；
//! - `DirectWssDialer`：0 ms 并发竞速本地缓存的直连端点 `wss://<endpoint>/__looklook/mp`；
//! - `WebRtcDialerAdapter`：把双端原生 `WebRtcPipe` 适配进 [`MultipathRacer`]；
//! - `MultipathRegistry`：供 `looklook-client` 服务端按 `SessionId` 托管所有移动端逻辑会话并按空闲 TTL 回收。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::ws::{Message as AxumWsMsg, WebSocket as AxumWebSocket};
use bytes::Bytes;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use looklook_protocol::multipath::{
    MpFrame, PathKind, SessionId, DEFAULT_REPLAY_BUFFER_BYTES, FAST_RELAY_PATH,
};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::pipe::{PhysicalPipe, PipeError, WebRtcPipe};
use crate::racer::PathDialer;
use crate::session::MultipathSession;

static NEXT_PIPE_ID: AtomicU64 = AtomicU64::new(1000);

fn alloc_pipe_id() -> u64 {
    NEXT_PIPE_ID.fetch_add(1, Ordering::Relaxed)
}

/// 客户端侧 `tokio-tungstenite` WebSocket 物理管道。
pub struct ClientWsPipe {
    kind: PathKind,
    id: u64,
    tx: Mutex<SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, TungMsg>>,
    rx: Mutex<SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>>,
    closed: AtomicBool,
}

impl ClientWsPipe {
    pub fn new(kind: PathKind, ws: WebSocketStream<MaybeTlsStream<TcpStream>>) -> Arc<Self> {
        let (tx, rx) = ws.split();
        Arc::new(Self {
            kind,
            id: alloc_pipe_id(),
            tx: Mutex::new(tx),
            rx: Mutex::new(rx),
            closed: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl PhysicalPipe for ClientWsPipe {
    fn kind(&self) -> PathKind {
        self.kind
    }

    fn id(&self) -> u64 {
        self.id
    }

    async fn send(&self, frame: Bytes) -> Result<(), PipeError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PipeError::Closed);
        }
        let mut tx = self.tx.lock().await;
        tx.send(TungMsg::Binary(frame))
            .await
            .map_err(|e| PipeError::Io(e.to_string()))
    }

    async fn recv(&self) -> Result<Bytes, PipeError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PipeError::Closed);
        }
        let mut rx = self.rx.lock().await;
        loop {
            match rx.next().await {
                Some(Ok(TungMsg::Binary(b))) => return Ok(b),
                Some(Ok(TungMsg::Ping(_))) | Some(Ok(TungMsg::Pong(_))) => continue,
                Some(Ok(TungMsg::Close(_))) | None => {
                    self.closed.store(true, Ordering::Relaxed);
                    return Err(PipeError::Closed);
                }
                Some(Ok(TungMsg::Text(t))) => return Ok(Bytes::from(t.as_bytes().to_vec())),
                Some(Ok(TungMsg::Frame(_))) => continue,
                Some(Err(e)) => {
                    self.closed.store(true, Ordering::Relaxed);
                    return Err(PipeError::Io(e.to_string()));
                }
            }
        }
    }

    async fn close(&self) {
        if !self.closed.swap(true, Ordering::Relaxed) {
            let mut tx = self.tx.lock().await;
            let _ = tx.send(TungMsg::Close(None)).await;
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

/// 服务端侧 `axum::extract::ws::WebSocket` 物理管道（用于 `looklook-client` 接收端）。
pub struct ServerAxumWsPipe {
    kind: PathKind,
    id: u64,
    tx: Mutex<SplitSink<AxumWebSocket, AxumWsMsg>>,
    rx: Mutex<SplitStream<AxumWebSocket>>,
    closed: AtomicBool,
}

impl ServerAxumWsPipe {
    pub fn new(kind: PathKind, ws: AxumWebSocket) -> Arc<Self> {
        let (tx, rx) = ws.split();
        Arc::new(Self {
            kind,
            id: alloc_pipe_id(),
            tx: Mutex::new(tx),
            rx: Mutex::new(rx),
            closed: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl PhysicalPipe for ServerAxumWsPipe {
    fn kind(&self) -> PathKind {
        self.kind
    }

    fn id(&self) -> u64 {
        self.id
    }

    async fn send(&self, frame: Bytes) -> Result<(), PipeError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PipeError::Closed);
        }
        let mut tx = self.tx.lock().await;
        tx.send(AxumWsMsg::Binary(frame))
            .await
            .map_err(|e| PipeError::Io(e.to_string()))
    }

    async fn recv(&self) -> Result<Bytes, PipeError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PipeError::Closed);
        }
        let mut rx = self.rx.lock().await;
        loop {
            match rx.next().await {
                Some(Ok(AxumWsMsg::Binary(b))) => return Ok(b),
                Some(Ok(AxumWsMsg::Ping(_))) | Some(Ok(AxumWsMsg::Pong(_))) => continue,
                Some(Ok(AxumWsMsg::Close(_))) | None => {
                    self.closed.store(true, Ordering::Relaxed);
                    return Err(PipeError::Closed);
                }
                Some(Ok(AxumWsMsg::Text(t))) => return Ok(Bytes::from(t.as_bytes().to_vec())),
                Some(Err(e)) => {
                    self.closed.store(true, Ordering::Relaxed);
                    return Err(PipeError::Io(e.to_string()));
                }
            }
        }
    }

    async fn close(&self) {
        if !self.closed.swap(true, Ordering::Relaxed) {
            let mut tx = self.tx.lock().await;
            let _ = tx.send(AxumWsMsg::Close(None)).await;
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

/// 平台轻中继快道拨号器（`ws(s)://<origin>/_ll/relay/fast?dev=<id>`）。
pub struct RelayFastDialer {
    ws_origin: String,
    cookie: Option<String>,
    dial_timeout: Duration,
}

impl RelayFastDialer {
    pub fn new(ws_origin: impl Into<String>, cookie: Option<String>) -> Self {
        Self {
            ws_origin: ws_origin.into().trim_end_matches('/').to_string(),
            cookie,
            dial_timeout: Duration::from_secs(4),
        }
    }
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

#[async_trait]
impl PathDialer for RelayFastDialer {
    fn kind(&self) -> PathKind {
        PathKind::RelayFast
    }

    async fn dial(&self, device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError> {
        let encoded_dev = percent_encode_query(device_id);
        let url = format!("{}{}?dev={}", self.ws_origin, FAST_RELAY_PATH, encoded_dev);
        let mut req = url
            .into_client_request()
            .map_err(|e| PipeError::Io(e.to_string()))?;
        if let Some(cookie) = &self.cookie {
            if let Ok(val) = http::HeaderValue::from_str(cookie) {
                req.headers_mut().insert(http::header::COOKIE, val);
            }
        }
        let (ws, _) = tokio::time::timeout(
            self.dial_timeout,
            tokio_tungstenite::connect_async(req),
        )
        .await
        .map_err(|_| PipeError::Timeout)?
        .map_err(|e| PipeError::Io(e.to_string()))?;
        Ok(ClientWsPipe::new(PathKind::RelayFast, ws))
    }
}

/// 直连 WSS 拨号器（使用本地缓存直连端点，0 ms 跳过 `/_ll/devices` 往返）。
pub struct DirectWssDialer {
    ws_url: String,
    dial_timeout: Duration,
}

impl DirectWssDialer {
    pub fn new(ws_url: impl Into<String>) -> Self {
        Self {
            ws_url: ws_url.into(),
            dial_timeout: Duration::from_secs(3),
        }
    }
}

#[async_trait]
impl PathDialer for DirectWssDialer {
    fn kind(&self) -> PathKind {
        PathKind::DirectWss
    }

    async fn dial(&self, _device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError> {
        let (ws, _) = tokio::time::timeout(
            self.dial_timeout,
            tokio_tungstenite::connect_async(&self.ws_url),
        )
        .await
        .map_err(|_| PipeError::Timeout)?
        .map_err(|e| PipeError::Io(e.to_string()))?;
        Ok(ClientWsPipe::new(PathKind::DirectWss, ws))
    }
}

/// 将原生 `WebRtcPipe` 适配为 [`PathDialer`]（优先尝试 ICE Restart，失败退回全量 dial）。
pub struct WebRtcDialerAdapter {
    inner: Arc<dyn WebRtcPipe>,
    prefer_ice_restart: AtomicBool,
}

impl WebRtcDialerAdapter {
    pub fn new(inner: Arc<dyn WebRtcPipe>) -> Self {
        Self {
            inner,
            prefer_ice_restart: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl PathDialer for WebRtcDialerAdapter {
    fn kind(&self) -> PathKind {
        PathKind::WebRtc
    }

    async fn dial(&self, device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError> {
        if self.prefer_ice_restart.load(Ordering::Relaxed) {
            if let Ok(pipe) = self.inner.ice_restart(device_id).await {
                return Ok(pipe);
            }
        }
        let pipe = self.inner.dial(device_id).await?;
        self.prefer_ice_restart.store(true, Ordering::Relaxed);
        Ok(pipe)
    }
}

const MAX_REGISTRY_SESSIONS: usize = 4096;

struct RegistryEntry {
    session: MultipathSession,
}

/// 服务端多路径会话注册表（供 `looklook-client` 托管移动端逻辑会话，多条物理管道共享同一 `SessionId`）。
#[derive(Clone)]
pub struct MultipathRegistry {
    inner: Arc<Mutex<HashMap<SessionId, RegistryEntry>>>,
    idle_ttl: Duration,
}

impl Default for MultipathRegistry {
    fn default() -> Self {
        Self::new(Duration::from_secs(600))
    }
}

impl MultipathRegistry {
    pub fn new(idle_ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            idle_ttl,
        }
    }

    /// 接受一条新物理管道：读出首帧 `MP_ATTACH`，自动按 `session_id` 查找或新建逻辑会话并完成热附着。
    /// 返回 `(session, is_new_session)`。
    pub async fn accept_pipe(
        &self,
        pipe: Arc<dyn PhysicalPipe>,
    ) -> Result<(MultipathSession, bool), PipeError> {
        let first_raw = tokio::time::timeout(Duration::from_secs(5), pipe.recv())
            .await
            .map_err(|_| PipeError::Timeout)??;
        let first = MpFrame::decode(&first_raw)
            .map_err(|e| PipeError::Io(format!("invalid attach: {e}")))?;

        let (sid, peer_rx_seq) = match first {
            MpFrame::Attach { session_id, last_rx_seq, .. } => (session_id, last_rx_seq),
            other => {
                let _ = pipe
                    .send(Bytes::from(
                        MpFrame::AttachReject { reason: "expected_attach".into() }.encode(),
                    ))
                    .await;
                return Err(PipeError::Io(format!("expected MP_ATTACH, got {other:?}")));
            }
        };

        // 先在锁外检查空闲超时的候选条目，避免持注册表锁嵌套 await 每个 session 的 active 锁
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let ttl_ms = self.idle_ttl.as_millis() as u64;
        let candidates: Vec<(SessionId, MultipathSession)> = {
            let map = self.inner.lock().await;
            map.iter()
                .filter(|(k, v)| **k != sid && now_ms.saturating_sub(v.session.last_activity_ms()) >= ttl_ms)
                .map(|(k, v)| (*k, v.session.clone()))
                .collect()
        };
        let mut stale_ids = Vec::new();
        for (k, s) in candidates {
            if now_ms.saturating_sub(s.last_activity_ms()) >= ttl_ms && !s.has_live_pipe().await {
                stale_ids.push(k);
            }
        }

        let (session, is_new) = {
            let mut map = self.inner.lock().await;
            for k in stale_ids {
                if let Some(entry) = map.get(&k) {
                    if now_ms.saturating_sub(entry.session.last_activity_ms()) >= ttl_ms {
                        map.remove(&k);
                    }
                }
            }
            if let Some(entry) = map.get(&sid) {
                (entry.session.clone(), false)
            } else {
                if map.len() >= MAX_REGISTRY_SESSIONS {
                    let _ = pipe
                        .send(Bytes::from(
                            MpFrame::AttachReject { reason: "registry_full".into() }.encode(),
                        ))
                        .await;
                    pipe.close().await;
                    return Err(PipeError::Rejected("registry_full".into()));
                }
                let s = MultipathSession::with_id(sid, DEFAULT_REPLAY_BUFFER_BYTES);
                map.insert(sid, RegistryEntry { session: s.clone() });
                (s, true)
            }
        };

        // 在 attach_lock 保护下原子发送 MP_ATTACH_OK、重放与安装服务端管道
        session.accept_server_pipe_after_attach(pipe, peer_rx_seq).await?;
        Ok((session, is_new))
    }

    /// 逻辑会话结束时立即从注册表移除，避免客户端在 TTL 内重连命中僵尸条目。
    pub async fn remove(&self, sid: &SessionId) {
        self.inner.lock().await.remove(sid);
    }

    pub async fn active_count(&self) -> usize {
        self.inner.lock().await.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{State, WebSocketUpgrade};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;

    use crate::racer::{MultipathRacer, RaceConfig};

    #[tokio::test]
    async fn real_tcp_ws_relay_to_direct_hot_migration_zero_loss() {
        let registry = MultipathRegistry::default();
        let (inbound_tx, mut inbound_rx) = tokio::sync::mpsc::channel::<Bytes>(64);

        #[derive(Clone)]
        struct TestSrv {
            reg: MultipathRegistry,
            tx: tokio::sync::mpsc::Sender<Bytes>,
        }

        async fn ws_handler(
            ws: WebSocketUpgrade,
            kind: PathKind,
            delay_ms: u64,
            st: TestSrv,
        ) -> impl IntoResponse {
            ws.on_upgrade(move |socket| async move {
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                let pipe = ServerAxumWsPipe::new(kind, socket);
                if let Ok((sess, is_new)) = st.reg.accept_pipe(pipe).await {
                    if is_new {
                        let tx = st.tx.clone();
                        tokio::spawn(async move {
                            while let Some(p) = sess.recv_payload().await {
                                let _ = tx.send(p).await;
                            }
                        });
                    }
                }
            })
        }

        let srv = TestSrv { reg: registry.clone(), tx: inbound_tx };
        let app = Router::new()
            .route(
                FAST_RELAY_PATH,
                get(|ws, State(s): State<TestSrv>| ws_handler(ws, PathKind::RelayFast, 0, s)),
            )
            .route(
                "/__looklook/mp",
                get(|ws, State(s): State<TestSrv>| ws_handler(ws, PathKind::DirectWss, 60, s)),
            )
            .with_state(srv);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = MultipathSession::new_random();
        let dialers: Vec<Arc<dyn PathDialer>> = vec![
            Arc::new(RelayFastDialer::new(format!("ws://{addr}"), None)),
            Arc::new(DirectWssDialer::new(format!("ws://{addr}/__looklook/mp"))),
        ];

        let racer = MultipathRacer::new(client.clone(), dialers, RaceConfig::default());
        let first = racer.on_network_changed("dev-test").await.unwrap();
        assert_eq!(first, PathKind::RelayFast);

        // 刚经 RelayFast 瞬通就立刻发消息
        client.send_payload(Bytes::from_static(b"instant-via-relay")).await.unwrap();
        assert_eq!(inbound_rx.recv().await.unwrap(), Bytes::from_static(b"instant-via-relay"));

        // 等待 DirectWss (60ms) 自动热升级接管
        tokio::time::sleep(Duration::from_millis(140)).await;
        assert_eq!(client.active_path().await, Some(PathKind::DirectWss));
        assert_eq!(client.snapshot().migrations, 1);

        // 热升级后继续发消息，同一逻辑会话无缝送达
        client.send_payload(Bytes::from_static(b"migrated-via-direct")).await.unwrap();
        assert_eq!(inbound_rx.recv().await.unwrap(), Bytes::from_static(b"migrated-via-direct"));
        assert_eq!(registry.active_count().await, 1);

        srv_task.abort();
    }
}

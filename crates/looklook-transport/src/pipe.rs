//! 物理通道抽象：抹平 RelayFast WSS、DirectMux (WSS/QUIC) 与双端原生 `libwebrtc` 的差异。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use looklook_protocol::multipath::PathKind;
use thiserror::Error;
use tokio::sync::{mpsc, Mutex};

#[derive(Debug, Error)]
pub enum PipeError {
    #[error("pipe closed")]
    Closed,
    #[error("pipe io error: {0}")]
    Io(String),
    #[error("attach rejected: {0}")]
    Rejected(String),
    #[error("timeout")]
    Timeout,
    #[error("replay buffer backpressure: {0}")]
    Backpressure(String),
}

/// 任意一条面向消息的双向二进制物理管道（对应一条 `LL-MP v1` 载体）。
#[async_trait]
pub trait PhysicalPipe: Send + Sync + 'static {
    fn kind(&self) -> PathKind;
    fn id(&self) -> u64;
    async fn send(&self, frame: Bytes) -> Result<(), PipeError>;
    async fn recv(&self) -> Result<Bytes, PipeError>;
    async fn close(&self);
    fn is_closed(&self) -> bool;
}

/// 供 Android Kotlin (`io.github.webrtc-sdk:android`) 与 iOS Swift (`WebRTC.xcframework`) 实现的极薄原生桥接。
/// 上层路由、多路径热切换、`LL-Mux v2`、本地网关全部留在 Rust，原生层只负责 ICE + DTLS + SCTP 字节管道。
#[async_trait]
pub trait WebRtcPipe: Send + Sync + 'static {
    /// 发起全新 WebRTC 连接（Trickle ICE + 预热凭据），返回就绪的 `m2` DataChannel 管道。
    async fn dial(&self, device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError>;
    /// 在已有 PeerConnection 上触发 ICE Restart（复用 DTLS/SCTP 省 2 RTT）。
    async fn ice_restart(&self, device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError>;
}

/// 内存双向管道（用于单元测试与本地回环仿真，支持人为注入丢包/断连）。
pub struct MemoryPipe {
    kind: PathKind,
    id: u64,
    tx: mpsc::Sender<Bytes>,
    rx: Mutex<mpsc::Receiver<Bytes>>,
    closed: AtomicBool,
    drop_outbound: AtomicBool,
}

impl MemoryPipe {
    pub fn pair(kind: PathKind, id_a: u64, id_b: u64) -> (Arc<Self>, Arc<Self>) {
        let (tx_a, rx_b) = mpsc::channel(256);
        let (tx_b, rx_a) = mpsc::channel(256);
        let a = Arc::new(Self {
            kind,
            id: id_a,
            tx: tx_a,
            rx: Mutex::new(rx_a),
            closed: AtomicBool::new(false),
            drop_outbound: AtomicBool::new(false),
        });
        let b = Arc::new(Self {
            kind,
            id: id_b,
            tx: tx_b,
            rx: Mutex::new(rx_b),
            closed: AtomicBool::new(false),
            drop_outbound: AtomicBool::new(false),
        });
        (a, b)
    }

    /// 模拟物理链路黑洞（发出去的包静默丢弃，用于验证 `MultipathSession` 重放缓冲）。
    pub fn set_drop_outbound(&self, drop: bool) {
        self.drop_outbound.store(drop, Ordering::Relaxed);
    }
}

#[async_trait]
impl PhysicalPipe for MemoryPipe {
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
        if self.drop_outbound.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.tx.send(frame).await.map_err(|_| PipeError::Closed)
    }

    async fn recv(&self) -> Result<Bytes, PipeError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PipeError::Closed);
        }
        let mut rx = self.rx.lock().await;
        rx.recv().await.ok_or(PipeError::Closed)
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

//! 多路径逻辑会话（`MultipathSession`）：
//!
//! - 向上层暴露永不断开的字节消息流（承载 `LL-Mux v2` 载体帧）；
//! - 向下支持任意物理管道（`RelayFast` / `DirectWss` / `DirectQuic` / `WebRtc`）的原子热迁移；
//! - 发送端维护有界重放缓冲（默认 2 MiB），热切换时按对端 `last_rx_seq` 精确重放未确认帧；
//! - 接收端按单调 `rx_seq` 严格去重保序（含乱序重组缓冲），双路径重叠帧零重复、零丢包；
//! - 内置延迟 ACK（100ms）与半开连接保活超时检测（15s 心跳 / 45s 断连）。

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use looklook_protocol::multipath::{
    MpFrame, PathKind, SessionId, DEFAULT_REPLAY_BUFFER_BYTES, MAX_MP_PAYLOAD_BYTES,
};
use rand::RngCore;
use serde::Serialize;
use tokio::sync::{mpsc, watch, Mutex, Notify};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::pipe::{PhysicalPipe, PipeError};

/// 任意路径切换后，给予 `Interactive` 流量优先插队的保护窗口。
pub const RECOVERY_BOOST_WINDOW: Duration = Duration::from_secs(2);
const DELAYED_ACK_INTERVAL: Duration = Duration::from_millis(100);
const KEEPALIVE_PING_INTERVAL: Duration = Duration::from_secs(15);
const IDLE_READ_TIMEOUT: Duration = Duration::from_secs(45);
const HANDSHAKE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REORDER_FRAMES: usize = 256;
const MAX_REORDER_BYTES: usize = 4 * 1024 * 1024;
const MAX_PENDING_INBOUND_FRAMES: usize = 256;
const MAX_PENDING_INBOUND_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPhase {
    Idle,
    Connecting,
    Online,
    Migrating,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSnapshot {
    pub session_id_hex: String,
    pub phase: SessionPhase,
    pub active_path: Option<PathKind>,
    pub tx_seq: u64,
    pub rx_seq: u64,
    pub peer_ack: u64,
    pub replay_queued_frames: usize,
    pub replay_queued_bytes: usize,
    pub migrations: u64,
    pub last_rtt_ms: Option<u64>,
    pub recovery_boost: bool,
}

struct ReplayEntry {
    seq: u64,
    payload: Bytes,
}

struct TxState {
    next_seq: u64,
    peer_ack: u64,
    replay: VecDeque<ReplayEntry>,
    replay_bytes: usize,
    max_replay_bytes: usize,
}

impl TxState {
    fn new(max_replay_bytes: usize) -> Self {
        Self {
            next_seq: 1,
            peer_ack: 0,
            replay: VecDeque::new(),
            replay_bytes: 0,
            max_replay_bytes,
        }
    }

    fn allocate_and_buffer(&mut self, payload: Bytes) -> Result<u64, PipeError> {
        let len = payload.len();
        if len > MAX_MP_PAYLOAD_BYTES || len > self.max_replay_bytes {
            return Err(PipeError::Io(format!(
                "payload size {len} exceeds frame/replay limit (max_payload={MAX_MP_PAYLOAD_BYTES}, max_replay={})",
                self.max_replay_bytes
            )));
        }
        if self.replay_bytes.saturating_add(len) > self.max_replay_bytes {
            return Err(PipeError::Backpressure(format!(
                "queued={} + {len} > {}",
                self.replay_bytes, self.max_replay_bytes
            )));
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.replay.push_back(ReplayEntry { seq, payload });
        self.replay_bytes += len;
        Ok(seq)
    }

    fn apply_ack(&mut self, ack: u64) -> bool {
        if ack <= self.peer_ack {
            return false;
        }
        self.peer_ack = ack;
        let mut freed = false;
        while let Some(front) = self.replay.front() {
            if front.seq <= ack {
                let removed = self.replay.pop_front().unwrap();
                self.replay_bytes -= removed.payload.len();
                freed = true;
            } else {
                break;
            }
        }
        freed
    }

    fn unacked_after(&self, peer_rx_seq: u64) -> Vec<(u64, Bytes)> {
        self.replay
            .iter()
            .filter(|e| e.seq > peer_rx_seq)
            .map(|e| (e.seq, e.payload.clone()))
            .collect()
    }
}

struct ReorderState {
    pending: BTreeMap<u64, Bytes>,
    bytes: usize,
}

impl ReorderState {
    fn new() -> Self {
        Self {
            pending: BTreeMap::new(),
            bytes: 0,
        }
    }

    /// 推入收到的帧，按连续序号返回 `(最新连续序号, Vec<(seq, payload)>)`。
    fn push_and_drain(&mut self, current_ordered: u64, seq: u64, payload: Bytes) -> (u64, Vec<(u64, Bytes)>) {
        if seq <= current_ordered {
            return (current_ordered, Vec::new());
        }
        let mut ready = Vec::new();
        let mut next_rx = current_ordered;
        if seq == next_rx + 1 {
            next_rx = seq;
            ready.push((seq, payload));
            while let Some(buf) = self.pending.remove(&(next_rx + 1)) {
                self.bytes = self.bytes.saturating_sub(buf.len());
                next_rx += 1;
                ready.push((next_rx, buf));
            }
        } else if !self.pending.contains_key(&seq)
            && self.pending.len() < MAX_REORDER_FRAMES
            && self.bytes.saturating_add(payload.len()) <= MAX_REORDER_BYTES
        {
            self.bytes += payload.len();
            self.pending.insert(seq, payload);
        }
        (next_rx, ready)
    }
}

struct ActivePipe {
    pipe: Arc<dyn PhysicalPipe>,
    reader_task: JoinHandle<()>,
}

/// 多路径逻辑会话句柄（线程安全，可 `Clone`）。
#[derive(Clone)]
pub struct MultipathSession {
    inner: Arc<Inner>,
}

struct Inner {
    session_id: SessionId,
    session_id_hex: String,
    tx: Mutex<TxState>,
    rx_seq: AtomicU64,
    rx_reorder: Mutex<ReorderState>,
    attach_lock: Mutex<()>,
    migrations: AtomicU64,
    last_rtt_ms: AtomicU64,
    has_rtt: AtomicU64,
    last_ping_ts: AtomicU64,
    last_pong_ts: AtomicU64,
    last_activity_ms: AtomicU64,
    boost_until: Mutex<Option<Instant>>,
    active: Mutex<Option<ActivePipe>>,
    inbound_tx: mpsc::Sender<Bytes>,
    inbound_rx: Mutex<mpsc::Receiver<Bytes>>,
    tx_ack_notify: Notify,
    state_tx: watch::Sender<SessionSnapshot>,
    state_rx: watch::Receiver<SessionSnapshot>,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl MultipathSession {
    pub fn new_random() -> Self {
        let mut sid = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut sid);
        Self::with_id(sid, DEFAULT_REPLAY_BUFFER_BYTES)
    }

    pub fn with_id(session_id: SessionId, max_replay_bytes: usize) -> Self {
        let (inbound_tx, inbound_rx) = mpsc::channel(512);
        let session_id_hex = hex_encode(&session_id);
        let initial = SessionSnapshot {
            session_id_hex: session_id_hex.clone(),
            phase: SessionPhase::Idle,
            active_path: None,
            tx_seq: 0,
            rx_seq: 0,
            peer_ack: 0,
            replay_queued_frames: 0,
            replay_queued_bytes: 0,
            migrations: 0,
            last_rtt_ms: None,
            recovery_boost: false,
        };
        let (state_tx, state_rx) = watch::channel(initial);
        Self {
            inner: Arc::new(Inner {
                session_id,
                session_id_hex,
                tx: Mutex::new(TxState::new(max_replay_bytes)),
                rx_seq: AtomicU64::new(0),
                rx_reorder: Mutex::new(ReorderState::new()),
                attach_lock: Mutex::new(()),
                migrations: AtomicU64::new(0),
                last_rtt_ms: AtomicU64::new(0),
                has_rtt: AtomicU64::new(0),
                last_ping_ts: AtomicU64::new(0),
                last_pong_ts: AtomicU64::new(0),
                last_activity_ms: AtomicU64::new(now_ms()),
                boost_until: Mutex::new(None),
                active: Mutex::new(None),
                inbound_tx,
                inbound_rx: Mutex::new(inbound_rx),
                tx_ack_notify: Notify::new(),
                state_tx,
                state_rx,
            }),
        }
    }

    pub fn session_id(&self) -> SessionId {
        self.inner.session_id
    }

    /// 返回当前权威连续接收序号（原子读取，不依赖 watch 快照滞后值）。
    pub fn rx_seq(&self) -> u64 {
        self.inner.rx_seq.load(Ordering::Acquire)
    }

    /// 返回最近一次活跃时间戳（毫秒，供服务端注册表判断真实空闲时间）。
    pub fn last_activity_ms(&self) -> u64 {
        self.inner.last_activity_ms.load(Ordering::Acquire)
    }

    /// 返回当前是否持有未关闭的活跃物理管道。
    pub async fn has_live_pipe(&self) -> bool {
        self.inner
            .active
            .lock()
            .await
            .as_ref()
            .is_some_and(|a| !a.pipe.is_closed())
    }

    pub fn subscribe_state(&self) -> watch::Receiver<SessionSnapshot> {
        self.inner.state_rx.clone()
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        self.inner.state_rx.borrow().clone()
    }

    pub async fn active_path(&self) -> Option<PathKind> {
        self.inner.active.lock().await.as_ref().map(|a| a.pipe.kind())
    }

    pub async fn in_recovery_boost(&self) -> bool {
        self.inner
            .boost_until
            .lock()
            .await
            .map(|until| Instant::now() < until)
            .unwrap_or(false)
    }

    /// 发起方（手机端）附着一条新的物理管道，执行 `MP_ATTACH` → 等待 `MP_ATTACH_OK` →
    /// 原子热切换写端并重放对端漏收帧，旧管道自动关闭。
    pub async fn attach_as_client(&self, pipe: Arc<dyn PhysicalPipe>) -> Result<(), PipeError> {
        self.attach_as_client_inner(pipe, false).await.map(|_| ())
    }

    /// 仅当新管道优先级严格高于当前存活管道时才执行热升级（防止并发竞速静默降级）。
    pub async fn attach_if_higher_priority(
        &self,
        pipe: Arc<dyn PhysicalPipe>,
    ) -> Result<bool, PipeError> {
        self.attach_as_client_inner(pipe, true).await
    }

    async fn attach_as_client_inner(
        &self,
        pipe: Arc<dyn PhysicalPipe>,
        only_if_higher_priority: bool,
    ) -> Result<bool, PipeError> {
        let _guard = self.inner.attach_lock.lock().await;
        if only_if_higher_priority {
            if let Some(cur) = self.inner.active.lock().await.as_ref() {
                if !cur.pipe.is_closed() && pipe.kind() <= cur.pipe.kind() {
                    pipe.close().await;
                    return Ok(false);
                }
            }
        }

        let local_rx = self.inner.rx_seq.load(Ordering::Acquire);
        let attach = MpFrame::Attach {
            session_id: self.inner.session_id,
            last_rx_seq: local_rx,
            path_kind: pipe.kind(),
            flags: 0,
        };
        Self::send_with_timeout(&pipe, Bytes::from(attach.encode())).await?;

        let reply_raw = tokio::time::timeout(HANDSHAKE_WRITE_TIMEOUT, pipe.recv())
            .await
            .map_err(|_| PipeError::Timeout)??;
        let reply = MpFrame::decode(&reply_raw)
            .map_err(|e| PipeError::Io(format!("invalid attach reply: {e}")))?;

        let peer_rx_seq = match reply {
            MpFrame::AttachOk { session_id, last_rx_seq, .. } => {
                if session_id != self.inner.session_id {
                    return Err(PipeError::Rejected("session_id_mismatch".into()));
                }
                last_rx_seq
            }
            MpFrame::AttachReject { reason } => return Err(PipeError::Rejected(reason)),
            other => return Err(PipeError::Io(format!("unexpected attach reply: {other:?}"))),
        };

        self.install_pipe_and_replay_locked(pipe, peer_rx_seq).await?;
        Ok(true)
    }

    async fn send_with_timeout(pipe: &Arc<dyn PhysicalPipe>, frame: Bytes) -> Result<(), PipeError> {
        tokio::time::timeout(HANDSHAKE_WRITE_TIMEOUT, pipe.send(frame))
            .await
            .map_err(|_| PipeError::Timeout)?
    }

    /// 当重放缓冲满触发 `PipeError::Backpressure` 时，等待对端 ACK 释放发送空间。
    pub async fn wait_for_tx_space(&self) {
        self.inner.tx_ack_notify.notified().await;
    }

    /// 接收方（电脑端）接受一条新物理管道，校验 `MP_ATTACH` → 回复 `MP_ATTACH_OK` →
    /// 原子热切换写端并重放对端漏收帧。
    pub async fn accept_as_server(&self, pipe: Arc<dyn PhysicalPipe>) -> Result<(), PipeError> {
        let first_raw = tokio::time::timeout(HANDSHAKE_WRITE_TIMEOUT, pipe.recv())
            .await
            .map_err(|_| PipeError::Timeout)??;
        let first = MpFrame::decode(&first_raw)
            .map_err(|e| PipeError::Io(format!("invalid attach frame: {e}")))?;

        let peer_rx_seq = match first {
            MpFrame::Attach { session_id, last_rx_seq, .. } => {
                if session_id != self.inner.session_id {
                    let rej = MpFrame::AttachReject { reason: "unknown_session".into() };
                    let _ = Self::send_with_timeout(&pipe, Bytes::from(rej.encode())).await;
                    return Err(PipeError::Rejected("unknown_session".into()));
                }
                last_rx_seq
            }
            other => return Err(PipeError::Io(format!("expected MP_ATTACH, got {other:?}"))),
        };

        let _guard = self.inner.attach_lock.lock().await;
        let local_rx = self.inner.rx_seq.load(Ordering::Acquire);
        let ok = MpFrame::AttachOk {
            session_id: self.inner.session_id,
            last_rx_seq: local_rx,
            replay_from: peer_rx_seq.saturating_add(1),
        };
        Self::send_with_timeout(&pipe, Bytes::from(ok.encode())).await?;

        self.install_pipe_and_replay_locked(pipe, peer_rx_seq).await
    }

    /// 在 `attach_lock` 保护下原子发送 `MP_ATTACH_OK`、重放未确认帧并安装服务端管道。
    pub(crate) async fn accept_server_pipe_after_attach(
        &self,
        pipe: Arc<dyn PhysicalPipe>,
        peer_rx_seq: u64,
    ) -> Result<(), PipeError> {
        let _guard = self.inner.attach_lock.lock().await;
        // 若当前已有未关闭的严格更高优先级管道，拒绝迟到的低优附着以防降级
        if let Some(cur) = self.inner.active.lock().await.as_ref() {
            if !cur.pipe.is_closed() && pipe.kind() < cur.pipe.kind() {
                let rej = MpFrame::AttachReject { reason: "higher_priority_active".into() };
                let _ = Self::send_with_timeout(&pipe, Bytes::from(rej.encode())).await;
                pipe.close().await;
                return Err(PipeError::Rejected("higher_priority_active".into()));
            }
        }
        let local_rx = self.inner.rx_seq.load(Ordering::Acquire);
        let ok = MpFrame::AttachOk {
            session_id: self.inner.session_id,
            last_rx_seq: local_rx,
            replay_from: peer_rx_seq.saturating_add(1),
        };
        Self::send_with_timeout(&pipe, Bytes::from(ok.encode())).await?;
        self.install_pipe_and_replay_locked(pipe, peer_rx_seq).await
    }

    async fn install_pipe_and_replay_locked(
        &self,
        pipe: Arc<dyn PhysicalPipe>,
        peer_rx_seq: u64,
    ) -> Result<(), PipeError> {
        // 先读取待重放帧，并提前启动新管道的 read_loop 避免双向重放时 AB-BA 死锁
        let to_replay = {
            let tx = self.inner.tx.lock().await;
            tx.unacked_after(peer_rx_seq)
        };

        let session_clone = self.clone();
        let pipe_for_reader = Arc::clone(&pipe);
        let reader_task = tokio::spawn(async move {
            session_clone.read_loop(pipe_for_reader).await;
        });

        let ack_now = self.inner.rx_seq.load(Ordering::Acquire);
        for (seq, payload) in to_replay {
            let wire = Bytes::from(MpFrame::encode_data(seq, ack_now, &payload));
            if let Err(e) = Self::send_with_timeout(&pipe, wire).await {
                reader_task.abort();
                pipe.close().await;
                return Err(e);
            }
        }

        let freed = {
            let mut tx = self.inner.tx.lock().await;
            tx.apply_ack(peer_rx_seq)
        };
        if freed {
            self.inner.tx_ack_notify.notify_waiters();
        }

        let old = {
            let mut active = self.inner.active.lock().await;
            active.replace(ActivePipe { pipe, reader_task })
        };

        if let Some(prev) = old {
            self.inner.migrations.fetch_add(1, Ordering::Relaxed);
            prev.reader_task.abort();
            prev.pipe.close().await;
        }

        *self.inner.boost_until.lock().await = Some(Instant::now() + RECOVERY_BOOST_WINDOW);
        self.publish_snapshot(SessionPhase::Online).await;
        Ok(())
    }

    /// 向上层提供的逻辑发送接口：即使此刻正在切换物理管道，消息也会进入重放缓冲并在附着后自动送达。
    pub async fn send_payload(&self, payload: Bytes) -> Result<u64, PipeError> {
        let seq = {
            let mut tx = self.inner.tx.lock().await;
            tx.allocate_and_buffer(payload.clone())?
        };
        let ack = self.inner.rx_seq.load(Ordering::Acquire);
        let wire = Bytes::from(MpFrame::encode_data(seq, ack, &payload));

        let maybe_pipe = self.inner.active.lock().await.as_ref().map(|a| Arc::clone(&a.pipe));
        let mut send_ok = false;
        if let Some(pipe) = maybe_pipe {
            if let Err(e) = pipe.send(wire).await {
                debug!("active pipe {} send failed ({e}), buffered seq={seq} for replay", pipe.id());
            } else {
                send_ok = true;
                self.inner.last_activity_ms.store(now_ms(), Ordering::Release);
            }
        }
        if !send_ok {
            self.publish_snapshot(SessionPhase::Migrating).await;
        } else if self.inner.state_tx.borrow().phase != SessionPhase::Online {
            self.publish_snapshot(SessionPhase::Online).await;
        }
        Ok(seq)
    }

    /// 向上层提供的逻辑接收接口：严格保序、自动去重。
    pub async fn recv_payload(&self) -> Option<Bytes> {
        let mut rx = self.inner.inbound_rx.lock().await;
        rx.recv().await
    }

    /// 主动在当前物理管道发一次 `MP_PING` 探活（按 `ts_ms` 精确关联），超时返回 `false`。
    pub async fn ping(&self, timeout: Duration) -> bool {
        let maybe_pipe = self.inner.active.lock().await.as_ref().map(|a| Arc::clone(&a.pipe));
        let Some(pipe) = maybe_pipe else {
            return false;
        };
        let mut sent_at = now_ms().max(1);
        let prev = self.inner.last_ping_ts.load(Ordering::Acquire);
        if sent_at <= prev {
            sent_at = prev.saturating_add(1);
        }
        self.inner.last_ping_ts.store(sent_at, Ordering::Release);

        if pipe.send(Bytes::from(MpFrame::Ping { ts_ms: sent_at }.encode())).await.is_err() {
            return false;
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.inner.last_pong_ts.load(Ordering::Acquire) >= sent_at {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    async fn read_loop(&self, pipe: Arc<dyn PhysicalPipe>) {
        let mut unacked_rx: u32 = 0;
        let mut last_rx_at = Instant::now();
        // ordered_rx 跟踪当前管道已连续重组的最高序号；self.inner.rx_seq 仅在帧实际投递至 inbound_tx 后推进，
        // 确保断线/热迁移销毁未投递的 pending_inbound 时，对端可按 rx_seq 精确重放，零丢帧。
        let mut ordered_rx = self.inner.rx_seq.load(Ordering::Acquire);
        let mut pending_inbound: VecDeque<(u64, Bytes)> = VecDeque::new();
        let mut pending_inbound_bytes: usize = 0;
        let mut ack_tick = tokio::time::interval(DELAYED_ACK_INTERVAL);
        ack_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ping_tick = tokio::time::interval(KEEPALIVE_PING_INTERVAL);
        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // 消耗首次立即触发的 tick
        ack_tick.tick().await;
        ping_tick.tick().await;

        loop {
            let can_recv = pending_inbound.len() < MAX_PENDING_INBOUND_FRAMES
                && pending_inbound_bytes < MAX_PENDING_INBOUND_BYTES;
            tokio::select! {
                // 非阻塞向应用层投递已重组帧，防止背压饿死心跳/ACK
                permit_res = self.inner.inbound_tx.reserve(), if !pending_inbound.is_empty() => {
                    match permit_res {
                        Ok(permit) => {
                            if let Some((seq, item)) = pending_inbound.pop_front() {
                                pending_inbound_bytes = pending_inbound_bytes.saturating_sub(item.len());
                                permit.send(item);
                                self.inner.rx_seq.fetch_max(seq, Ordering::Release);
                                unacked_rx += 1;
                                if unacked_rx >= 8 {
                                    unacked_rx = 0;
                                    let ack_now = self.inner.rx_seq.load(Ordering::Acquire);
                                    let _ = Self::send_with_timeout(&pipe, Bytes::from(MpFrame::Ack { ack: ack_now }.encode())).await;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                recv_res = pipe.recv(), if can_recv => {
                    let raw = match recv_res {
                        Ok(b) => b,
                        Err(_) => break,
                    };
                    last_rx_at = Instant::now();
                    self.inner.last_activity_ms.store(now_ms(), Ordering::Release);
                    let frame = match MpFrame::decode(&raw) {
                        Ok(f) => f,
                        Err(e) => {
                            warn!("pipe {} decode error: {e}", pipe.id());
                            continue;
                        }
                    };
                    match frame {
                        MpFrame::Data { seq, ack, payload } => {
                            let freed = {
                                let mut tx = self.inner.tx.lock().await;
                                tx.apply_ack(ack)
                            };
                            if freed {
                                self.inner.tx_ack_notify.notify_waiters();
                            }
                            let ready = {
                                let mut reorder = self.inner.rx_reorder.lock().await;
                                let (next_ordered, ready) = reorder.push_and_drain(ordered_rx, seq, Bytes::from(payload));
                                ordered_rx = next_ordered;
                                ready
                            };
                            if ready.is_empty() {
                                continue;
                            }
                            for (item_seq, item) in ready {
                                if pending_inbound.is_empty() {
                                    match self.inner.inbound_tx.try_send(item) {
                                        Ok(()) => {
                                            self.inner.rx_seq.fetch_max(item_seq, Ordering::Release);
                                            unacked_rx += 1;
                                        }
                                        Err(mpsc::error::TrySendError::Full(buf)) => {
                                            pending_inbound_bytes = pending_inbound_bytes.saturating_add(buf.len());
                                            pending_inbound.push_back((item_seq, buf));
                                        }
                                        Err(mpsc::error::TrySendError::Closed(_)) => {
                                            self.clear_if_active_pipe(pipe.id()).await;
                                            return;
                                        }
                                    }
                                } else {
                                    pending_inbound_bytes = pending_inbound_bytes.saturating_add(item.len());
                                    pending_inbound.push_back((item_seq, item));
                                }
                            }
                            if unacked_rx >= 8 {
                                unacked_rx = 0;
                                let ack_now = self.inner.rx_seq.load(Ordering::Acquire);
                                let _ = Self::send_with_timeout(&pipe, Bytes::from(MpFrame::Ack { ack: ack_now }.encode())).await;
                            }
                            self.publish_snapshot(SessionPhase::Online).await;
                        }
                        MpFrame::Ack { ack } => {
                            let freed = {
                                let mut tx = self.inner.tx.lock().await;
                                tx.apply_ack(ack)
                            };
                            if freed {
                                self.inner.tx_ack_notify.notify_waiters();
                            }
                            self.publish_snapshot(SessionPhase::Online).await;
                        }
                        MpFrame::Ping { ts_ms } => {
                            let _ = Self::send_with_timeout(&pipe, Bytes::from(MpFrame::Pong { ts_ms }.encode())).await;
                        }
                        MpFrame::Pong { ts_ms } => {
                            let rtt = now_ms().saturating_sub(ts_ms);
                            self.inner.last_rtt_ms.store(rtt, Ordering::Release);
                            self.inner.last_pong_ts.fetch_max(ts_ms, Ordering::Release);
                            self.inner.has_rtt.fetch_add(1, Ordering::Release);
                            self.publish_snapshot(SessionPhase::Online).await;
                        }
                        MpFrame::Attach { .. } | MpFrame::AttachOk { .. } | MpFrame::AttachReject { .. } => {}
                    }
                }
                _ = ack_tick.tick(), if unacked_rx > 0 => {
                    unacked_rx = 0;
                    let ack_now = self.inner.rx_seq.load(Ordering::Acquire);
                    if Self::send_with_timeout(&pipe, Bytes::from(MpFrame::Ack { ack: ack_now }.encode())).await.is_err() {
                        break;
                    }
                }
                _ = ping_tick.tick() => {
                    if last_rx_at.elapsed() >= IDLE_READ_TIMEOUT {
                        warn!("pipe {} idle timeout ({IDLE_READ_TIMEOUT:?}), closing half-open pipe", pipe.id());
                        pipe.close().await;
                        break;
                    }
                    if last_rx_at.elapsed() >= KEEPALIVE_PING_INTERVAL {
                        let ts_ms = now_ms();
                        if Self::send_with_timeout(&pipe, Bytes::from(MpFrame::Ping { ts_ms }.encode())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
        self.clear_if_active_pipe(pipe.id()).await;
    }

    async fn clear_if_active_pipe(&self, pipe_id: u64) {
        let cleared = {
            let mut active = self.inner.active.lock().await;
            if active.as_ref().is_some_and(|a| a.pipe.id() == pipe_id) {
                active.take();
                true
            } else {
                false
            }
        };
        if cleared {
            self.publish_snapshot(SessionPhase::Connecting).await;
        }
    }

    async fn publish_snapshot(&self, phase: SessionPhase) {
        let active_path = self.inner.active.lock().await.as_ref().map(|a| a.pipe.kind());
        let (tx_seq, peer_ack, replay_frames, replay_bytes) = {
            let tx = self.inner.tx.lock().await;
            (
                tx.next_seq.saturating_sub(1),
                tx.peer_ack,
                tx.replay.len(),
                tx.replay_bytes,
            )
        };
        let rtt = if self.inner.has_rtt.load(Ordering::Acquire) > 0 {
            Some(self.inner.last_rtt_ms.load(Ordering::Acquire))
        } else {
            None
        };
        let boost = self.in_recovery_boost().await;
        let snap = SessionSnapshot {
            session_id_hex: self.inner.session_id_hex.clone(),
            phase: if active_path.is_some() { phase } else { SessionPhase::Connecting },
            active_path,
            tx_seq,
            rx_seq: self.inner.rx_seq.load(Ordering::Acquire),
            peer_ack,
            replay_queued_frames: replay_frames,
            replay_queued_bytes: replay_bytes,
            migrations: self.inner.migrations.load(Ordering::Relaxed),
            last_rtt_ms: rtt,
            recovery_boost: boost,
        };
        let _ = self.inner.state_tx.send(snap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::MemoryPipe;

    #[tokio::test]
    async fn hot_swap_relay_to_webrtc_with_packet_loss_replays_zero_loss_zero_dup() {
        let client = MultipathSession::new_random();
        let server = MultipathSession::with_id(client.session_id(), DEFAULT_REPLAY_BUFFER_BYTES);

        // 1. 先经 RelayFast 建立连接
        let (c_relay, s_relay) = MemoryPipe::pair(PathKind::RelayFast, 1, 2);
        let (r1, r2) = tokio::join!(
            client.attach_as_client(Arc::clone(&c_relay) as Arc<dyn PhysicalPipe>),
            server.accept_as_server(Arc::clone(&s_relay) as Arc<dyn PhysicalPipe>),
        );
        r1.unwrap();
        r2.unwrap();
        assert_eq!(client.active_path().await, Some(PathKind::RelayFast));

        // 2. 正常发 2 帧并确认收到
        client.send_payload(Bytes::from_static(b"msg-1")).await.unwrap();
        client.send_payload(Bytes::from_static(b"msg-2")).await.unwrap();
        assert_eq!(server.recv_payload().await.unwrap(), Bytes::from_static(b"msg-1"));
        assert_eq!(server.recv_payload().await.unwrap(), Bytes::from_static(b"msg-2"));

        // 3. 模拟 Relay 突然黑洞（模拟 Wi-Fi 断流），期间客户端继续发 2 帧
        c_relay.close().await;
        client.send_payload(Bytes::from_static(b"msg-3-during-cut")).await.unwrap();
        client.send_payload(Bytes::from_static(b"msg-4-during-cut")).await.unwrap();

        // 4. 新通路 WebRtc 附着热迁移，自动按服务端 last_rx_seq=2 重放第 3、4 帧
        let (c_rtc, s_rtc) = MemoryPipe::pair(PathKind::WebRtc, 3, 4);
        let (r3, r4) = tokio::join!(
            client.attach_as_client(Arc::clone(&c_rtc) as Arc<dyn PhysicalPipe>),
            server.accept_as_server(Arc::clone(&s_rtc) as Arc<dyn PhysicalPipe>),
        );
        r3.unwrap();
        r4.unwrap();
        assert_eq!(client.active_path().await, Some(PathKind::WebRtc));
        assert_eq!(client.snapshot().migrations, 1);

        // 5. 服务端按顺序收到 msg-3、msg-4，零丢包、零重复
        assert_eq!(server.recv_payload().await.unwrap(), Bytes::from_static(b"msg-3-during-cut"));
        assert_eq!(server.recv_payload().await.unwrap(), Bytes::from_static(b"msg-4-during-cut"));
    }

    #[tokio::test]
    async fn out_of_order_frames_are_buffered_and_delivered_in_order() {
        let mut reorder = ReorderState::new();
        let (rx1, out1) = reorder.push_and_drain(0, 1, Bytes::from_static(b"a"));
        assert_eq!(rx1, 1);
        assert_eq!(out1, vec![(1, Bytes::from_static(b"a"))]);

        // seq=3 先到，不应跳过 seq=2
        let (rx2, out2) = reorder.push_and_drain(rx1, 3, Bytes::from_static(b"c"));
        assert_eq!(rx2, 1);
        assert!(out2.is_empty());

        // seq=2 随后到达，应一次性按序交付 b、c 并推进 rx_seq=3
        let (rx3, out3) = reorder.push_and_drain(rx2, 2, Bytes::from_static(b"b"));
        assert_eq!(rx3, 3);
        assert_eq!(out3, vec![(2, Bytes::from_static(b"b")), (3, Bytes::from_static(b"c"))]);
    }

    #[test]
    fn replay_buffer_full_returns_backpressure_without_advancing_seq() {
        let mut tx = TxState::new(16);
        assert_eq!(tx.allocate_and_buffer(Bytes::from_static(b"1234567890")).unwrap(), 1);
        let err = tx.allocate_and_buffer(Bytes::from_static(b"1234567890")).unwrap_err();
        assert!(matches!(err, PipeError::Backpressure(_)));
        // 触发背压后 next_seq 不可递增，ACK 释放后可继续连续编号
        assert!(tx.apply_ack(1));
        assert_eq!(tx.allocate_and_buffer(Bytes::from_static(b"1234567890")).unwrap(), 2);
    }

    #[tokio::test]
    async fn delayed_ack_flushes_fewer_than_eight_frames() {
        let client = MultipathSession::new_random();
        let server = MultipathSession::with_id(client.session_id(), DEFAULT_REPLAY_BUFFER_BYTES);
        let (c_pipe, s_pipe) = MemoryPipe::pair(PathKind::DirectWss, 10, 11);
        let (r1, r2) = tokio::join!(
            client.attach_as_client(Arc::clone(&c_pipe) as Arc<dyn PhysicalPipe>),
            server.accept_as_server(Arc::clone(&s_pipe) as Arc<dyn PhysicalPipe>),
        );
        r1.unwrap();
        r2.unwrap();

        client.send_payload(Bytes::from_static(b"single-frame")).await.unwrap();
        assert_eq!(server.recv_payload().await.unwrap(), Bytes::from_static(b"single-frame"));

        // 等待 100ms 延迟 ACK 触发
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(client.snapshot().peer_ack, 1);
        assert_eq!(client.snapshot().replay_queued_frames, 0);
    }

    #[tokio::test]
    async fn reject_payload_larger_than_replay_buffer() {
        let client = MultipathSession::with_id([7u8; 16], 16);
        let err = client.send_payload(Bytes::from(vec![0u8; 32])).await;
        assert!(err.is_err());
    }
}

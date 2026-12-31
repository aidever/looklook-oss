//! LL-Mux v2 会话引擎（docs/TRANSPORT_DESIGN_2026-12-09.md §2）：在一条“载体”（WebSocket，或一条有序可靠的 DataChannel `m2`）
//! 上跑多条通道，每条通道对上层就是一个 [`Channel`]，帧格式与 DataChannel 完全相同，所以 `bridge`、`outbound` 不用分两套。
//!
//! - **载体消息**：`[op: u8][通道 id: u32 大端][内容]`，op 见 `looklook_protocol::direct::MUX_*`；
//! - **兼容 v1**：连上后双方先各发一条 `HELLO`（通道 0；旧实现忽略不认识的 op）。收到对方 `HELLO` 之前按 v1：
//!   不发 `CREDIT` / `CANCEL`、`OPEN` 的内容是纯通道名、发送不受额度限制；
//! - **流控**：每条通道每个方向 [`WIN`] 字节额度，对方把数据交给应用层后用 `CREDIT` 补；额度用完时 [`Channel::congested`] 为真，
//!   补回来时发 [`DcEvent::Low`]（与 DataChannel 的高低水位用法相同）。收方给每条通道、整个会话设硬上限，超了就中止那条通道，
//!   宁可失败也不把内存吃满；
//! - **优先级**：写端先发控制消息，数据按 [`Prio`] 严格优先，`Bulk` 与其他档 1:4 交替，大文件不饿死也不抢占；
//! - **关闭**：释放 [`Channel`] 在它已排队的数据后面发 `CLOSE`；收方丢掉通道，上层看到通道结束（请求随之取消）。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{bail, Result};
use futures_util::{SinkExt, StreamExt};
use looklook_protocol::direct::{MUX_CANCEL, MUX_CLOSE, MUX_CREDIT, MUX_HELLO, MUX_MSG, MUX_OPEN};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use super::peer::{Channel, DcEvent};

/// 旧端默认单流额度（向后兼容：收到对端 HELLO 前或对端未声明大窗口时按此额度）。
pub const LEGACY_WIN: usize = 256 * 1024;
/// 每条通道每个方向的默认窗口额度（8 MiB，经 HELLO `win` 协商，消除高带宽高 RTT 下的 BDP 瓶颈）。
pub const WIN: usize = 8 * 1024 * 1024;
/// 一个会话最多同时开着的通道。
pub const MAX_STREAMS: usize = 512;
/// 收方单条通道积压（收到、上层还没取走）的硬上限：额度之外还要容得下一条不看额度一次发完的大 WebSocket 消息。
pub const STREAM_HARD: usize = 32 << 20;
/// 收方整个会话积压的硬上限。
pub const SESSION_HARD: usize = 64 << 20;
/// 写队列超过这么多字节时各通道都算拥塞，降到 [`CONN_LOW`] 以下再通知继续。
const CONN_HIGH: usize = 16 << 20;
const CONN_LOW: usize = 4 << 20;
/// 每发这么多个非 bulk 数据帧，至少轮到一次 bulk。
const BULK_EVERY: u32 = 4;
/// WebSocket 载体空闲时发 Ping，免得中间的代理断开。
const PING: Duration = Duration::from_secs(25);

/// 通道优先级（§2.4）。数字越小越先发。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Prio {
    /// 用户操作
    Interactive = 0,
    /// 当前页面的数据、订阅
    #[default]
    View = 1,
    /// 后台刷新
    Background = 2,
    /// 大文件
    Bulk = 3,
}

impl Prio {
    pub fn from_u8(n: u8) -> Self {
        match n {
            0 => Prio::Interactive,
            2 => Prio::Background,
            3 => Prio::Bulk,
            _ => Prio::View,
        }
    }

    /// 请求头 `X-LL-Prio` 的写法。
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim() {
            "interactive" | "0" => Prio::Interactive,
            "view" | "1" => Prio::View,
            "background" | "2" => Prio::Background,
            "bulk" | "3" => Prio::Bulk,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Prio::Interactive => "interactive",
            Prio::View => "view",
            Prio::Background => "background",
            Prio::Bulk => "bulk",
        }
    }
}

/// 打开通道时带的信息。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenMeta {
    pub label: String,
    pub prio: Prio,
    /// 处理方等响应头的期限（没有就是不限，订阅、终端）。
    pub deadline: Option<Duration>,
}

impl OpenMeta {
    pub fn new(label: &str, prio: Prio, deadline: Option<Duration>) -> Self {
        Self { label: label.to_string(), prio, deadline }
    }

    fn encode(&self, v2: bool) -> Vec<u8> {
        if !v2 {
            return self.label.as_bytes().to_vec();
        }
        let mut v = json!({ "l": self.label, "p": self.prio as u8 });
        if let Some(d) = self.deadline {
            v["d"] = json!(d.as_millis() as u64);
        }
        serde_json::to_vec(&v).expect("json")
    }

    /// v1 是纯通道名；v2 是 JSON（通道名不会以 `{` 开头）。
    fn decode(b: &[u8]) -> Self {
        if b.first() == Some(&b'{') {
            if let Ok(v) = serde_json::from_slice::<Value>(b) {
                return Self {
                    label: v.get("l").and_then(Value::as_str).unwrap_or("").to_string(),
                    prio: Prio::from_u8(v.get("p").and_then(Value::as_u64).unwrap_or(1).min(3) as u8),
                    deadline: v.get("d").and_then(Value::as_u64).filter(|d| *d > 0).map(Duration::from_millis),
                };
            }
        }
        Self { label: String::from_utf8_lossy(b).into_owned(), ..Self::default() }
    }
}

/// 收方积压与发方额度（一条通道一个，[`Channel`] 与会话共用）。也给 v1 的 DataChannel 用来限积压（`session` 为空）。
pub struct Credit {
    id: u32,
    session: Weak<Inner>,
    /// 还能发多少字节（对方给的额度）；只有对方是 v2 时才看。
    send_avail: AtomicI64,
    /// 收到了、上层还没取走的字节。
    queued: AtomicUsize,
    /// 上层取走、还没用 `CREDIT` 还给对方的字节。
    consumed: AtomicUsize,
    /// 积压超过硬上限被中止了。
    dead: AtomicBool,
}

impl Credit {
    /// v1 DataChannel 用的：只记积压。
    pub fn standalone() -> Arc<Self> {
        Arc::new(Self::new(0, Weak::new(), LEGACY_WIN))
    }

    fn new(id: u32, session: Weak<Inner>, initial_win: usize) -> Self {
        Self { id, session, send_avail: AtomicI64::new(initial_win as i64), queued: AtomicUsize::new(0), consumed: AtomicUsize::new(0), dead: AtomicBool::new(false) }
    }

    /// 收到 `n` 字节；超过硬上限返回 false（调用方中止通道）。
    pub fn received(&self, n: usize) -> bool {
        let q = self.queued.fetch_add(n, Ordering::Relaxed) + n;
        if q > STREAM_HARD {
            self.dead.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Relaxed)
    }

    /// 上层取走了 `n` 字节：攒够补发步长就还给对方。
    pub fn consumed(&self, n: usize) {
        sat_sub(&self.queued, n);
        let Some(s) = self.session.upgrade() else { return };
        sat_sub(&s.queued_total, n);
        let step = s.credit_step();
        let c = self.consumed.fetch_add(n, Ordering::Relaxed) + n;
        if c >= step && s.v2() {
            let give = self.consumed.swap(0, Ordering::Relaxed);
            if give > 0 && s.streams_has(self.id) {
                s.push_ctl(frame(MUX_CREDIT, self.id, &(give.min(u32::MAX as usize) as u32).to_be_bytes()));
            }
        }
    }
}

/// 一条通道的发送端（[`Channel`] 持有）。释放时在已排队的数据后面发 `CLOSE`。
pub struct StreamSink {
    id: u32,
    prio: Prio,
    inner: Arc<Inner>,
    credit: Arc<Credit>,
}

impl StreamSink {
    pub fn send(&mut self, msg: &[u8]) -> Result<()> {
        if self.inner.closed.is_cancelled() {
            bail!("连接已断开");
        }
        if !self.inner.streams_has(self.id) {
            bail!("通道已关闭");
        }
        self.credit.send_avail.fetch_sub(msg.len() as i64, Ordering::Relaxed);
        self.inner.push_data(self.prio, frame(MUX_MSG, self.id, msg), msg.len());
        Ok(())
    }

    /// 对方是 v2 且额度用完，或者整条连接写队列太长（Interactive/View 预留 2 MiB 余量，避免 Bulk 打满连坐交互流）。
    pub fn congested(&self) -> bool {
        let conn_limit = if self.prio <= Prio::View { CONN_HIGH + (2 << 20) } else { CONN_HIGH };
        (self.inner.v2() && self.credit.send_avail.load(Ordering::Relaxed) <= 0) || self.inner.pending.load(Ordering::Relaxed) > conn_limit
    }

    /// 中止：不等已排队的数据，告诉对方原因。
    pub fn cancel(&mut self, why: &str) {
        if self.inner.remove(self.id).is_some() {
            self.inner.push_ctl(if self.inner.v2() { frame(MUX_CANCEL, self.id, why.as_bytes()) } else { frame(MUX_CLOSE, self.id, &[]) });
        }
    }
}

impl Drop for StreamSink {
    fn drop(&mut self) {
        if self.inner.remove(self.id).is_some() {
            // 跟在这条通道已排队的数据后面
            self.inner.push_data(self.prio, frame(MUX_CLOSE, self.id, &[]), 0);
        }
    }
}

struct Stream {
    tx: mpsc::UnboundedSender<DcEvent>,
    credit: Arc<Credit>,
}

#[derive(Default)]
struct Queues {
    ctl: VecDeque<Vec<u8>>,
    data: [VecDeque<(Vec<u8>, usize)>; 4],
    /// 连续发了多少个非 bulk 数据帧
    since_bulk: u32,
}

impl Queues {
    fn pop(&mut self) -> Option<(Vec<u8>, usize)> {
        if let Some(c) = self.ctl.pop_front() {
            return Some((c, 0));
        }
        let bulk_due = self.since_bulk >= BULK_EVERY && !self.data[3].is_empty();
        if !bulk_due {
            for q in &mut self.data[..3] {
                if let Some(x) = q.pop_front() {
                    self.since_bulk += 1;
                    return Some(x);
                }
            }
        }
        let x = self.data[3].pop_front()?;
        self.since_bulk = 0;
        Some(x)
    }
}

/// 会话里各方共用的状态。
pub struct Inner {
    streams: Mutex<HashMap<u32, Stream>>,
    q: Mutex<Queues>,
    notify: Notify,
    /// 写队列里的数据字节数
    pending: AtomicUsize,
    /// 各通道积压之和
    queued_total: AtomicUsize,
    /// 对方发过 HELLO（是 v2）
    peer_v2: AtomicBool,
    /// 已处理过首条 HELLO（严格一次性协商，防止重复 HELLO 无限增发窗口或逆向降窗）
    hello_received: AtomicBool,
    /// 与对端协商后的单流窗口（收到对端 HELLO 前按 LEGACY_WIN 兜底）
    peer_win: AtomicUsize,
    /// 收到对方 HELLO 时叫醒 [`Session::ready`]
    hello: Notify,
    next_id: AtomicU32,
    pub closed: CancellationToken,
    /// 对方开的通道交给谁；`None` 表示不接受（发起方）
    accept: Option<mpsc::UnboundedSender<Channel>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 减到 0 为止（并发的记账先后不一，不能下溢）。
fn sat_sub(a: &AtomicUsize, n: usize) {
    let mut cur = a.load(Ordering::Relaxed);
    while let Err(x) = a.compare_exchange_weak(cur, cur.saturating_sub(n), Ordering::Relaxed, Ordering::Relaxed) {
        cur = x;
    }
}

pub fn frame(op: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 5);
    f.push(op);
    f.extend_from_slice(&id.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

impl Inner {
    fn v2(&self) -> bool {
        self.peer_v2.load(Ordering::Relaxed)
    }

    fn effective_win(&self) -> usize {
        self.peer_win.load(Ordering::Relaxed).clamp(LEGACY_WIN, WIN)
    }

    fn credit_step(&self) -> usize {
        (self.effective_win() / 8).clamp(LEGACY_WIN / 2, 1024 * 1024)
    }

    fn streams_has(&self, id: u32) -> bool {
        lock(&self.streams).contains_key(&id)
    }

    fn remove(&self, id: u32) -> Option<Stream> {
        let s = lock(&self.streams).remove(&id)?;
        let q = s.credit.queued.swap(0, Ordering::Relaxed);
        sat_sub(&self.queued_total, q);
        Some(s)
    }

    fn push_ctl(&self, f: Vec<u8>) {
        const MAX_CTL_QUEUE: usize = 4096;
        let mut q = lock(&self.q);
        if q.ctl.len() >= MAX_CTL_QUEUE {
            // 防止对端恶意刷无效控制帧且不读回包导致队列无限膨胀
            return;
        }
        q.ctl.push_back(f);
        drop(q);
        self.notify.notify_one();
    }

    fn push_data(&self, prio: Prio, f: Vec<u8>, n: usize) {
        self.pending.fetch_add(n, Ordering::Relaxed);
        lock(&self.q).data[prio as usize].push_back((f, n));
        self.notify.notify_one();
    }

    /// 写端取下一条；`n` 是其中算进写队列的数据字节，写出去后调 [`Self::written`]。
    fn next_out(&self) -> Option<(Vec<u8>, usize)> {
        lock(&self.q).pop()
    }

    fn written(&self, n: usize) {
        if n == 0 {
            return;
        }
        let before = self.pending.fetch_sub(n, Ordering::Relaxed);
        if before > CONN_LOW && before - n <= CONN_LOW {
            for s in lock(&self.streams).values() {
                let _ = s.tx.send(DcEvent::Low);
            }
        }
    }

    /// 等下一条要写的（会话关闭返回 None）。只有一个写端。
    async fn wait_out(&self) -> Option<(Vec<u8>, usize)> {
        loop {
            let n = self.notify.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if let Some(x) = self.next_out() {
                return Some(x);
            }
            tokio::select! {
                _ = n => {}
                _ = self.closed.cancelled() => return None,
            }
        }
    }

    fn hello(&self) -> Vec<u8> {
        frame(MUX_HELLO, 0, &serde_json::to_vec(&json!({ "v": 2, "win": WIN, "max": MAX_STREAMS })).expect("json"))
    }

    /// `local`：本机开的通道不用等对方确认，先放一个 `Open`（[`Channel::opened`] 直接返回）。
    fn new_stream(self: &Arc<Self>, id: u32, meta: &OpenMeta, local: bool) -> Channel {
        let (tx, rx) = mpsc::unbounded_channel();
        if local {
            let _ = tx.send(DcEvent::Open);
        }
        // 在 streams 锁内读取 effective_win 并插入，消除与 MUX_HELLO 并发时的 TOCTOU 窗口死锁
        let credit = {
            let mut streams = lock(&self.streams);
            let credit = Arc::new(Credit::new(id, Arc::downgrade(self), self.effective_win()));
            streams.insert(id, Stream { tx, credit: credit.clone() });
            credit
        };
        let sink = StreamSink { id, prio: meta.prio, inner: self.clone(), credit: credit.clone() };
        Channel::stream(sink, rx, credit, meta.clone())
    }

    /// 处理对方发来的一条载体消息。
    fn on_incoming(self: &Arc<Self>, b: &[u8]) {
        if b.len() < 5 {
            return;
        }
        let id = u32::from_be_bytes([b[1], b[2], b[3], b[4]]);
        let payload = &b[5..];
        match b[0] {
            MUX_HELLO => {
                // 在 streams 锁内一次性完成协商，避免与 new_stream 竞态及重复 HELLO 无限铸造额度
                let streams = lock(&self.streams);
                if self.hello_received.swap(true, Ordering::Relaxed) {
                    return;
                }
                let advertised = serde_json::from_slice::<Value>(payload)
                    .ok()
                    .and_then(|v| v.get("win")?.as_u64())
                    .map(|w| (w.min(WIN as u64) as usize).max(LEGACY_WIN))
                    .unwrap_or(LEGACY_WIN);
                let prev_win = self.peer_win.swap(advertised, Ordering::Relaxed);
                let was_v2 = self.peer_v2.swap(true, Ordering::Relaxed);
                if advertised > prev_win {
                    let delta = (advertised - prev_win) as i64;
                    for s in streams.values() {
                        let before = s.credit.send_avail.fetch_add(delta, Ordering::Relaxed);
                        if before <= 0 && before + delta > 0 {
                            let _ = s.tx.send(DcEvent::Low);
                        }
                    }
                }
                drop(streams);
                if !was_v2 {
                    self.hello.notify_waiters();
                }
            }
            MUX_OPEN => {
                let Some(accept) = &self.accept else {
                    self.push_ctl(frame(MUX_CLOSE, id, &[]));
                    return;
                };
                let full = {
                    let m = lock(&self.streams);
                    m.len() >= MAX_STREAMS || m.contains_key(&id)
                };
                if full || id == 0 {
                    self.push_ctl(frame(MUX_CLOSE, id, &[]));
                    return;
                }
                let ch = self.new_stream(id, &OpenMeta::decode(payload), false);
                if accept.send(ch).is_err() {
                    self.remove(id);
                }
            }
            MUX_MSG => {
                let m = lock(&self.streams);
                let Some(s) = m.get(&id) else { return };
                let n = payload.len();
                let stream_ok = s.credit.received(n);
                let total = self.queued_total.fetch_add(n, Ordering::Relaxed) + n;
                if !stream_ok || total > SESSION_HARD {
                    drop(m);
                    tracing::warn!(id, "通道积压超过上限，中止");
                    if let Some(s) = self.remove(id) {
                        let _ = s.tx.send(DcEvent::Closed);
                    } else {
                        sat_sub(&self.queued_total, n);
                    }
                    self.push_ctl(if self.v2() { frame(MUX_CANCEL, id, b"overflow") } else { frame(MUX_CLOSE, id, &[]) });
                    return;
                }
                let _ = s.tx.send(DcEvent::Msg(payload.to_vec()));
            }
            MUX_CREDIT if payload.len() >= 4 => {
                let max_win = self.effective_win() as i64;
                let n = (u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as i64).min(max_win);
                if let Some(s) = lock(&self.streams).get(&id) {
                    let before = s.credit.send_avail.fetch_add(n, Ordering::Relaxed);
                    if before <= 0 && before + n > 0 {
                        let _ = s.tx.send(DcEvent::Low);
                    }
                }
            }
            MUX_CLOSE | MUX_CANCEL => {
                if b[0] == MUX_CANCEL && !payload.is_empty() {
                    tracing::debug!(id, why = %String::from_utf8_lossy(payload), "对方中止了通道");
                }
                if let Some(s) = self.remove(id) {
                    let _ = s.tx.send(DcEvent::Closed);
                }
            }
            _ => {}
        }
    }

    fn shutdown(&self) {
        self.closed.cancel();
        for (_, s) in lock(&self.streams).drain() {
            let _ = s.tx.send(DcEvent::Closed);
        }
    }
}

/// 一个会话（一条载体）。克隆廉价。
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

/// 谁分配通道 id：发起方用奇数、接受方用偶数，双方都能开通道也不会撞。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Client,
    Server,
}

impl Session {
    /// `accept`：接受对方开的通道（服务方）。返回会话与收对方通道的队列。
    fn new(side: Side, accept: bool) -> (Self, Option<mpsc::UnboundedReceiver<Channel>>) {
        let (tx, rx) = if accept {
            let (tx, rx) = mpsc::unbounded_channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let inner = Arc::new(Inner {
            streams: Mutex::default(),
            q: Mutex::default(),
            notify: Notify::new(),
            pending: AtomicUsize::new(0),
            queued_total: AtomicUsize::new(0),
            peer_v2: AtomicBool::new(false),
            hello_received: AtomicBool::new(false),
            peer_win: AtomicUsize::new(LEGACY_WIN),
            hello: Notify::new(),
            next_id: AtomicU32::new(if side == Side::Client { 1 } else { 2 }),
            closed: CancellationToken::new(),
            accept: tx,
        });
        // 第一条就是 HELLO：对方是 v2 就会切过来，v1 忽略
        inner.push_ctl(inner.hello());
        (Self { inner }, rx)
    }

    /// 等对方的 HELLO（最多 `max`），返回对方是否 v2。对方的 HELLO 总在它的第一个应答之前到，
    #[cfg_attr(not(test), allow(dead_code))]
    /// 所以先开一条通道等应答也行；要在第一条通道上就带优先级与期限时先等这个。
    pub async fn ready(&self, max: Duration) -> bool {
        let wait = async {
            loop {
                let n = self.inner.hello.notified();
                if self.inner.v2() || self.inner.closed.is_cancelled() {
                    return;
                }
                tokio::select! {
                    _ = n => {}
                    _ = self.inner.closed.cancelled() => return,
                }
            }
        };
        let _ = tokio::time::timeout(max, wait).await;
        self.inner.v2()
    }

    /// 开一条通道。对方还没说自己是 v2 时按 v1 发 `OPEN`（只有通道名）。
    pub fn open(&self, meta: OpenMeta) -> Result<Channel> {
        if self.inner.closed.is_cancelled() {
            bail!("连接已断开");
        }
        if lock(&self.inner.streams).len() >= MAX_STREAMS {
            bail!("通道太多");
        }
        let id = self.inner.next_id.fetch_add(2, Ordering::Relaxed);
        let ch = self.inner.new_stream(id, &meta, true);
        self.inner.push_ctl(frame(MUX_OPEN, id, &meta.encode(self.inner.v2())));
        Ok(ch)
    }

    #[cfg(test)]
    pub fn is_v2(&self) -> bool {
        self.inner.v2()
    }

    pub fn closed(&self) -> &CancellationToken {
        &self.inner.closed
    }

    pub fn close(&self) {
        self.inner.shutdown();
    }

    /// 开着的通道数。
    pub fn streams(&self) -> usize {
        lock(&self.inner.streams).len()
    }

    /// 写队列里的字节数。
    pub fn pending(&self) -> usize {
        self.inner.pending.load(Ordering::Relaxed)
    }

    /// 跑在 WebSocket 上。返回会话、对方开的通道（`accept` 时），以及结束原因（`disconnected` / `closed`）。
    pub fn over_ws<S>(ws: tokio_tungstenite::WebSocketStream<S>, side: Side, accept: bool) -> (Self, Option<mpsc::UnboundedReceiver<Channel>>, tokio::task::JoinHandle<&'static str>)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (s, rx) = Self::new(side, accept);
        let inner = s.inner.clone();
        let task = tokio::spawn(async move {
            let (mut sink, mut stream) = ws.split();
            let writer = {
                let inner = inner.clone();
                async move {
                    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING, PING);
                    loop {
                        tokio::select! {
                            o = inner.wait_out() => {
                                let Some((f, n)) = o else { break };
                                let mut batch_bytes = n;
                                let mut batch_frames = 1usize;
                                if sink.feed(Message::Binary(f.into())).await.is_err() {
                                    inner.shutdown();
                                    break;
                                }
                                // 仅对数据帧（n > 0）合批，避免把高优先控制帧绑在 Bulk 批量 flush 后面
                                if n > 0 {
                                    while batch_frames < 4 && batch_bytes < 256 * 1024 {
                                        let Some((nf, nn)) = inner.next_out() else { break };
                                        if sink.feed(Message::Binary(nf.into())).await.is_err() {
                                            inner.shutdown();
                                            let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
                                            return;
                                        }
                                        batch_bytes += nn;
                                        batch_frames += 1;
                                        if nn == 0 {
                                            break;
                                        }
                                    }
                                }
                                if sink.flush().await.is_err() {
                                    inner.shutdown();
                                    break;
                                }
                                inner.written(batch_bytes);
                            }
                            _ = ping.tick() => {
                                if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = sink.send(Message::Close(None)).await;
                    let _ = sink.close().await;
                }
            };
            let reader = {
                let inner = inner.clone();
                async move {
                    loop {
                        tokio::select! {
                            _ = inner.closed.cancelled() => return "closed",
                            m = stream.next() => match m {
                                Some(Ok(Message::Binary(b))) => inner.on_incoming(&b),
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return "disconnected",
                                Some(Ok(_)) => {}
                            },
                        }
                    }
                }
            };
            tokio::pin!(writer);
            let why = tokio::select! {
                why = reader => why,
                // writer 已完成，不能在下面的超时清理中再次 poll。
                _ = &mut writer => {
                    inner.shutdown();
                    return "disconnected";
                }
            };
            inner.shutdown();
            // 已排队的关闭帧、Close 尽量写出去
            let _ = tokio::time::timeout(Duration::from_secs(3), writer).await;
            why
        });
        (s, rx, task)
    }

    /// 跑在一条有序可靠的 DataChannel（`m2`）上。
    pub fn over_channel(mut ch: Channel, side: Side, accept: bool) -> (Self, Option<mpsc::UnboundedReceiver<Channel>>, tokio::task::JoinHandle<&'static str>) {
        let (s, rx) = Self::new(side, accept);
        // 只有 v2 才开 `m2`，不用等 HELLO
        s.inner.peer_v2.store(true, Ordering::Relaxed);
        let inner = s.inner.clone();
        let task = tokio::spawn(async move {
            let mut held: Option<(Vec<u8>, usize)> = None;
            let why = loop {
                let writable = !ch.congested();
                tokio::select! {
                    _ = inner.closed.cancelled() => break "closed",
                    ev = ch.event() => match ev {
                        Some(DcEvent::Msg(m)) => inner.on_incoming(&m),
                        Some(_) => {}
                        None => break "disconnected",
                    },
                    o = inner.wait_out(), if writable && held.is_none() => {
                        let Some(o) = o else { break "closed" };
                        held = Some(o);
                    }
                }
                // DataChannel 的发送不等：拥塞时先留着，等 Low
                while let Some((f, n)) = held.take() {
                    if ch.congested() {
                        held = Some((f, n));
                        break;
                    }
                    if ch.send(&f).is_err() {
                        break;
                    }
                    inner.written(n);
                    if let Some(x) = inner.next_out() {
                        held = Some(x);
                    }
                }
            };
            inner.shutdown();
            why
        });
        (s, rx, task)
    }

    /// 跑在一条永不断开的多路径逻辑会话（[`looklook_transport::MultipathSession`]）上：
    /// 底层物理管道可在 `RelayFast` / `DirectWss` / `WebRtc` 间原子热迁移，上层 `LL-Mux v2` 通道零断线。
    pub fn over_multipath(
        mp: looklook_transport::MultipathSession,
        side: Side,
        accept: bool,
    ) -> (Self, Option<mpsc::UnboundedReceiver<Channel>>, tokio::task::JoinHandle<&'static str>) {
        let (s, rx) = Self::new(side, accept);
        s.inner.peer_v2.store(true, Ordering::Relaxed);
        let inner = s.inner.clone();
        let task = tokio::spawn(async move {
            let mut held: Option<(bytes::Bytes, usize)> = None;
            let why = loop {
                if let Some((f, n)) = held.take() {
                    match mp.send_payload(f.clone()).await {
                        Ok(_) => {
                            inner.written(n);
                            continue;
                        }
                        Err(looklook_transport::PipeError::Backpressure(_)) => {
                            held = Some((f, n));
                            tokio::select! {
                                _ = inner.closed.cancelled() => break "closed",
                                incoming = mp.recv_payload() => match incoming {
                                    Some(m) => inner.on_incoming(&m),
                                    None => break "disconnected",
                                },
                                _ = mp.wait_for_tx_space() => {}
                                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                            }
                            continue;
                        }
                        Err(_) => break "disconnected",
                    }
                }
                tokio::select! {
                    _ = inner.closed.cancelled() => {
                        // 关闭前尽量冲刷已入队的控制帧（如 MUX_CLOSE / MUX_CANCEL）
                        let flush_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                        while let Some((f, n)) = inner.next_out() {
                            if tokio::time::Instant::now() >= flush_deadline {
                                break;
                            }
                            if mp.send_payload(bytes::Bytes::from(f)).await.is_err() {
                                break;
                            }
                            inner.written(n);
                        }
                        break "closed";
                    }
                    incoming = mp.recv_payload() => match incoming {
                        Some(m) => inner.on_incoming(&m),
                        None => break "disconnected",
                    },
                    o = inner.wait_out() => {
                        let Some((f, n)) = o else { break "closed" };
                        let payload = bytes::Bytes::from(f);
                        match mp.send_payload(payload.clone()).await {
                            Ok(_) => inner.written(n),
                            Err(looklook_transport::PipeError::Backpressure(_)) => {
                                held = Some((payload, n));
                            }
                            Err(_) => break "disconnected",
                        }
                    }
                }
            };
            inner.shutdown();
            why
        });
        (s, rx, task)
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame as f;
    use super::*;

    #[tokio::test]
    async fn ws_writer_finishes_first() {
        // 保持读端挂起，首帧 HELLO 写入必定失败。
        let (reader, _keep_open) = tokio::io::duplex(128);
        let (writer, peer) = tokio::io::duplex(128);
        drop(peer);
        let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
            tokio::io::join(reader, writer), tokio_tungstenite::tungstenite::protocol::Role::Client, None,
        ).await;
        let (session, _, task) = Session::over_ws(ws, Side::Client, false);
        let why = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
        assert_eq!(why, "disconnected");
        assert!(session.closed().is_cancelled());
    }

    #[tokio::test]
    async fn ws_reader_finishes_first() {
        let (socket, mut peer) = tokio::io::duplex(1024);
        let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
            socket, tokio_tungstenite::tungstenite::protocol::Role::Client, None,
        ).await;
        let (session, _, task) = Session::over_ws(ws, Side::Client, false);
        tokio::io::AsyncWriteExt::shutdown(&mut peer).await.unwrap();
        let why = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
        assert_eq!(why, "disconnected");
        assert!(session.closed().is_cancelled());
    }

    async fn pair() -> (Session, mpsc::UnboundedReceiver<Channel>, Session) {
        let (a, b) = tokio::io::duplex(1 << 20);
        let (ca, cb) = tokio::join!(
            tokio_tungstenite::WebSocketStream::from_raw_socket(a, tokio_tungstenite::tungstenite::protocol::Role::Client, None),
            tokio_tungstenite::WebSocketStream::from_raw_socket(b, tokio_tungstenite::tungstenite::protocol::Role::Server, None),
        );
        let (client, _, _) = Session::over_ws(ca, Side::Client, false);
        let (server, rx, _) = Session::over_ws(cb, Side::Server, true);
        drop(server);
        (client, rx.unwrap(), Session { inner: Arc::new(dummy_inner()) })
    }

    fn dummy_inner() -> Inner {
        Inner {
            streams: Mutex::default(),
            q: Mutex::default(),
            notify: Notify::new(),
            pending: AtomicUsize::new(0),
            queued_total: AtomicUsize::new(0),
            peer_v2: AtomicBool::new(false),
            hello_received: AtomicBool::new(false),
            peer_win: AtomicUsize::new(LEGACY_WIN),
            hello: Notify::new(),
            next_id: AtomicU32::new(1),
            closed: CancellationToken::new(),
            accept: None,
        }
    }

    async fn wait_v2(s: &Session) {
        for _ in 0..200 {
            if s.is_v2() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("没有切到 v2");
    }

    #[test]
    fn open_meta_roundtrip() {
        let m = OpenMeta::new("r", Prio::Interactive, Some(Duration::from_millis(1500)));
        assert_eq!(OpenMeta::decode(&m.encode(true)), m);
        assert_eq!(OpenMeta::decode(&m.encode(false)), OpenMeta { label: "r".into(), ..OpenMeta::default() });
        assert_eq!(OpenMeta::decode(b"ctl").label, "ctl");
    }

    #[test]
    fn queue_order_and_bulk_share() {
        let mut q = Queues::default();
        for i in 0..10u8 {
            q.data[3].push_back((vec![3, i], 1));
            q.data[1].push_back((vec![1, i], 1));
        }
        q.data[0].push_back((vec![0], 1));
        q.ctl.push_back(vec![9]);
        assert_eq!(q.pop().unwrap().0, vec![9], "控制消息最先");
        assert_eq!(q.pop().unwrap().0, vec![0], "interactive 先于 view");
        let order: Vec<u8> = std::iter::from_fn(|| q.pop()).map(|(f, _)| f[0]).collect();
        // 每 4 个非 bulk 至少 1 个 bulk，非 bulk 发完后全是 bulk
        assert_eq!(&order[..10], &[1, 1, 1, 3, 1, 1, 1, 1, 3, 1]);
        assert_eq!(order.iter().filter(|x| **x == 3).count(), 10);
    }

    #[tokio::test]
    async fn request_roundtrip_and_v2_switch() {
        let (client, mut accepted, _) = pair().await;
        wait_v2(&client).await;
        let mut ch = client.open(OpenMeta::new("r", Prio::Interactive, Some(Duration::from_secs(3)))).unwrap();
        ch.opened(Duration::from_secs(1)).await.unwrap();
        ch.send(&f::ctl(&json!({ "t": "req" }))).unwrap();
        let mut srv = accepted.recv().await.unwrap();
        assert_eq!(srv.label, "r");
        assert_eq!(srv.prio, Prio::Interactive);
        assert_eq!(srv.deadline, Some(Duration::from_secs(3)));
        assert_eq!(srv.recv().await.unwrap(), f::ctl(&json!({ "t": "req" })));
        srv.send(b"pong").unwrap();
        assert_eq!(ch.recv().await.unwrap(), b"pong");
        // 一方释放 → 另一方看到结束
        drop(srv);
        assert!(ch.recv().await.is_none());
    }

    #[tokio::test]
    async fn credit_flow_control_bounds_receiver() {
        let (client, mut accepted, _) = pair().await;
        wait_v2(&client).await;
        let mut ch = client.open(OpenMeta::new("r", Prio::Bulk, None)).unwrap();
        let chunk = vec![7u8; 64 * 1024];
        // 对方不读：最多发完一个窗口就拥塞
        let mut sent = 0;
        while !ch.congested() {
            ch.send(&chunk).unwrap();
            sent += chunk.len();
            assert!(sent <= WIN + chunk.len(), "额度没生效");
        }
        let mut srv = accepted.recv().await.unwrap();
        // 对方读走超过一个补发步长（WIN / 8 = 1 MiB）→ 补额度 → 发方收到 Low
        let chunks_for_credit = (WIN / 8).clamp(LEGACY_WIN / 2, 1024 * 1024) / chunk.len() + 1;
        for _ in 0..chunks_for_credit {
            srv.recv().await.unwrap();
        }
        let low = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match ch.event().await {
                    Some(DcEvent::Low) if !ch.congested() => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
        })
        .await
        .unwrap();
        assert!(low);
        assert!(!ch.congested());
    }

    #[tokio::test]
    async fn receiver_hard_cap_cancels_stream() {
        let (client, mut accepted, _) = pair().await;
        wait_v2(&client).await;
        let mut ch = client.open(OpenMeta::new("w", Prio::View, None)).unwrap();
        let big = vec![1u8; 1 << 20];
        // 不看额度硬发（模拟坏的对端）
        for _ in 0..(STREAM_HARD >> 20) + 2 {
            if ch.send(&big).is_err() {
                break;
            }
        }
        // 对方不读：积压超过上限后通道被中止，发方看到通道没了
        let mut srv = accepted.recv().await.unwrap();
        let gone = tokio::time::timeout(Duration::from_secs(5), async { while ch.event().await.is_some() {} }).await;
        assert!(gone.is_ok(), "超限后发方应看到通道结束");
        let mut got = 0;
        while let Some(m) = srv.recv().await {
            got += m.len();
        }
        assert!(got <= STREAM_HARD, "积压超过上限还在交付");
    }

    #[tokio::test]
    async fn v1_peer_gets_plain_label_and_no_credit_limit() {
        // 对方是 v1：不发 HELLO。用裸 WebSocket 扮演旧实现。
        let (a, b) = tokio::io::duplex(1 << 22);
        let (ca, mut old) = tokio::join!(
            tokio_tungstenite::WebSocketStream::from_raw_socket(a, tokio_tungstenite::tungstenite::protocol::Role::Client, None),
            tokio_tungstenite::WebSocketStream::from_raw_socket(b, tokio_tungstenite::tungstenite::protocol::Role::Server, None),
        );
        let (client, _, _) = Session::over_ws(ca, Side::Client, false);
        let mut ch = client.open(OpenMeta::new("ctl", Prio::Interactive, None)).unwrap();
        // 旧实现先收到 HELLO（忽略），再收到纯文本通道名的 OPEN
        let hello = old.next().await.unwrap().unwrap().into_data();
        assert_eq!(hello[0], MUX_HELLO);
        let open = old.next().await.unwrap().unwrap().into_data();
        assert_eq!((open[0], &open[5..]), (MUX_OPEN, &b"ctl"[..]));
        let big = vec![0u8; WIN];
        ch.send(&big).unwrap();
        ch.send(&big).unwrap();
        assert!(!ch.congested(), "v1 对端不按额度");
        assert!(!client.is_v2());
    }

    #[tokio::test]
    async fn over_datachannel_like_channel() {
        // 用一对 WebSocket 会话里的通道当作 DataChannel 载体，再在上面跑一层会话
        let (outer, mut accepted, _) = pair().await;
        wait_v2(&outer).await;
        let carrier_c = outer.open(OpenMeta::new("m2", Prio::View, None)).unwrap();
        let carrier_s = accepted.recv().await.unwrap();
        let (c, _, _) = Session::over_channel(carrier_c, Side::Client, false);
        let (_s, rx, _) = Session::over_channel(carrier_s, Side::Server, true);
        let mut rx = rx.unwrap();
        wait_v2(&c).await;
        let mut ch = c.open(OpenMeta::new("r", Prio::View, None)).unwrap();
        ch.send(b"x").unwrap();
        let mut srv = rx.recv().await.unwrap();
        assert_eq!(srv.recv().await.unwrap(), b"x");
        srv.send(b"y").unwrap();
        assert_eq!(ch.recv().await.unwrap(), b"y");
    }

    #[tokio::test]
    async fn session_close_ends_all_streams() {
        let (client, mut accepted, _) = pair().await;
        let mut ch = client.open(OpenMeta::new("r", Prio::View, None)).unwrap();
        ch.send(b"x").unwrap();
        let mut srv = accepted.recv().await.unwrap();
        client.close();
        assert!(ch.recv().await.is_none());
        while srv.recv().await.is_some() {}
    }

    #[test]
    fn prio_parse() {
        assert_eq!(Prio::parse("background"), Some(Prio::Background));
        assert_eq!(Prio::parse("x"), None);
        assert_eq!(Prio::from_u8(9), Prio::View);
    }

    #[tokio::test]
    async fn negotiates_legacy_window_with_old_peer() {
        // 对端声明旧版 256 KiB 窗口时，本端自动回退到 256 KiB 发送窗口与 128 KiB 补发步长
        let (a, b) = tokio::io::duplex(2 << 20);
        let (ca, mut peer) = tokio::join!(
            tokio_tungstenite::WebSocketStream::from_raw_socket(a, tokio_tungstenite::tungstenite::protocol::Role::Client, None),
            tokio_tungstenite::WebSocketStream::from_raw_socket(b, tokio_tungstenite::tungstenite::protocol::Role::Server, None),
        );
        let (client, _, _) = Session::over_ws(ca, Side::Client, false);
        // 消费客户端 HELLO，并回复旧版 256 KiB 窗口 HELLO
        let hello = peer.next().await.unwrap().unwrap().into_data();
        assert_eq!(hello[0], MUX_HELLO);
        let legacy_hello = frame(MUX_HELLO, 0, &serde_json::to_vec(&json!({ "v": 2, "win": LEGACY_WIN, "max": 512 })).unwrap());
        peer.send(Message::Binary(legacy_hello.into())).await.unwrap();
        wait_v2(&client).await;
        assert_eq!(client.inner.effective_win(), LEGACY_WIN);

        let mut ch = client.open(OpenMeta::new("r", Prio::Bulk, None)).unwrap();
        let chunk = vec![5u8; 64 * 1024];
        let mut sent = 0;
        while !ch.congested() {
            ch.send(&chunk).unwrap();
            sent += chunk.len();
            assert!(sent <= LEGACY_WIN + chunk.len(), "旧对端窗口回退未生效");
        }
        assert_eq!(sent, LEGACY_WIN);
    }

    #[tokio::test]
    async fn duplicate_hello_does_not_inflate_window() {
        let (a, b) = tokio::io::duplex(2 << 20);
        let (ca, mut peer) = tokio::join!(
            tokio_tungstenite::WebSocketStream::from_raw_socket(a, tokio_tungstenite::tungstenite::protocol::Role::Client, None),
            tokio_tungstenite::WebSocketStream::from_raw_socket(b, tokio_tungstenite::tungstenite::protocol::Role::Server, None),
        );
        let (client, _, _) = Session::over_ws(ca, Side::Client, false);
        let _ = peer.next().await.unwrap().unwrap();
        let h_small = frame(MUX_HELLO, 0, &serde_json::to_vec(&json!({ "v": 2, "win": LEGACY_WIN, "max": 512 })).unwrap());
        let h_big = frame(MUX_HELLO, 0, &serde_json::to_vec(&json!({ "v": 2, "win": WIN, "max": 512 })).unwrap());
        // 首帧协商为 LEGACY_WIN，后续重复 HELLO 企图放大窗口必须被忽略
        peer.send(Message::Binary(h_small.into())).await.unwrap();
        peer.send(Message::Binary(h_big.into())).await.unwrap();
        wait_v2(&client).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(client.inner.effective_win(), LEGACY_WIN);
    }
}

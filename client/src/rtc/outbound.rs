//! 本机 App 连同一账户的其他电脑（服务端 docs/06 §14）：这台电脑作为 WebRTC 发起方，和浏览器的启动页做的事一样。
//!
//! - **设备列表**（[`Outbound::devices`]）：设备签名向平台取同一账户的电脑、在线状态、终端路由表与 ICE 服务器，缓存 10 秒；
//! - **建连**（[`Outbound::link`]）：每台电脑一条 PeerConnection，用到时才建立。offer 经平台交给那台电脑（平台签发授权票据，
//!   会话是平台替这台电脑开的用户站会话），平台校验过 answer 上那台电脑的签名，这边再按 answer 里的指纹校验 DTLS；
//!   连上后在 `ctl` 通道上握手，确认对端就是那台电脑；
//! - **转发**（[`http`]、[`websocket`]）：本机管理台发给那台电脑的请求，每个占一条通道，帧格式见 `frame`，
//!   那台电脑按 `Access::Rtc` 处理（与浏览器远程打开相同的路由与检查）。
//!
//! 只转发本机（`Peer::Local`）打开的管理台的请求，见 `gateway::to_peer`。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use looklook_protocol::dto::RemoteDevices;
use looklook_protocol::rtc::IceServer;
use looklook_protocol::signing::{parse_public_key, verify};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{self, protocol::Role, Message};
use tokio_util::sync::CancellationToken;

use super::frame::{self, Frame};
use super::llmux::{OpenMeta, Prio};
use super::peer::{Channel, DcEvent, Pc, PcState};
use super::probe;
use crate::account::Account;
use crate::error::LocalError;

/// 等候选收集完的上限。
const GATHER_LIMIT: Duration = Duration::from_secs(3);
/// 建一条连接（含平台转交 offer、ICE、DTLS、握手）的期限。
pub const CONNECT_LIMIT: Duration = Duration::from_secs(25);
const OPEN_LIMIT: Duration = Duration::from_secs(15);
/// “只直连”等连通的时间：没有中转兜底，连不上就早点改按平常连。
const DIRECT_OPEN_LIMIT: Duration = Duration::from_secs(6);
const HELLO_LIMIT: Duration = Duration::from_secs(5);
/// 断开后等它自己恢复的时间，过了就关掉，下一个请求重新建连。
const DISCONNECT_GRACE: Duration = Duration::from_secs(20);
/// 设备列表的缓存时间。
const DEVICES_TTL: Duration = Duration::from_secs(10);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 直连候选启动后等这么久还没连上，同时启动 WebRTC 打洞/中转兜底竞速。
const MUX_HEADSTART: Duration = Duration::from_millis(1500);
/// 多条直连候选之间的错峰间隔（Happy Eyeballs）。
const MUX_STAGGER: Duration = Duration::from_millis(150);

enum Transport {
    Pc(Pc),
    Mux(super::mux::MuxConn),
}

/// 到一台电脑的连接。
pub struct Link {
    closed: CancellationToken,
    /// 对方支持 LL-Mux v2 时，PeerConnection 上那条 `m2` 通道里的会话：请求都走它，不再每个请求开一条 DataChannel。
    session: Mutex<Option<super::llmux::Session>>,
    // 释放时先关通道，再关连接（见 peer.rs）
    ctl: Mutex<Option<Channel>>,
    transport: Mutex<Option<Transport>>,
    /// 丢包率探测（`super::probe`）。
    probe: Arc<Mutex<probe::Stats>>,
    /// 设了“只直连”却没连通，改按平常（可走中转）连上的。
    direct_fallback: bool,
}

impl Link {
    fn channel(&self, label: &str) -> Result<Channel> {
        self.open(OpenMeta::new(label, Prio::View, None))
    }

    /// 开一条通道（带优先级与期限；旧版对端只看通道名）。
    fn open(&self, meta: OpenMeta) -> Result<Channel> {
        if self.closed.is_cancelled() {
            bail!("连接已关闭");
        }
        {
            let mut g = lock(&self.session);
            if let Some(s) = g.as_ref() {
                if !s.closed().is_cancelled() {
                    return s.open(meta);
                }
                // m2 断了但连接还在：之后按旧方式（每个请求一条 DataChannel）
                tracing::debug!("m2 会话已断，改用单独的 DataChannel");
                *g = None;
            }
        }
        match lock(&self.transport).as_mut().ok_or_else(|| anyhow!("连接已关闭"))? {
            Transport::Pc(pc) => pc.channel(&meta.label),
            Transport::Mux(mux) => mux.open(meta),
        }
    }

    fn alive(&self) -> bool {
        !self.closed.is_cancelled()
    }

    /// LL-Mux 会话里开着的通道数（旧方式连接为 0）。
    /// LL-Mux 会话写队列里还没发出去的字节（旧方式连接为 0）。
    fn queued(&self) -> usize {
        if let Some(s) = lock(&self.session).as_ref() {
            return s.pending();
        }
        match lock(&self.transport).as_ref() {
            Some(Transport::Mux(m)) => m.session().pending(),
            _ => 0,
        }
    }

    fn streams(&self) -> usize {
        if let Some(s) = lock(&self.session).as_ref() {
            return s.streams();
        }
        match lock(&self.transport).as_ref() {
            Some(Transport::Mux(m)) => m.session().streams(),
            _ => 0,
        }
    }

    fn path(&self) -> Option<super::peer::PathInfo> {
        match lock(&self.transport).as_ref()? {
            Transport::Pc(pc) => pc.path(),
            Transport::Mux(mux) => Some(mux.path.clone()),
        }
    }

    /// 往返时间：开一条通道（不计入）后请求那台电脑的 `/api/ping`，到收到响应头为止。旧版电脑也支持。
    async fn rtt(self: Arc<Self>) -> Option<Duration> {
        let mut ch = self.channel("r").ok()?;
        ch.opened(OPEN_LIMIT).await.ok()?;
        let t0 = Instant::now();
        ch.send(&frame::ctl(&json!({ "t": "req", "m": "GET", "p": "/api/ping", "h": [] }))).ok()?;
        ch.send(&frame::ctl(&json!({ "t": "end" }))).ok()?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(m) = ch.recv().await {
                if let Some(Frame::Ctl(v)) = frame::parse(&m) {
                    if frame::kind(&v) == "res" {
                        return Some(t0.elapsed());
                    }
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.closed.cancel();
        if let Some(s) = lock(&self.session).take() {
            s.close();
        }
        let ctl = lock(&self.ctl).take();
        let tr = lock(&self.transport).take();
        // rtcDelete* 会等回调结束：不在异步线程上做
        std::thread::spawn(move || {
            drop(ctl);
            drop(tr);
        });
    }
}

/// 一条转发用的通道：持有连接，保证通道先于连接释放（字段按声明顺序释放）。
struct Pipe {
    ch: Channel,
    _link: Arc<Link>,
}

/// 建连失败的原因（界面按错误码显示文案，见 error.json）。
#[derive(Debug)]
pub enum LinkError {
    /// 那台电脑不在线（或者不是这个账户的）。
    Offline,
    /// 平台拒绝了（未登录、会员到期等），原样告诉界面。
    Platform(crate::platform::PlatformError),
    /// 连接没能建立。
    Failed(anyhow::Error),
    /// 正在建连，后台请求不等（docs/TRANSPORT_DESIGN_2026-12-09.md §4.2）。
    Connecting,
    /// 最近连不上，还在冷却：直接给上次的原因，不再每个请求都试一遍（§4.1）。
    Cooling(LocalError),
}

impl LinkError {
    pub fn response(&self) -> Response {
        self.local().into_response()
    }

    pub fn local(&self) -> LocalError {
        match self {
            LinkError::Offline => LocalError { status: StatusCode::SERVICE_UNAVAILABLE, code: "DEVICE_OFFLINE".into(), params: Default::default() },
            LinkError::Platform(e) => {
                if e.is("DEVICE_OFFLINE") || e.is("NOT_FOUND") {
                    return LinkError::Offline.local();
                }
                LocalError::from(e.clone())
            }
            LinkError::Failed(e) => {
                tracing::info!(error = %format!("{e:#}"), "连不上另一台电脑");
                LocalError { status: StatusCode::BAD_GATEWAY, code: "RTC_FAILED".into(), params: Default::default() }
            }
            LinkError::Connecting => LocalError::new("DEVICE_CONNECTING"),
            LinkError::Cooling(e) => e.clone(),
        }
    }
}

/// [`Outbound::verify_peer`] 的结果。
pub enum PeerCheck {
    /// 签名对，带那台电脑的名称。
    Ok(String),
    /// 服务端太旧，设备列表里没有公钥。
    Unsupported,
    /// 不是这个账户的电脑，或者签名不对。
    Bad,
}

/// 本机 App 连哪些电脑“只直连”（`kv.rtc_direct_only`，不在电脑之间同步）：不用 STUN / TURN，本地 UDP 端口发出的
/// 第一个包就是发往那台电脑的连通性检查。开着 Clash/mihomo TUN 时端口按第一个包定走直连还是代理，这样按那台电脑
/// IP 写的代理规则才生效（平时第一个包是发往中转的 STUN，端口被定成直连）。连不上就改按平常连（可走中转）。
/// 网页里同样的开关记在浏览器里（服务端 server-web/rtc/boot.js）。
const DIRECT_ONLY_KEY: &str = "rtc_direct_only";
static DIRECT_ONLY: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

pub fn load_direct_only(store: &crate::store::Store) {
    let v: Vec<String> = store.get(DIRECT_ONLY_KEY).ok().flatten().unwrap_or_default();
    *DIRECT_ONLY.write().unwrap_or_else(|e| e.into_inner()) = v;
}

pub fn direct_only_list() -> Vec<String> {
    DIRECT_ONLY.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn direct_only(dev: &str) -> bool {
    DIRECT_ONLY.read().unwrap_or_else(|e| e.into_inner()).iter().any(|d| d == dev)
}

pub fn set_direct_only(store: &crate::store::Store, dev: &str, on: bool) -> anyhow::Result<()> {
    let mut v = direct_only_list();
    v.retain(|d| d != dev);
    if on {
        v.push(dev.to_string());
    }
    store.set(DIRECT_ONLY_KEY, &v)?;
    *DIRECT_ONLY.write().unwrap_or_else(|e| e.into_inner()) = v;
    Ok(())
}

/// 每台电脑的连接状态（docs/TRANSPORT_DESIGN_2026-12-09.md §4.1）。
#[derive(Clone)]
enum TState {
    Idle,
    /// 有一个建连任务在跑，等的请求订阅状态各自按期限放弃
    Connecting,
    Ready(Arc<Link>),
    /// 连不上，冷却到 `until`；冷却中只有用户操作（`interactive`）会马上重试
    Down { until: Instant, err: LocalError, offline: bool },
}

#[derive(Default)]
struct Target {
    st: tokio::sync::watch::Sender<TStateBox>,
    /// 连续失败次数（决定冷却时长）
    fails: std::sync::atomic::AtomicU32,
}

/// `watch::Sender` 要 `Default`。
#[derive(Clone)]
struct TStateBox(TState);

impl Default for TStateBox {
    fn default() -> Self {
        TStateBox(TState::Idle)
    }
}

/// 第 `n` 次连续失败后的冷却：1、2、4…秒，封顶 60 秒。
pub fn cooldown(n: u32) -> Duration {
    Duration::from_secs(1u64 << n.saturating_sub(1).min(6)).min(Duration::from_secs(60))
}

#[derive(Default)]
pub struct Outbound {
    /// 每台电脑一个目标：同一台的并发请求只建一条连接，建连在单独的任务里跑。
    targets: Mutex<HashMap<String, Arc<Target>>>,
    devices: tokio::sync::Mutex<Option<(Instant, RemoteDevices)>>,
    /// 终端 id → 所在的电脑（设备列表的终端路由表，加上管理台在终端地址上给的 `__lldev`）。
    owners: Mutex<HashMap<String, String>>,
}

impl Outbound {
    /// 同一账户的电脑（缓存 [`DEVICES_TTL`]）。`fresh`：不用缓存。
    pub async fn devices(&self, account: &Account, fresh: bool) -> Result<RemoteDevices, crate::platform::PlatformError> {
        let mut g = self.devices.lock().await;
        if let Some((at, d)) = g.as_ref() {
            if !fresh && at.elapsed() < DEVICES_TTL {
                return Ok(d.clone());
            }
        }
        let d = account.rtc_devices().await?;
        {
            let mut o = lock(&self.owners);
            for dev in &d.items {
                for t in &dev.terminals {
                    o.insert(t.clone(), dev.id.clone());
                }
            }
        }
        *g = Some((Instant::now(), d.clone()));
        drop(g);
        // 因为“不在线”冷却着的电脑又在线了：马上可以再连
        for dev in d.items.iter().filter(|x| x.online) {
            if let Some(t) = lock(&self.targets).get(&dev.id).cloned() {
                t.st.send_if_modified(|s| match &s.0 {
                    TState::Down { offline: true, .. } => {
                        s.0 = TState::Idle;
                        true
                    }
                    _ => false,
                });
            }
        }
        Ok(d)
    }

    pub fn remember(&self, terminal: &str, dev: &str) {
        lock(&self.owners).insert(terminal.to_string(), dev.to_string());
    }

    pub fn owner(&self, terminal: &str) -> Option<String> {
        lock(&self.owners).get(terminal).cloned()
    }

    /// 关掉全部连接（退出登录、账户停用时）。
    pub fn close_all(&self) {
        for t in lock(&self.targets).drain().map(|(_, t)| t) {
            if let TState::Ready(l) = t.st.send_replace(TStateBox(TState::Idle)).0 {
                l.closed.cancel();
            }
        }
    }

    /// 网络变了：冷却全部作废，下一个请求马上重连。
    pub fn network_changed(&self) {
        for t in lock(&self.targets).values() {
            t.fails.store(0, std::sync::atomic::Ordering::Relaxed);
            t.st.send_if_modified(|s| match s.0 {
                TState::Down { .. } => {
                    s.0 = TState::Idle;
                    true
                }
                _ => false,
            });
        }
    }

    /// 关掉到 `dev` 的连接（改了连接方式），下一个请求按新设置重连。
    pub fn close(&self, dev: &str) {
        if let Some(t) = lock(&self.targets).remove(dev) {
            if let TState::Ready(l) = t.st.send_replace(TStateBox(TState::Idle)).0 {
                l.closed.cancel();
            }
        }
    }

    /// 账户状态变化时：退出登录或不能使用就关掉连接。
    pub async fn watch(self: Arc<Self>, account: Arc<Account>) {
        let mut rx = account.subscribe();
        let mut net = crate::relay::net_changes();
        loop {
            tokio::select! {
                r = rx.changed() => {
                    if r.is_err() {
                        return;
                    }
                    if account.session().is_none() || !account.gate().allowed() {
                        self.close_all();
                    }
                }
                Ok(()) = net.changed() => self.network_changed(),
            }
        }
    }

    /// 用平台登记的设备公钥（设备列表里的 `keys`，含轮换中的 `retiring`）校验同一账户另一台电脑的签名。
    /// 电脑之间确认对方身份用（SSH 导入、设置同步）：浏览器没有设备私钥，签不出来。
    pub async fn verify_peer(&self, account: &Account, dev: &str, key_id: &str, message: &str, sig: &str, fresh: bool) -> Result<PeerCheck, crate::platform::PlatformError> {
        let devices = self.devices(account, fresh).await?;
        let Some(d) = devices.items.iter().find(|d| d.id == dev) else { return Ok(PeerCheck::Bad) };
        if d.keys.is_empty() {
            // 旧服务端没有下发公钥：没法校验
            return Ok(PeerCheck::Unsupported);
        }
        let ok = d.keys.iter().filter(|k| k.id == key_id).filter_map(|k| parse_public_key(&k.public_key)).any(|vk| verify(&vk, message, sig));
        Ok(if ok { PeerCheck::Ok(d.name.clone()) } else { PeerCheck::Bad })
    }

    /// 到这台电脑的连接：有可用的就复用，没有就建一条（等到建好或失败，最多 [`CONNECT_LIMIT`]）。
    pub async fn link(self: &Arc<Self>, account: &Arc<Account>, dev: &str) -> Result<Arc<Link>, LinkError> {
        self.link_with(account, dev, Prio::View, CONNECT_LIMIT).await
    }

    /// 按请求的优先级取连接（§4.2）：
    /// - 连着就直接用；
    /// - `background`、`bulk`：没连着时**立即**返回（[`LinkError::Connecting`] 或冷却中的原因），同时在后台推进建连；
    /// - `interactive`、`view`：最多等 `wait`；冷却中的电脑只有 `interactive`（用户操作）会马上重试。
    pub async fn link_with(self: &Arc<Self>, account: &Arc<Account>, dev: &str, prio: Prio, wait: Duration) -> Result<Arc<Link>, LinkError> {
        let t = lock(&self.targets).entry(dev.to_string()).or_default().clone();
        let mut rx = t.st.subscribe();
        let until = tokio::time::Instant::now() + wait;
        loop {
            let cur = rx.borrow_and_update().0.clone();
            match cur {
                TState::Ready(l) if l.alive() => return Ok(l),
                TState::Ready(_) | TState::Idle => self.start(account, dev, &t),
                TState::Down { until: cool, err, offline } => {
                    if Instant::now() < cool && prio != Prio::Interactive {
                        return Err(if offline { LinkError::Offline } else { LinkError::Cooling(err) });
                    }
                    self.start(account, dev, &t);
                }
                TState::Connecting => {
                    if prio >= Prio::Background {
                        return Err(LinkError::Connecting);
                    }
                    match tokio::time::timeout_at(until, rx.changed()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) => return Err(LinkError::Failed(anyhow!("连接已关闭"))),
                        Err(_) => return Err(LinkError::Failed(anyhow!("建立连接超时"))),
                    }
                }
            }
        }
    }

    /// 没有建连任务在跑就起一个（同一台只会有一个）。
    fn start(self: &Arc<Self>, account: &Arc<Account>, dev: &str, t: &Arc<Target>) {
        let begun = t.st.send_if_modified(|s| match &s.0 {
            TState::Connecting => false,
            TState::Ready(l) if l.alive() => false,
            _ => {
                s.0 = TState::Connecting;
                true
            }
        });
        if !begun {
            return;
        }
        let (me, account, dev, t) = (self.clone(), account.clone(), dev.to_string(), t.clone());
        tokio::spawn(async move {
            let r = match tokio::time::timeout(CONNECT_LIMIT, me.connect(&account, &dev)).await {
                Ok(r) => r,
                Err(_) => Err(LinkError::Failed(anyhow!("建立连接超时"))),
            };
            use std::sync::atomic::Ordering::Relaxed;
            let next = match r {
                Ok(l) => {
                    t.fails.store(0, Relaxed);
                    TState::Ready(l)
                }
                Err(e) => {
                    let n = t.fails.fetch_add(1, Relaxed) + 1;
                    let offline = matches!(e, LinkError::Offline) || matches!(&e, LinkError::Platform(p) if p.is("DEVICE_OFFLINE") || p.is("NOT_FOUND"));
                    TState::Down { until: Instant::now() + cooldown(n), err: e.local(), offline }
                }
            };
            // 期间被 close()/close_all() 换掉了（不再登记这个目标）就不写回，免得复活已关掉的连接
            let still = lock(&me.targets).get(&dev).is_some_and(|x| Arc::ptr_eq(x, &t));
            if !still {
                if let TState::Ready(l) = &next {
                    l.closed.cancel();
                }
            }
            t.st.send_replace(TStateBox(next));
        });
    }

    /// 每台电脑当前的连接状态（系统页“传输”面板）：`idle` / `connecting` / `ready` / `down`（带冷却剩余毫秒与原因）。
    pub fn states(&self) -> HashMap<String, Value> {
        lock(&self.targets)
            .iter()
            .map(|(dev, t)| {
                let v = match &t.st.borrow().0 {
                    TState::Idle => json!({ "state": "idle" }),
                    TState::Connecting => json!({ "state": "connecting" }),
                    TState::Ready(l) if l.alive() => json!({ "state": "ready", "streams": l.streams(), "queued": l.queued() }),
                    TState::Ready(_) => json!({ "state": "idle" }),
                    TState::Down { until, err, .. } => {
                        json!({ "state": "down", "retry_in_ms": until.saturating_duration_since(Instant::now()).as_millis() as u64, "code": err.code })
                    }
                };
                (dev.clone(), v)
            })
            .collect()
    }

    /// 已经连着的电脑走的路与往返时间（`GET /api/rtc/paths`）。没连着的不去连。
    pub async fn paths(&self) -> HashMap<String, Value> {
        let links: Vec<(String, Arc<Link>)> = {
            let targets: Vec<_> = lock(&self.targets).iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let mut out = Vec::new();
            for (dev, t) in targets {
                if let TState::Ready(l) = &t.st.borrow().0 {
                    if l.alive() {
                        out.push((dev, l.clone()));
                    }
                }
            }
            out
        };
        // 各台电脑自己测的网络类型（docs/08 的 reach）：取缓存的设备列表，正在刷新（锁着）就不带
        let reach: HashMap<String, String> = match self.devices.try_lock() {
            Ok(g) => g.as_ref().map(|(_, d)| d.items.iter().filter_map(|x| Some((x.id.clone(), x.reach.clone()?))).collect()).unwrap_or_default(),
            Err(_) => HashMap::new(),
        };
        let reach = &reach;
        let measured = futures_util::future::join_all(links.into_iter().map(|(dev, l)| async move {
            let path = l.path();
            let loss = lock(&l.probe).loss();
            let (direct, fell_back, reach) = (direct_only(&dev), l.direct_fallback, reach.get(&dev).cloned());
            let rtt = l.rtt().await;
            (dev, json!({ "kind": path.as_ref().map(|p| p.kind), "local": path.as_ref().map(|p| &p.local), "remote": path.as_ref().map(|p| &p.remote), "rtt_ms": rtt.map(|d| d.as_millis() as u64), "loss": loss, "direct_only": direct, "direct_fallback": fell_back, "reach": reach }))
        }))
        .await;
        measured.into_iter().collect()
    }

    async fn connect(&self, account: &Arc<Account>, dev: &str) -> Result<Arc<Link>, LinkError> {
        let mut devices = self.devices(account, false).await.map_err(LinkError::Platform)?;
        if !devices.items.iter().any(|d| d.id == dev && d.online) {
            // 刚上线的电脑或缓存里的预签票据可能快到期：强制刷新一次
            devices = self.devices(account, true).await.map_err(LinkError::Platform)?;
            if !devices.items.iter().any(|d| d.id == dev && d.online) {
                return Err(LinkError::Offline);
            }
        }
        // 若缓存的设备列表里有端点但 mux_token 已经取过好一会儿，刷新拿一张新票据
        let target = devices.items.iter().find(|d| d.id == dev).cloned();
        let site_origin = account.session().map(|s| s.user_host_url.trim_end_matches('/').to_string()).unwrap_or_default();
        if let Some(t) = target.filter(|t| !t.endpoints.is_empty() && t.mux_token.is_some() && !site_origin.is_empty()) {
            let token = t.mux_token.clone().unwrap_or_default();
            let cands = ordered_endpoints(&t.endpoints, !t.keys.is_empty());
            if !cands.is_empty() {
                let mux_fut = race_mux(cands, token, site_origin, dev.to_string(), t.keys);
                tokio::pin!(mux_fut);
                let headstart = tokio::time::sleep(MUX_HEADSTART);
                tokio::pin!(headstart);
                let start_webrtc = tokio::select! {
                    r = &mut mux_fut => match r {
                        Some(link) => return Ok(link),
                        // 所有直连端点都已快速失败（如端口未开）：不等 1.5s，立即启动 WebRTC
                        None => false,
                    },
                    _ = &mut headstart => true,
                };
                if start_webrtc {
                    let rtc_fut = self.connect_webrtc(account, dev, &devices.ice_servers);
                    tokio::pin!(rtc_fut);
                    return tokio::select! {
                        Some(link) = &mut mux_fut => Ok(link),
                        r = &mut rtc_fut => r,
                    };
                }
            }
        }
        self.connect_webrtc(account, dev, &devices.ice_servers).await
    }

    async fn connect_webrtc(&self, account: &Arc<Account>, dev: &str, ice_servers: &[IceServer]) -> Result<Arc<Link>, LinkError> {
        if direct_only(dev) {
            match self.handshake(account, dev, &[], DIRECT_OPEN_LIMIT, false).await {
                Err(LinkError::Failed(e)) => tracing::warn!(dev, error = %format!("{e:#}"), "只直连没连通，改按平常连（可走中转）"),
                r => return r,
            }
            return self.handshake(account, dev, ice_servers, OPEN_LIMIT, true).await;
        }
        self.handshake(account, dev, ice_servers, OPEN_LIMIT, false).await
    }

    /// `ice` 为空：只直连（不用 STUN / TURN）。`direct_fallback`：是只直连没连通后改按平常连的。
    async fn handshake(&self, account: &Arc<Account>, dev: &str, ice: &[IceServer], open_limit: Duration, direct_fallback: bool) -> Result<Arc<Link>, LinkError> {
        let (mut pc, mut ctl) = Pc::offer(ice).map_err(LinkError::Failed)?;
        let offer = pc.local_offer(GATHER_LIMIT).await.map_err(LinkError::Failed)?;
        let resp = account.rtc_connect(dev, offer).await.map_err(LinkError::Platform)?;
        pc.set_answer(&resp.answer).map_err(LinkError::Failed)?;
        let state = pc.state.clone();
        ctl.opened(open_limit).await.map_err(LinkError::Failed)?;
        ctl.send(&frame::ctl(&json!({ "t": "hello", "proto": looklook_protocol::rtc::PROTO }))).map_err(LinkError::Failed)?;
        let hello = tokio::time::timeout(HELLO_LIMIT, async {
            while let Some(m) = ctl.recv().await {
                if let Some(Frame::Ctl(v)) = frame::parse(&m) {
                    if frame::kind(&v) == "hello" {
                        return Some(v);
                    }
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| LinkError::Failed(anyhow!("握手没有回应")))?;
        if hello.get("dev").and_then(Value::as_str) != Some(dev) {
            return Err(LinkError::Failed(anyhow!("对端不是要连的电脑")));
        }
        let path = pc.path();
        tracing::info!(dev, kind = ?path.as_ref().map(|p| p.kind), local = path.as_ref().map(|p| p.local.as_str()), remote = path.as_ref().map(|p| p.remote.as_str()), "已连上另一台电脑");
        // 对方支持 LL-Mux v2：开一条 `m2`，之后的请求都在它上面分流；开不成就按旧方式（每个请求一条 DataChannel）
        let session = if hello.get("mux").and_then(Value::as_u64).unwrap_or(0) >= 2 { open_m2(&mut pc, open_limit).await } else { None };
        let probe_ch = pc.unreliable_channel(probe::LABEL);
        let link = Arc::new(Link {
            closed: CancellationToken::new(),
            session: Mutex::new(session),
            ctl: Mutex::new(Some(ctl)),
            transport: Mutex::new(Some(Transport::Pc(pc))),
            probe: Default::default(),
            direct_fallback,
        });
        tokio::spawn(watch_link(link.closed.clone(), state, dev.to_string()));
        match probe_ch {
            Ok(ch) => {
                // 任务持有连接，通道先于连接释放；别处都不用这条连接了（被换掉）就停
                let l = link.clone();
                tokio::spawn(async move {
                    probe::run(ch, l.probe.clone(), l.closed.clone(), || Arc::strong_count(&l) > 1).await;
                    drop(l);
                });
            }
            Err(e) => tracing::debug!(error = %format!("{e:#}"), "开丢包探测通道失败"),
        }
        Ok(link)
    }
}

/// 在 PeerConnection 上开 `m2` 并跑 LL-Mux 会话；会话结束（通道断了）时连接也就不能用了，由连接状态监视处理。
async fn open_m2(pc: &mut Pc, limit: Duration) -> Option<super::llmux::Session> {
    let mut ch = pc.channel(looklook_protocol::direct::MUX_DC_LABEL).ok()?;
    if let Err(e) = ch.opened(limit).await {
        tracing::debug!(error = %format!("{e:#}"), "开 m2 通道失败，按旧方式转发");
        return None;
    }
    let (s, _, _) = super::llmux::Session::over_channel(ch, super::llmux::Side::Client, false);
    Some(s)
}

fn ordered_endpoints(eps: &[looklook_protocol::direct::DirectEndpoint], has_keys: bool) -> Vec<looklook_protocol::direct::DirectEndpoint> {
    use looklook_protocol::direct::EndpointKind;
    let rank = |k: EndpointKind| match k {
        EndpointKind::Lan => 0,
        EndpointKind::Tunnel => 1,
        EndpointKind::Ipv6 => 2,
        EndpointKind::Public => 3,
        EndpointKind::Ddns => 4,
    };
    let mut v: Vec<_> = eps.iter().filter(|e| e.web_tls || has_keys).cloned().collect();
    v.sort_by_key(|e| rank(e.kind));
    v
}

/// 按优先级错峰并发尝试各条直连端点，返回第一个完成 `ctl hello` 鉴权的连接（其余任务随 `JoinSet` 释放立即中止）。
async fn race_mux(
    cands: Vec<looklook_protocol::direct::DirectEndpoint>,
    token: String,
    site_origin: String,
    dev: String,
    keys: Vec<looklook_protocol::dto::DeviceKey>,
) -> Option<Arc<Link>> {
    let mut set = tokio::task::JoinSet::new();
    for (idx, ep) in cands.into_iter().enumerate() {
        let (token, site_origin, dev, keys) = (token.clone(), site_origin.clone(), dev.clone(), keys.clone());
        set.spawn(async move {
            if idx > 0 {
                tokio::time::sleep(MUX_STAGGER * idx as u32).await;
            }
            super::mux::MuxConn::connect(&ep, &token, &site_origin, &dev, &keys).await
        });
    }
    while let Some(joined) = set.join_next().await {
        if let Ok(Ok((mux, ctl))) = joined {
            tracing::info!(dev, kind = ?mux.path.kind, remote = %mux.path.remote, "经直连复用通道连上另一台电脑");
            let closed = mux.closed.clone();
            return Some(Arc::new(Link {
                closed,
                session: Mutex::new(None),
                ctl: Mutex::new(Some(ctl)),
                transport: Mutex::new(Some(Transport::Mux(mux))),
                probe: Default::default(),
                direct_fallback: false,
            }));
        }
    }
    None
}

/// 连接失败、关闭，或断开超过 [`DISCONNECT_GRACE`] 时标记为关闭（下一个请求重新建连）。
async fn watch_link(closed: CancellationToken, mut state: tokio::sync::watch::Receiver<PcState>, dev: String) {
    let why = loop {
        let st = *state.borrow_and_update();
        match st {
            PcState::Failed | PcState::Closed => break "failed",
            PcState::Disconnected => {
                let back = tokio::time::timeout(DISCONNECT_GRACE, state.wait_for(|s| *s == PcState::Connected)).await;
                if !matches!(back, Ok(Ok(_))) {
                    break "disconnected";
                }
                continue;
            }
            _ => {}
        }
        tokio::select! {
            _ = closed.cancelled() => break "closed",
            r = state.changed() => if r.is_err() { break "closed" },
        }
    };
    tracing::info!(dev, why, "到另一台电脑的连接关闭");
    closed.cancel();
}

/// 不转给那台电脑的请求头：连接相关、Host、Cookie（本机的访问码 Cookie）、来源（本机已经校验过，见 `gateway::to_peer`）、
/// 平台保留的 `x-ll-*`。
fn forward_header(name: &HeaderName) -> bool {
    let n = name.as_str();
    !(matches!(
        n,
        "host" | "connection" | "keep-alive" | "upgrade" | "te" | "trailer" | "transfer-encoding" | "proxy-connection" | "cookie" | "origin" | "referer"
    ) || n.starts_with("x-ll-")
        || n.starts_with("sec-websocket-"))
}

fn headers_json(h: &HeaderMap) -> Vec<Value> {
    h.iter().filter(|(k, _)| forward_header(k)).filter_map(|(k, v)| Some(json!([k.as_str(), v.to_str().ok()?]))).collect()
}

/// 等响应头超过期限（[`request_class`]）。
#[derive(Debug)]
struct Deadline;

impl std::fmt::Display for Deadline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("等那台电脑回应超时")
    }
}

impl std::error::Error for Deadline {}

fn failed(e: anyhow::Error) -> Response {
    if e.is::<Deadline>() {
        return LocalError::new("DEADLINE_EXCEEDED").into_response();
    }
    LinkError::Failed(e).response()
}

/// 本机后端直接调那台电脑的 JSON 接口（不是转发管理台的请求）：成功时解出响应，204 为 None；
/// 失败时把对方的错误码原样带回来。响应解不开时用 `bad_reply` 这个错误码。
pub async fn post_json<T: DeserializeOwned>(link: &Arc<Link>, path: &str, body: &impl Serialize, max: usize, bad_reply: &str) -> Result<Option<T>, LocalError> {
    let json = serde_json::to_vec(body).map_err(anyhow::Error::from)?;
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(crate::gateway::CLIENT_HEADER, "1")
        .body(Body::from(json))
        .map_err(anyhow::Error::from)?;
    let resp = http(link.clone(), req, path.to_string()).await;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), max).await.map_err(|_| LocalError::new("RTC_FAILED"))?;
    if status == StatusCode::NO_CONTENT {
        return Ok(None);
    }
    if status.is_success() {
        return serde_json::from_slice(&bytes).map(Some).map_err(|_| LocalError::new(bad_reply));
    }
    #[derive(Deserialize)]
    struct Wrapped {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        code: String,
        #[serde(default)]
        params: serde_json::Map<String, Value>,
    }
    match serde_json::from_slice::<Wrapped>(&bytes) {
        Ok(w) => Err(LocalError { status, code: w.error.code, params: w.error.params }),
        // 旧版本没有这个接口：路由没匹配上，回的不是我们的错误格式
        Err(_) if status == StatusCode::NOT_FOUND => Err(LocalError::not_found()),
        Err(_) => Err(LocalError::new("RTC_FAILED")),
    }
}

/// 转发一个 HTTP 请求。`path` 是去掉了 `__lldev` 的路径与查询。
pub async fn http(link: Arc<Link>, req: Request, path: String) -> Response {
    match http_inner(link, req, path).await {
        Ok(r) => r,
        Err(e) => failed(e),
    }
}

/// 等那台电脑回响应头的默认期限（页面没给 `X-LL-Deadline` 时）。
const DEFAULT_DEADLINE: Duration = Duration::from_secs(120);

/// 请求的优先级与期限：页面经 `X-LL-Prio` / `X-LL-Deadline`（毫秒）给，或由本机 mux 通道带来（[`crate::gateway`]）。
pub fn request_class(headers: &axum::http::HeaderMap) -> (Prio, Option<Duration>) {
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok());
    let prio = h(looklook_protocol::PRIO_HEADER).and_then(Prio::parse).unwrap_or_default();
    let deadline = h(looklook_protocol::DEADLINE_HEADER).and_then(|v| v.trim().parse::<u64>().ok()).filter(|ms| *ms > 0).map(Duration::from_millis);
    (prio, deadline)
}

async fn http_inner(link: Arc<Link>, req: Request, path: String) -> Result<Response> {
    let (parts, mut body) = req.into_parts();
    let (prio, deadline) = request_class(&parts.headers);
    let limit = deadline.unwrap_or(DEFAULT_DEADLINE);
    let mut ch = link.open(OpenMeta::new("r", prio, Some(limit)))?;
    ch.opened(OPEN_LIMIT).await?;
    // 文本类响应让那台电脑压缩后再发（bridge::gzip_worth），这边解开
    ch.send(&frame::ctl(&json!({ "t": "req", "m": parts.method.as_str(), "p": path, "h": headers_json(&parts.headers), "z": "gzip" })))?;
    while let Some(f) = body.frame().await {
        let f = f.map_err(|e| anyhow!("读取请求体失败：{e}"))?;
        let Ok(data) = f.into_data() else { continue };
        for c in data.chunks(frame::CHUNK) {
            ch.send(&frame::data(false, false, c))?;
            while ch.congested() {
                match ch.event().await {
                    Some(DcEvent::Low) => break,
                    Some(_) => {}
                    None => bail!("通道在上传时关闭"),
                }
            }
        }
    }
    ch.send(&frame::ctl(&json!({ "t": "end" })))?;

    let head = tokio::time::timeout(limit, async {
        loop {
            let m = ch.recv().await.context("那台电脑没有回应")?;
            if let Some(Frame::Ctl(v)) = frame::parse(&m) {
                match frame::kind(&v) {
                    "res" => return Ok::<_, anyhow::Error>(v),
                    "err" => bail!("那台电脑处理请求出错"),
                    _ => {}
                }
            }
        }
    })
    .await
    .map_err(|_| {
        ch.cancel("deadline");
        anyhow!(Deadline)
    })??;
    let status = head.get("s").and_then(Value::as_u64).and_then(|s| StatusCode::from_u16(s as u16).ok()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut resp = Response::builder().status(status);
    for kv in head.get("h").and_then(Value::as_array).into_iter().flatten() {
        let (Some(k), Some(v)) = (kv.get(0).and_then(Value::as_str), kv.get(1).and_then(Value::as_str)) else { continue };
        let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) else { continue };
        if matches!(k.as_str(), "connection" | "keep-alive" | "transfer-encoding" | "upgrade") {
            continue;
        }
        resp = resp.header(k, v);
    }
    // 响应体：交给一个任务从通道里读，读到 `end` 为止；管理台放弃了（不再读）就关掉通道。
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let mut pipe = Pipe { ch, _link: link };
    let mut gz = (head.get("z").and_then(Value::as_str) == Some("gzip")).then(|| flate2::write::GzDecoder::new(Vec::new()));
    tokio::spawn(async move {
        use std::io::Write;
        loop {
            let Some(m) = pipe.ch.recv().await else {
                let _ = tx.send(Err(std::io::Error::other("连接中断"))).await;
                return;
            };
            match frame::parse(&m) {
                Some(Frame::Data { data, .. }) => {
                    let out = match &mut gz {
                        Some(z) => match z.write_all(data) {
                            Ok(()) => Bytes::from(std::mem::take(z.get_mut())),
                            Err(e) => {
                                let _ = tx.send(Err(e)).await;
                                return;
                            }
                        },
                        None => Bytes::copy_from_slice(data),
                    };
                    if !out.is_empty() && tx.send(Ok(out)).await.is_err() {
                        return;
                    }
                }
                Some(Frame::Ctl(v)) if frame::kind(&v) == "end" => {
                    if let Some(z) = gz.take() {
                        let last = z.finish().map(Bytes::from);
                        if !matches!(&last, Ok(b) if b.is_empty()) {
                            let _ = tx.send(last).await;
                        }
                    }
                    return;
                }
                Some(Frame::Ctl(v)) if frame::kind(&v) == "err" => {
                    let _ = tx.send(Err(std::io::Error::other("响应体出错"))).await;
                    return;
                }
                _ => {}
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) });
    Ok(resp.body(Body::from_stream(stream))?)
}

/// 转发一个 WebSocket（终端）：先在通道上和那台电脑握手，成功了再回 101。
pub async fn websocket(link: Arc<Link>, mut req: Request, path: String) -> Response {
    let Some(key) = req.headers().get(header::SEC_WEBSOCKET_KEY).cloned() else { return StatusCode::BAD_REQUEST.into_response() };
    let protos: Vec<String> = req
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let upgrade = hyper::upgrade::on(&mut req);
    let open = async {
        let mut ch = link.open(OpenMeta::new("w", Prio::Interactive, None))?;
        ch.opened(OPEN_LIMIT).await?;
        ch.send(&frame::ctl(&json!({ "t": "ws", "p": path, "proto": protos })))?;
        loop {
            let m = ch.recv().await.context("那台电脑没有回应")?;
            if let Some(Frame::Ctl(v)) = frame::parse(&m) {
                match frame::kind(&v) {
                    "open" => return Ok::<_, anyhow::Error>(Ok((ch, v.get("proto").and_then(Value::as_str).unwrap_or("").to_string()))),
                    "close" => return Ok(Err(v.get("code").and_then(Value::as_u64).unwrap_or(1011) as u16)),
                    _ => {}
                }
            }
        }
    };
    let (ch, proto) = match open.await {
        Ok(Ok(r)) => r,
        // 握手被拒（终端不存在、没有权限等）：HTTP 状态码照搬，其他当作网关错误
        Ok(Err(code)) => return StatusCode::from_u16(code).ok().filter(|s| s.as_u16() < 600 && s.as_u16() >= 400).unwrap_or(StatusCode::BAD_GATEWAY).into_response(),
        Err(e) => return failed(e),
    };
    let mut resp = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, tungstenite::handshake::derive_accept_key(key.as_bytes()));
    if !proto.is_empty() {
        resp = resp.header(header::SEC_WEBSOCKET_PROTOCOL, proto);
    }
    let pipe = Pipe { ch, _link: link };
    tokio::spawn(async move {
        match upgrade.await {
            Ok(io) => {
                let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(hyper_util::rt::TokioIo::new(io), Role::Server, None).await;
                if let Err(e) = pump(ws, pipe).await {
                    tracing::debug!(error = %format!("{e:#}"), "转发的 WebSocket 结束");
                }
            }
            Err(e) => tracing::debug!(error = %e, "WebSocket 升级失败"),
        }
    });
    resp.body(Body::empty()).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn pump<S>(mut ws: tokio_tungstenite::WebSocketStream<S>, mut pipe: Pipe) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let ch = &mut pipe.ch;
    let (mut buf, mut buf_text) = (Vec::new(), false);
    let mut writable = true;
    loop {
        tokio::select! {
            ev = ch.event() => match ev {
                Some(DcEvent::Msg(m)) => match frame::parse(&m) {
                    Some(Frame::Data { text, more, data }) => {
                        if buf.is_empty() {
                            buf_text = text;
                        }
                        buf.extend_from_slice(data);
                        if !more {
                            let msg = std::mem::take(&mut buf);
                            let msg = if buf_text { Message::Text(String::from_utf8(msg).context("文本消息不是 UTF-8")?.into()) } else { Message::Binary(msg.into()) };
                            ws.send(msg).await?;
                        }
                    }
                    Some(Frame::Ctl(v)) if frame::kind(&v) == "close" => {
                        let _ = ws.close(None).await;
                        return Ok(());
                    }
                    _ => {}
                },
                Some(DcEvent::Low) => writable = true,
                Some(DcEvent::Open) => {}
                Some(DcEvent::Closed) | None => {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
            },
            m = ws.next(), if writable => {
                let (text, bytes): (bool, Bytes) = match m {
                    Some(Ok(Message::Text(t))) => (true, Bytes::from(t)),
                    Some(Ok(Message::Binary(b))) => (false, b),
                    Some(Ok(Message::Close(_))) | None => {
                        let _ = ch.send(&frame::ctl(&json!({ "t": "close" })));
                        return Ok(());
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => {
                        let _ = ch.send(&frame::ctl(&json!({ "t": "close" })));
                        bail!("WebSocket 出错：{e}");
                    }
                };
                for f in frame::split(text, &bytes) {
                    ch.send(&f)?;
                }
                writable = !ch.congested();
            }
        }
    }
}

/// 终端地址上管理台给的 `__lldev`（终端所在的电脑）：取出来，返回去掉它之后的路径与查询。
pub fn take_device_hint(path_and_query: &str) -> (String, Option<String>) {
    let Some((path, query)) = path_and_query.split_once('?') else { return (path_and_query.to_string(), None) };
    let mut hint = None;
    let rest: Vec<&str> = query
        .split('&')
        .filter(|kv| {
            if let Some(v) = kv.strip_prefix("__lldev=") {
                hint = Some(v.to_string());
                false
            } else {
                !kv.is_empty()
            }
        })
        .collect();
    let out = if rest.is_empty() { path.to_string() } else { format!("{path}?{}", rest.join("&")) };
    (out, hint.filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')))
}

/// 路径里的终端 id：`/i/{id}…` 或 `/api/instances/{id}…`。
pub fn terminal_of(path: &str) -> Option<&str> {
    let clean = path.split('?').next()?;
    if let Some(rest) = clean.strip_prefix("/api/instances/") {
        let id = rest.split('/').next()?;
        // 这些是设备级子路径，不是终端号，不能写进跨设备/共享电脑路由表。
        if matches!(id, "archived" | "events" | "idle") {
            return None;
        }
        return (!id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())).then_some(id);
    }
    let rest = clean.strip_prefix("/i/")?;
    let id = rest.split('/').next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 网络变了：冷却中的电脑全部回到空闲、失败计数清零；`states()` 如实反映。
    #[test]
    fn network_change_clears_cooldowns() {
        let ob = Outbound::default();
        let t = Arc::new(Target { st: tokio::sync::watch::channel(TStateBox::default()).0, fails: 5.into() });
        t.st.send_replace(TStateBox(TState::Down { until: Instant::now() + Duration::from_secs(30), err: LocalError::new("RTC_FAILED"), offline: false }));
        lock(&ob.targets).insert("devb".into(), t.clone());
        let s = ob.states();
        assert_eq!((s["devb"]["state"].as_str(), s["devb"]["code"].as_str()), (Some("down"), Some("RTC_FAILED")));
        assert!(s["devb"]["retry_in_ms"].as_u64().unwrap() > 20_000);
        ob.network_changed();
        assert_eq!(ob.states()["devb"]["state"], "idle");
        assert_eq!(t.fails.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn device_hint_and_terminal() {
        assert_eq!(take_device_hint("/i/abc/?__lldev=d1"), ("/i/abc/".into(), Some("d1".into())));
        assert_eq!(take_device_hint("/i/abc/ws?a=1&__lldev=d1&b=2"), ("/i/abc/ws?a=1&b=2".into(), Some("d1".into())));
        assert_eq!(take_device_hint("/api/x?y=1"), ("/api/x?y=1".into(), None));
        assert_eq!(take_device_hint("/i/abc/?__lldev=a%2Fb").1, None, "只接受设备 id 的字符");
        assert_eq!(terminal_of("/i/abcd2345/ws"), Some("abcd2345"));
        assert_eq!(terminal_of("/w/abcd2345/api/remote.mux"), None);
        assert_eq!(terminal_of("/api/instances/abcd2345/chat/events"), Some("abcd2345"));
        assert_eq!(terminal_of("/api/instances"), None);
        assert_eq!(terminal_of("/api/instances/archived"), None);
        assert_eq!(terminal_of("/api/instances/archived?limit=10"), None);
        assert_eq!(terminal_of("/api/instances/events"), None);
        assert_eq!(terminal_of("/api/instances/events?since=abc"), None);
        assert_eq!(terminal_of("/api/instances/idle"), None);
        assert_eq!(terminal_of("/api/instances/idle?all=1"), None);
        assert_eq!(terminal_of("/api/instances?x"), None);
        assert_eq!(terminal_of("/api/status"), None);
    }

    #[test]
    fn headers_kept_for_peer() {
        let mut h = HeaderMap::new();
        for (k, v) in [("content-type", "application/json"), ("x-looklook-client", "1"), ("cookie", "ll_access=x"), ("origin", "http://127.0.0.1:1234"), ("x-ll-device", "d2"), ("host", "127.0.0.1:1234")] {
            h.insert(HeaderName::from_static(k), HeaderValue::from_static(v));
        }
        let names: Vec<String> = headers_json(&h).iter().map(|kv| kv[0].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["content-type", "x-looklook-client"]);
    }
}

/// 两条真实的 PeerConnection 在本机回环上对接：发起方（本模块）经通道发请求，应答方用 `bridge` 交给路由。
#[cfg(test)]
mod loopback {
    use std::convert::Infallible;

    use axum::routing::{get, post};

    use super::*;
    use crate::rtc::bridge;

    async fn pair(router: axum::Router) -> Arc<Link> {
        pair_with(router, Default::default()).await
    }

    /// 应答方的终端会话表由调用方给：几条连接共用一张表，才能在新连接上续接旧连接上的终端。
    async fn pair_with(router: axum::Router, terms: Arc<crate::rtc::resume::Terms>) -> Arc<Link> {
        pair_transport(router, terms, false).await
    }

    async fn pair_transport(router: axum::Router, terms: Arc<crate::rtc::resume::Terms>, mux: bool) -> Arc<Link> {
        let (mut a, mut ctl) = Pc::offer(&[]).unwrap();
        let offer = a.local_offer(Duration::from_secs(3)).await.unwrap();
        let mut b = Pc::answer(&[], &offer).unwrap();
        let answer = b.local_answer(Duration::from_secs(3)).await.unwrap();
        a.set_answer(&answer).unwrap();
        let ctx = bridge::Ctx { router, host: "u.looklook.test".into(), origin: "http://u.looklook.test".into(), sid: "s".into(), device: "devb".into(), terms, rtc: std::sync::Weak::new(), expires: tokio::time::Instant::now() + Duration::from_secs(3600), local: None, org_ctx: None };
        tokio::spawn(async move {
            while let Some(ch) = b.incoming.recv().await {
                if ch.label == crate::rtc::probe::LABEL {
                    tokio::spawn(crate::rtc::probe::echo(ch));
                } else {
                    tokio::spawn(crate::rtc::serve_channel(ctx.clone(), ch));
                }
            }
            drop(b);
        });
        ctl.opened(Duration::from_secs(10)).await.unwrap();
        // 连上后两端选中的地址都在 SDP 里：本机回环是 host ⟷ host
        let path = a.path().expect("path");
        assert!(path.local.ends_with(" host") && path.remote.ends_with(" host"), "{path:?}");
        ctl.send(&frame::ctl(&json!({ "t": "hello", "proto": 1 }))).unwrap();
        let m = ctl.recv().await.unwrap();
        let Some(Frame::Ctl(v)) = frame::parse(&m) else { panic!("hello") };
        assert_eq!(v["dev"], "devb");
        let session = if mux {
            let session = open_m2(&mut a, Duration::from_secs(10)).await.expect("m2");
            tokio::time::timeout(Duration::from_secs(5), async {
                while !session.is_v2() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }).await.expect("LL-Mux v2");
            Some(session)
        } else {
            None
        };
        Arc::new(Link { closed: CancellationToken::new(), session: Mutex::new(session), ctl: Mutex::new(Some(ctl)), transport: Mutex::new(Some(Transport::Pc(a))), probe: Default::default(), direct_fallback: false })
    }

    // Real WebRTC and LL-Mux v2. A paused WASM download must leave the
    // connection available to the next interactive request.
    #[cfg(feature = "next-ui")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn next_wasm_stream_is_bounded_and_does_not_block_other_requests() {
        use crate::gateway::assets;
        use crate::rtc::llmux::WIN;
        use std::io::Read;
        let (path, raw, gzip) = assets::next_test_wasm();
        assert!(gzip.len() > WIN * 2);
        let router = axum::Router::new()
            .route("/ping", get(|| async { "ready" }))
            .fallback(assets::http_ui);
        let link = pair_transport(router, Default::default(), true).await;
        let mut ch = link.channel("r").unwrap();
        ch.opened(OPEN_LIMIT).await.unwrap();
        let req = json!({"t":"req","m":"GET","p":path,"h":[["accept-encoding","br, gzip"]],"z":"gzip"});
        ch.send(&frame::ctl(&req)).unwrap();
        ch.send(&frame::ctl(&json!({"t":"end"}))).unwrap();
        let res = tokio::time::timeout(Duration::from_secs(15), ctl_frame(&mut ch)).await.unwrap();
        assert_eq!(res["s"], 200);
        assert_eq!(res["z"], "gzip");
        let headers = res["h"].as_array().unwrap();
        assert!(headers.contains(&json!(["content-type", "application/wasm"])));
        assert!(headers.contains(&json!(["content-length", raw.len().to_string()])));
        assert!(!headers.iter().any(|h| h[0] == "content-encoding"));
        let queued = || lock(&link.session).as_ref().expect("m2 still open").queued_bytes();
        tokio::time::timeout(Duration::from_secs(8), async {
            while queued() < WIN - frame::CHUNK {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("first window");
        let ping = http(link.clone(), Request::get("/ping").body(Body::empty()).unwrap(), "/ping".into());
        let response = tokio::time::timeout(Duration::from_secs(5), ping).await.expect("ping while WASM reader paused");
        assert_eq!(response.into_body().collect().await.unwrap().to_bytes().as_ref(), b"ready");
        assert!(queued() <= WIN + frame::CHUNK, "queued {} bytes", queued());
        let mut received = vec![];
        tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let frame = ch.recv().await.expect("response body");
                match frame::parse(&frame) {
                    Some(Frame::Data { data, .. }) => received.extend_from_slice(data),
                    Some(Frame::Ctl(v)) if v["t"] == "end" => break,
                    _ => panic!("unexpected frame"),
                }
            }
        }).await.expect("WASM transfer");
        assert!(received == gzip, "wire format must match the bundled gzip");
        let mut unpacked = vec![];
        flate2::read::GzDecoder::new(received.as_slice()).read_to_end(&mut unpacked).unwrap();
        assert!(unpacked == raw);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn requests_cross_the_channel() {
        let big = vec![b'x'; 300 * 1024];
        let big2 = big.clone();
        let router = axum::Router::new()
            .route("/api/echo", post(|h: HeaderMap, body: Bytes| async move { (StatusCode::CREATED, [("x-got-client", h.get("x-looklook-client").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default())], body) }))
            .route("/api/big", get(move || async move { big2.clone() }));
        let link = pair(router).await;

        let req = Request::builder().method("POST").uri("/api/echo").header("x-looklook-client", "1").header("cookie", "secret").body(Body::from("hello")).unwrap();
        let r = http(link.clone(), req, "/api/echo".into()).await;
        assert_eq!(r.status(), StatusCode::CREATED);
        assert_eq!(r.headers()["x-got-client"], "1");
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes(), "hello");

        // 大的响应体分成多帧
        let r = http(link.clone(), Request::get("/api/big").body(Body::empty()).unwrap(), "/api/big".into()).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes().len(), big.len());

        // 大的请求体
        let req = Request::builder().method("POST").uri("/api/echo").body(Body::from(big.clone())).unwrap();
        let r = http(link.clone(), req, "/api/echo".into()).await;
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes().len(), big.len());
    }

    /// 从另一台电脑导入宠物（pet_transfer.rs）：导出的 zip 过通道，这边装好；没有的宠物报找不到，旧版本（没有接口）报 PET_PEER_OLD
    #[tokio::test(flavor = "multi_thread")]
    async fn pet_pack_crosses_the_channel() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        crate::pets::tests::min_pack(src.path());
        // 加一个大一点的文件：要分很多帧
        let id = crate::pets::import_path(a.path(), src.path()).unwrap().id;
        std::fs::write(crate::pets::local_dir(a.path()).join(&id).join("big.bin"), vec![7u8; 3 << 20]).unwrap();
        let home = a.path().to_path_buf();
        let router = axum::Router::new().route(
            "/api/pets/local/{id}/export",
            get(move |axum::extract::Path(id): axum::extract::Path<String>| {
                let home = home.clone();
                async move { crate::pet_transfer::export_response(home, id).await.map_err(|e| e.into_response()) }
            }),
        );
        let link = pair(router).await;
        let p = crate::pet_transfer::download(link.clone(), b.path(), "k", "deva", &id).await.unwrap();
        assert_eq!(p.id, id);
        let dir = crate::pets::local_dir(b.path()).join(&id);
        assert_eq!(std::fs::read(dir.join("big.bin")).unwrap().len(), 3 << 20);
        assert!(std::fs::read_to_string(dir.join(".origin.json")).unwrap().contains("deva"));
        let e = crate::pet_transfer::download(link.clone(), b.path(), "k", "deva", "nope").await.unwrap_err();
        assert_eq!(e.code, "NOT_FOUND");
        let old = pair(axum::Router::new()).await;
        let e = crate::pet_transfer::download(old, b.path(), "k", "deva", &id).await.unwrap_err();
        assert_eq!(e.code, "PET_PEER_OLD");
    }

    fn text_router() -> (axum::Router, String) {
        let text: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let t = text.clone();
        let router = axum::Router::new()
            .route("/api/text", get(move || async move { t.clone() }))
            .route("/api/small", get(|| async { "ok" }))
            .route("/api/sse", get(|| async { ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(futures_util::stream::iter([Ok::<_, Infallible>("data: 1\n\n".repeat(200))]))) }));
        (router, text)
    }
    /// 发起方要了 gzip：文本响应压缩后过通道，这边解开，内容与长度不变。
    #[tokio::test(flavor = "multi_thread")]
    async fn text_responses_are_gzipped() {
        let (router, text) = text_router();
        let link = pair(router).await;
        let r = http(link.clone(), Request::get("/api/text").body(Body::empty()).unwrap(), "/api/text".into()).await;
        assert_eq!(r.headers()[header::CONTENT_LENGTH], text.len().to_string().as_str());
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes(), text.as_bytes());

        // 通道上：res 帧带 z，数据比原文小得多；小的、SSE 不压
        let fetch = |p: &'static str| {
            let link = link.clone();
            async move {
                let mut ch = link.channel("r").unwrap();
                ch.opened(OPEN_LIMIT).await.unwrap();
                ch.send(&frame::ctl(&json!({ "t": "req", "m": "GET", "p": p, "h": [], "z": "gzip" }))).unwrap();
                ch.send(&frame::ctl(&json!({ "t": "end" }))).unwrap();
                let res = ctl_frame(&mut ch).await;
                let mut n = 0;
                loop {
                    match frame::parse(&ch.recv().await.unwrap()) {
                        Some(Frame::Data { data, .. }) => n += data.len(),
                        Some(Frame::Ctl(v)) if v["t"] == "end" => break,
                        _ => {}
                    }
                }
                (res, n)
            }
        };
        let (res, n) = fetch("/api/text").await;
        assert_eq!(res["z"], "gzip");
        assert!(n < text.len() / 4, "{n}");
        let (res, n) = fetch("/api/small").await;
        assert!(res.get("z").is_none());
        assert_eq!(n, 2);
        let (res, _) = fetch("/api/sse").await;
        assert!(res.get("z").is_none(), "SSE 不压缩");
    }

    /// 测试用的 WebSocket 回显（那台电脑上的终端）：子协议 tty。
    async fn echo_ws(mut req: Request) -> Response {
        let key = req.headers()[header::SEC_WEBSOCKET_KEY].clone();
        let upgrade = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            let io = upgrade.await.unwrap();
            let mut ws = tokio_tungstenite::WebSocketStream::from_raw_socket(hyper_util::rt::TokioIo::new(io), Role::Server, None).await;
            while let Some(Ok(m)) = ws.next().await {
                if m.is_close() {
                    break;
                }
                ws.send(m).await.unwrap();
            }
        });
        Response::builder()
            .status(StatusCode::SWITCHING_PROTOCOLS)
            .header(header::CONNECTION, "upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_ACCEPT, tungstenite::handshake::derive_accept_key(key.as_bytes()))
            .header(header::SEC_WEBSOCKET_PROTOCOL, "tty")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn websocket_crosses_the_channel() {
        use tungstenite::client::IntoClientRequest;
        let link = pair(axum::Router::new().route("/i/abc/ws", get(echo_ws))).await;
        // 本机这边：一个只做转发的服务
        let app = axum::Router::new().fallback(move |req: Request| {
            let link = link.clone();
            async move { websocket(link, req, "/i/abc/ws".into()).await }
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let mut req = format!("ws://{addr}/i/abc/ws").into_client_request().unwrap();
        req.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("tty"));
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut ws, resp) = tokio_tungstenite::client_async(req, tcp).await.unwrap();
        assert_eq!(resp.headers()[header::SEC_WEBSOCKET_PROTOCOL], "tty");
        ws.send(Message::Text("hi".into())).await.unwrap();
        assert_eq!(ws.next().await.unwrap().unwrap(), Message::Text("hi".into()));
        let big = vec![7u8; 200 * 1024];
        ws.send(Message::Binary(big.clone().into())).await.unwrap();
        assert_eq!(ws.next().await.unwrap().unwrap().into_data().len(), big.len());
        ws.close(None).await.unwrap();
    }

    async fn ctl_frame(ch: &mut Channel) -> Value {
        loop {
            if let Some(Frame::Ctl(v)) = frame::parse(&ch.recv().await.expect("frame")) {
                return v;
            }
        }
    }

    async fn data_frame(ch: &mut Channel) -> Vec<u8> {
        loop {
            match frame::parse(&ch.recv().await.expect("frame")) {
                Some(Frame::Data { data, .. }) => return data.to_vec(),
                Some(Frame::Ctl(v)) => panic!("unexpected {v}"),
                None => {}
            }
        }
    }

    /// 通道断了，终端会话还在：经另一条连接续接，没送到的输出重发，之前的输入不重复。
    #[tokio::test(flavor = "multi_thread")]
    async fn terminal_resumes_on_a_new_connection() {
        let terms: Arc<crate::rtc::resume::Terms> = Default::default();
        let router = axum::Router::new().route("/i/abc/ws", get(echo_ws));
        let first = pair_with(router.clone(), terms.clone()).await;
        let mut ch = first.channel("w").unwrap();
        ch.opened(OPEN_LIMIT).await.unwrap();
        ch.send(&frame::ctl(&json!({ "t": "ws", "p": "/i/abc/ws", "proto": ["tty"], "resume": true }))).unwrap();
        let open = ctl_frame(&mut ch).await;
        assert_eq!(open["t"], "open");
        let key = open["resume"].as_str().expect("resume key").to_string();
        ch.send(&frame::data(true, false, b"a")).unwrap();
        assert_eq!(data_frame(&mut ch).await, b"a");
        // 发了 b，回显还没读到通道就断了：浏览器只收到 1 条
        ch.send(&frame::data(true, false, b"b")).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(ch);
        first.closed.cancel();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(terms.count(), 1, "parked");

        let second = pair_with(router, terms.clone()).await;
        // 令牌不对
        let mut bad = second.channel("w").unwrap();
        bad.opened(OPEN_LIMIT).await.unwrap();
        bad.send(&frame::ctl(&json!({ "t": "resume", "k": "nope", "rx": 1 }))).unwrap();
        assert_eq!(ctl_frame(&mut bad).await["t"], "close");

        let mut ch = second.channel("w").unwrap();
        ch.opened(OPEN_LIMIT).await.unwrap();
        ch.send(&frame::ctl(&json!({ "t": "resume", "k": key, "rx": 1 }))).unwrap();
        let resumed = ctl_frame(&mut ch).await;
        assert_eq!(resumed, json!({ "t": "resumed", "rx": 2 }));
        assert_eq!(data_frame(&mut ch).await, b"b", "replayed");
        ch.send(&frame::data(true, false, b"c")).unwrap();
        assert_eq!(data_frame(&mut ch).await, b"c");

        // 浏览器主动关闭：会话结束
        ch.send(&frame::ctl(&json!({ "t": "close" }))).unwrap();
        for _ in 0..50 {
            if terms.count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(terms.count(), 0);
    }

    /// WebRTC DataChannel + 断线续传（resume）+ 重连在 tty-zstd 压缩下的端到端验证：
    /// - 经 DataChannel 握手协商 `tty-zstd`；
    /// - 断线期间压缩输出进 Outbox，续接后从断点重发，同一 zstd 流式解码器连续解出原文；
    /// - 新开连接后两端同步重建压缩/解压上下文。
    #[tokio::test(flavor = "multi_thread")]
    async fn terminal_zstd_crosses_rtc_and_resumes() {
        use std::collections::VecDeque;
        use std::io::Read;

        #[derive(Default)]
        struct BufReaderQueue(VecDeque<u8>);
        impl Read for BufReaderQueue {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.0.is_empty() {
                    return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "empty"));
                }
                let n = out.len().min(self.0.len());
                for slot in &mut out[..n] {
                    *slot = self.0.pop_front().unwrap();
                }
                Ok(n)
            }
        }
        fn decode_one(dec: &mut zstd::stream::read::Decoder<'_, std::io::BufReader<BufReaderQueue>>, frame: &[u8], expected: &[u8]) {
            assert_eq!(frame.first(), Some(&b'0'), "expected OUTPUT prefix");
            dec.get_mut().get_mut().0.extend(&frame[1..]);
            let mut out = Vec::with_capacity(expected.len());
            let mut tmp = [0u8; 4096];
            while out.len() < expected.len() {
                let n = dec.read(&mut tmp).expect("zstd chunk should be flushed completely");
                assert!(n > 0);
                out.extend_from_slice(&tmp[..n]);
            }
            assert_eq!(out, expected);
        }

        // 本机模拟 ttyd（只认 `tty`，回显收到的二进制消息）
        let ttyd_app = axum::Router::new().route("/i/abc/ws", get(echo_ws));
        let ttyd_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ttyd_port = ttyd_l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(ttyd_l, ttyd_app).await.unwrap() });

        let http_client = crate::gateway::proxy::client();
        let router = axum::Router::new().route(
            "/i/abc/ws",
            get(move |req: Request| {
                let http_client = http_client.clone();
                async move {
                    let opts = crate::gateway::proxy::Opts {
                        auth: None,
                        inject: None,
                        terminal: true,
                        on_input: None,
                        keep: None,
                    };
                    crate::gateway::proxy::forward_inner(&http_client, req, ttyd_port, opts, true).await
                }
            }),
        );

        let terms: Arc<crate::rtc::resume::Terms> = Default::default();
        let first = pair_with(router.clone(), terms.clone()).await;
        let mut ch = first.channel("w").unwrap();
        ch.opened(OPEN_LIMIT).await.unwrap();
        ch.send(&frame::ctl(&json!({ "t": "ws", "p": "/i/abc/ws", "proto": ["tty-zstd", "tty"], "resume": true }))).unwrap();
        let open = ctl_frame(&mut ch).await;
        assert_eq!(open["t"], "open");
        assert_eq!(open["proto"], crate::gateway::term_zstd::SUBPROTOCOL);
        let key = open["resume"].as_str().expect("resume key").to_string();

        let mut dec = zstd::stream::read::Decoder::new(BufReaderQueue::default()).unwrap();
        // 第 1 条消息（rx = 0 -> 1）
        ch.send(&frame::data(false, false, b"0first-chunk-before-drop\r\n")).unwrap();
        let got1 = data_frame(&mut ch).await;
        decode_one(&mut dec, &got1, b"first-chunk-before-drop\r\n");

        // 第 2 条消息发出后还没收完就断线，应留在 Outbox 中
        ch.send(&frame::data(false, false, b"0second-chunk-during-drop\r\n")).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(ch);
        first.closed.cancel();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(terms.count(), 1, "parked");

        // 新建 PeerConnection 续接（rx = 1）：同一解码器继续解出第 2 条与续接后的第 3 条
        let second = pair_with(router.clone(), terms.clone()).await;
        let mut ch = second.channel("w").unwrap();
        ch.opened(OPEN_LIMIT).await.unwrap();
        ch.send(&frame::ctl(&json!({ "t": "resume", "k": key, "rx": 1 }))).unwrap();
        assert_eq!(ctl_frame(&mut ch).await, json!({ "t": "resumed", "rx": 2 }));
        let got2 = data_frame(&mut ch).await;
        decode_one(&mut dec, &got2, b"second-chunk-during-drop\r\n");

        ch.send(&frame::data(false, false, b"0third-chunk-after-resume\r\n")).unwrap();
        let got3 = data_frame(&mut ch).await;
        decode_one(&mut dec, &got3, b"third-chunk-after-resume\r\n");

        ch.send(&frame::ctl(&json!({ "t": "close" }))).unwrap();

        // 彻底重连（新建 WS）：服务端重建压缩上下文，客户端用全新的解码器正常解码
        let mut ch2 = second.channel("w").unwrap();
        ch2.opened(OPEN_LIMIT).await.unwrap();
        ch2.send(&frame::ctl(&json!({ "t": "ws", "p": "/i/abc/ws", "proto": ["tty-zstd", "tty"], "resume": false }))).unwrap();
        let open2 = ctl_frame(&mut ch2).await;
        assert_eq!(open2["proto"], crate::gateway::term_zstd::SUBPROTOCOL);
        let mut dec2 = zstd::stream::read::Decoder::new(BufReaderQueue::default()).unwrap();
        ch2.send(&frame::data(false, false, b"0fresh-context-after-reconnect\r\n")).unwrap();
        let got_fresh = data_frame(&mut ch2).await;
        decode_one(&mut dec2, &got_fresh, b"fresh-context-after-reconnect\r\n");
        ch2.send(&frame::ctl(&json!({ "t": "close" }))).unwrap();
    }
}

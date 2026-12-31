//! 多路径接收端（`LL-MP v1` → `LL-Mux v2` → `bridge::serve_mux`）：
//!
//! - `GET /_ll/relay/fast`（经 `looklook-server` 轻中继快道转来，凭 `Extension<Remote>` 鉴权）；
//! - `GET /__looklook/mp?g=<票据>`（经本机回环 / 局域网 TLS / 公网 HTTPS 反代直连，凭 `DirectGrant` 鉴权）；
//! - WebRTC DataChannel `mp`（浏览器或移动端建好 P2P 后原子热切入同一 `SessionId`）。
//!
//! 三条入口共享 `app.rtc.mp`（[`MultipathRegistry`]）：
//! - 新 `SessionId` 到达时，启动一条挂在 `MultipathSession` 上的 `LL-Mux v2` 会话并桥接到本机路由；
//! - 已有 `SessionId` 从更高优先级物理路径（如 `DirectWss` / `WebRtc`）附着时，`accept_pipe` 自动完成原子热切换与未确认帧重放，
//!   上层 SSE / HTTP / 终端 WebSocket 全程零断线、零丢包。

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::{Extension, FromRequestParts, Request, State, WebSocketUpgrade};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use looklook_protocol::multipath::PathKind;
use looklook_transport::{MultipathSession, PhysicalPipe, PipeError, ServerAxumWsPipe};
use tokio::sync::{mpsc, Mutex};
use tokio_util::sync::CancellationToken;

use super::bridge;
use super::llmux::{Session, Side};
use super::peer::{Channel, DcEvent};
use crate::gateway::{remote::Remote, App};

const DEFAULT_RELAY_TTL: Duration = Duration::from_secs(24 * 3600);

fn reject(status: StatusCode, why: &'static str) -> Response {
    tracing::debug!(why, "多路径传输被拒绝");
    (status, axum::Json(serde_json::json!({ "error": why }))).into_response()
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
}

/// `GET /_ll/relay/fast`：经平台轻中继快道转来的 WebSocket（已过远程入口鉴权）。
pub async fn fast_relay_entry(
    State(app): State<App>,
    remote: Option<Extension<Remote>>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(Extension(remote)) = remote else {
        return reject(StatusCode::NOT_FOUND, "not_remote");
    };
    let Some(sess) = app.account.session() else {
        return reject(StatusCode::UNAUTHORIZED, "not_logged_in");
    };
    let gate = app.account.gate();
    if !gate.allowed() {
        return reject(StatusCode::FORBIDDEN, gate.reject_code());
    }
    let sid = remote.sid.clone();
    let host = remote.host.clone();
    let origin = format!("https://{host}");
    let device = sess.device_id.clone();
    let org_ctx = remote.org_ctx.clone();

    ws.on_upgrade(move |socket| async move {
        let pipe = ServerAxumWsPipe::new(PathKind::RelayFast, socket);
        match app.rtc.mp.accept_pipe(pipe).await {
            Ok((mp_session, is_new)) => {
                tracing::info!(
                    sid = %sid,
                    is_new,
                    path = "relay_fast",
                    "多路径物理管道已附着"
                );
                if is_new {
                    let mp_sid = mp_session.session_id();
                    let (id, cancel) = app.rtc.add(&sid, "");
                    app.rtc.set_connected(id);
                    let ctx = bridge::Ctx {
                        router: crate::gateway::router(app.clone()),
                        host,
                        origin,
                        sid: sid.clone(),
                        device,
                        terms: app.rtc.terms.clone(),
                        rtc: Arc::downgrade(&app.rtc),
                        expires: tokio::time::Instant::now() + DEFAULT_RELAY_TTL,
                        local: None,
                        org_ctx,
                    };
                    let why = serve_multipath_session(mp_session, ctx, cancel, DEFAULT_RELAY_TTL).await;
                    tracing::info!(%sid, why, "多路径逻辑会话关闭");
                    app.rtc.mp.remove(&mp_sid).await;
                    app.rtc.remove(id);
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "多路径轻中继握手失败");
            }
        }
    })
}

/// `GET /__looklook/mp?g=<票据>`：直连多路径 WebSocket（本机回环 / 局域网 TLS / 公网 HTTPS 反代）。
pub async fn direct_mp_entry(
    app: &App,
    ip: IpAddr,
    tls: bool,
    https_proxy: bool,
    req: Request,
) -> Response {
    let (mut parts, _body) = req.into_parts();
    let h = &parts.headers;
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let own = if tls || https_proxy {
        format!("https://{host}")
    } else {
        format!("http://{host}")
    };
    let token = parts
        .uri
        .query()
        .and_then(|q| query_param(q, "g"))
        .unwrap_or("")
        .to_string();
    let g = match app.direct.check_grant(&app.account, ip, &own, &token, "site") {
        Ok(g) => g,
        Err(why) => return reject(StatusCode::FORBIDDEN, why),
    };
    if g.host.is_empty() || g.site.is_empty() {
        return reject(StatusCode::FORBIDDEN, "no_site");
    }
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(_) => return reject(StatusCode::BAD_REQUEST, "not_websocket"),
    };

    let ttl = Duration::from_millis((g.abs_exp - app.account.clock.now_ms()).max(0) as u64);
    let org_ctx = g.org.clone().map(|org_id| crate::actor::OrgSessionCtx {
        user_id: g.uid.clone(),
        org_id,
        team_roles: g.team_roles.clone(),
    });
    let app = app.clone();
    ws.on_upgrade(move |socket| async move {
        let pipe = ServerAxumWsPipe::new(PathKind::DirectWss, socket);
        match app.rtc.mp.accept_pipe(pipe).await {
            Ok((mp_session, is_new)) => {
                tracing::info!(
                    sid = %g.sid,
                    %ip,
                    is_new,
                    path = "direct_wss",
                    "多路径直连管道已附着"
                );
                if is_new {
                    let mp_sid = mp_session.session_id();
                    let (id, cancel) = app.rtc.add(&g.sid, "");
                    app.rtc.set_connected(id);
                    let ctx = bridge::Ctx {
                        router: crate::gateway::router(app.clone()),
                        host: g.host.clone(),
                        origin: g.site.clone(),
                        sid: g.sid.clone(),
                        device: g.dev.clone(),
                        terms: app.rtc.terms.clone(),
                        rtc: Arc::downgrade(&app.rtc),
                        expires: tokio::time::Instant::now() + ttl,
                        local: None,
                        org_ctx,
                    };
                    let why = serve_multipath_session(mp_session, ctx, cancel, ttl).await;
                    tracing::info!(sid = %g.sid, why, "多路径直连逻辑会话关闭");
                    app.rtc.mp.remove(&mp_sid).await;
                    app.rtc.remove(id);
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "多路径直连握手失败");
            }
        }
    })
}

async fn serve_multipath_session(
    mp_session: MultipathSession,
    ctx: bridge::Ctx,
    cancel: CancellationToken,
    ttl: Duration,
) -> &'static str {
    let (session, accepted, mut task) = Session::over_multipath(mp_session, Side::Server, true);
    let Some(mut accepted) = accepted else {
        return "closed";
    };
    let mut tasks = tokio::task::JoinSet::new();
    let expires = tokio::time::sleep(ttl);
    tokio::pin!(expires);
    let why = loop {
        tokio::select! {
            _ = cancel.cancelled() => break "closed",
            _ = &mut expires => break "session_expired",
            r = &mut task => break r.unwrap_or("disconnected"),
            Some(ch) = accepted.recv() => {
                tasks.spawn(bridge::serve_mux(ctx.clone(), ch, None));
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    };
    tasks.shutdown().await;
    session.close();
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    why
}

static NEXT_DC_PIPE_ID: AtomicU64 = AtomicU64::new(1 << 48);

/// 把 WebRTC DataChannel（`mp`）包装成 `PhysicalPipe`，接入 `app.rtc.mp` 实现与 WSS/中继的无缝热切换。
pub(crate) struct DcPhysicalPipe {
    id: u64,
    out_tx: mpsc::Sender<Bytes>,
    in_rx: Mutex<mpsc::Receiver<Bytes>>,
    closed: Arc<AtomicBool>,
    cancel: CancellationToken,
}

impl DcPhysicalPipe {
    pub(crate) fn new(mut ch: Channel) -> Arc<Self> {
        let id = NEXT_DC_PIPE_ID.fetch_add(1, Ordering::Relaxed);
        let (out_tx, mut out_rx) = mpsc::channel::<Bytes>(64);
        let (in_tx, in_rx) = mpsc::channel::<Bytes>(64);
        let closed = Arc::new(AtomicBool::new(false));
        let cancel = CancellationToken::new();
        let closed_bg = Arc::clone(&closed);
        let cancel_bg = cancel.clone();

        tokio::spawn(async move {
            let mut pending: Option<Bytes> = None;
            loop {
                if let Some(frame) = pending.take() {
                    if ch.congested() {
                        tokio::select! {
                            _ = cancel_bg.cancelled() => break,
                            ev = ch.event() => match ev {
                                Some(DcEvent::Msg(m)) => {
                                    tokio::select! {
                                        _ = cancel_bg.cancelled() => break,
                                        r = in_tx.send(Bytes::from(m)) => {
                                            if r.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                    pending = Some(frame);
                                }
                                Some(DcEvent::Low) | Some(DcEvent::Open) => {
                                    pending = Some(frame);
                                }
                                Some(DcEvent::Closed) | None => break,
                            },
                        }
                        continue;
                    }
                    if ch.send(&frame).is_err() {
                        break;
                    }
                    continue;
                }

                tokio::select! {
                    _ = cancel_bg.cancelled() => break,
                    ev = ch.event() => match ev {
                        Some(DcEvent::Msg(m)) => {
                            tokio::select! {
                                _ = cancel_bg.cancelled() => break,
                                r = in_tx.send(Bytes::from(m)) => {
                                    if r.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        Some(DcEvent::Low) | Some(DcEvent::Open) => {}
                        Some(DcEvent::Closed) | None => break,
                    },
                    msg = out_rx.recv() => match msg {
                        Some(frame) => {
                            if ch.congested() {
                                pending = Some(frame);
                            } else if ch.send(&frame).is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                }
            }
            closed_bg.store(true, Ordering::Release);
            drop(ch);
        });

        Arc::new(Self {
            id,
            out_tx,
            in_rx: Mutex::new(in_rx),
            closed,
            cancel,
        })
    }
}

#[async_trait]
impl PhysicalPipe for DcPhysicalPipe {
    fn kind(&self) -> PathKind {
        PathKind::WebRtc
    }

    fn id(&self) -> u64 {
        self.id
    }

    async fn send(&self, frame: Bytes) -> Result<(), PipeError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PipeError::Closed);
        }
        tokio::select! {
            _ = self.cancel.cancelled() => Err(PipeError::Closed),
            r = tokio::time::timeout(Duration::from_secs(5), self.out_tx.send(frame)) => match r {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => Err(PipeError::Closed),
                Err(_) => Err(PipeError::Timeout),
            },
        }
    }

    async fn recv(&self) -> Result<Bytes, PipeError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PipeError::Closed);
        }
        let mut rx = self.in_rx.lock().await;
        rx.recv().await.ok_or(PipeError::Closed)
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.cancel.cancel();
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

/// WebRTC DataChannel `mp` 入口：附着到 `app.rtc.mp`。
/// 若是新逻辑会话，单独 spawn 脱离当前 PeerConnection 的生命周期，使底层 WebRTC 断开后逻辑会话仍可被其他路径接管。
pub(crate) async fn accept_webrtc_channel(app: App, ctx: bridge::Ctx, ch: Channel) {
    let pipe = DcPhysicalPipe::new(ch);
    match app.rtc.mp.accept_pipe(pipe).await {
        Ok((mp_session, is_new)) => {
            tracing::info!(
                sid = %ctx.sid,
                is_new,
                path = "webrtc_mp",
                "多路径 WebRTC 管道已附着"
            );
            if is_new {
                let mp_sid = mp_session.session_id();
                let (id, cancel) = app.rtc.add(&ctx.sid, "");
                app.rtc.set_connected(id);
                let ttl = ctx.expires.saturating_duration_since(tokio::time::Instant::now());
                tokio::spawn(async move {
                    let sid = ctx.sid.clone();
                    let why = serve_multipath_session(mp_session, ctx, cancel, ttl).await;
                    tracing::info!(%sid, why, "多路径 WebRTC 逻辑会话关闭");
                    app.rtc.mp.remove(&mp_sid).await;
                    app.rtc.remove(id);
                });
            }
        }
        Err(e) => {
            tracing::debug!(sid = %ctx.sid, error = %e, "多路径 WebRTC 握手失败");
        }
    }
}

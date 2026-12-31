//! DataChannel → 本机路由（服务端 docs/06 §6.2、§8.1）。
//!
//! 每个 HTTP 请求或 WebSocket 占一条通道，首帧是控制帧：
//! - `{"t":"req","m":"GET","p":"/api/x","h":[[k,v],…]}`：之后是请求体分块，`{"t":"end"}` 结束。请求带上
//!   [`Access::Rtc`] 交给现有的 `gateway::router`（与远程入口同一套路由与检查）；回 `{"t":"res","s":…,"h":…}`、
//!   响应体分块、`{"t":"end"}`，然后关闭通道。浏览器提前关闭通道就是放弃这个请求，这边随之丢弃。
//!   首帧带 `"z":"gzip"` 时，文本类、长度已知的响应体压缩后再发，`res` 帧带 `"z":"gzip"`，由对端解开（[`gzip_worth`]）。
//! - `{"t":"ws","p":"/i/{id}/ws","proto":[…]}`：在内存里用 hyper 跑一条连接接到同一个路由上，再用 WebSocket 客户端
//!   握手，终端的口令、`ensure_attachable`、更新保护等都沿用 `gateway::terminal` 的逻辑。成功回 `{"t":"open","proto":…}`，
//!   失败回 `{"t":"close","code":…}`；之后每条 WebSocket 消息对应一条（大的拆成几帧）数据帧。首帧带 `"resume": true` 时
//!   `open` 帧带续接令牌，通道断了还能经新连接上的 `{"t":"resume",…}` 接回去（[`resume`](super::resume)）。
//! - `ctl` 通道：`{"t":"hello","proto":1}` 握手，回本机设备 id。另外（客户端 docs/REMOTE_UX_2026-11-07.md §5）：
//!   `{"t":"bg"}` 页面切到后台，这个子站会话的终端断开后多留一会儿（[`Terms::set_away`]）；`{"t":"fg"}` / hello 回到前台；
//!   `{"t":"drop","u":ice-ufrag}` 浏览器放弃了同一子站会话里的另一条连接（[`super::Rtc::drop_peer`]），马上释放。

use std::convert::Infallible;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use axum::body::Body;
use axum::http::{header, HeaderName, HeaderValue, Method, Request};
use axum::response::IntoResponse;
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{self, Message};

use super::frame::{self, Frame};
use super::peer::{Channel, DcEvent};
use super::resume::{self, In, Out, Port, Terms};
use crate::gateway::Access;

/// 一条 PeerConnection 上所有通道共用的上下文。
#[derive(Clone)]
pub struct Ctx {
    pub router: Router,
    /// 浏览器看到的稳定地址（`alice.looklook.example`），作为请求的 Host。
    pub host: String,
    /// 稳定地址的源（授权票据里平台签的）。
    pub origin: String,
    pub sid: String,
    pub device: String,
    /// 可续接的终端会话（属于整个 `Rtc`，不随这条连接结束）。
    pub terms: Arc<Terms>,
    /// 用来释放浏览器放弃的连接（ctl 上的 `drop`）。测试里没有。
    pub rtc: std::sync::Weak<super::Rtc>,
    /// 子站会话的绝对期限：终端会话最晚到这时结束。
    pub expires: tokio::time::Instant,
    /// 本机页面经 `/api/mux` 进来的（[`crate::gateway::local_mux`]），不是远程浏览器。
    pub local: Option<LocalMux>,
    /// 共享云机组织成员上下文（独享机或本机 mux 为 `None`）。
    pub org_ctx: Option<crate::actor::OrgSessionCtx>,
}

/// 本机页面的 mux 连接（docs/TRANSPORT_DESIGN_2026-12-09.md §3）：通道里的请求带上 WebSocket 升级时的 Cookie、Origin 与来源连接，
/// 交给 `local_app`（`local_guard` 照样判来源、Host、访问码），和页面直接发的 HTTP 请求完全一样。
#[derive(Clone)]
pub struct LocalMux {
    pub cookie: Option<HeaderValue>,
    pub origin: Option<HeaderValue>,
    pub conn: crate::gateway::Conn,
}

impl Ctx {
    fn access(&self) -> Access {
        Access::Rtc { origin: self.origin.clone(), org_ctx: self.org_ctx.clone() }
    }

    /// 给交给路由的请求补上身份：远程浏览器是 [`Access::Rtc`]；本机页面是升级时的 Cookie / Origin / 来源连接。
    fn prepare<B>(&self, req: &mut Request<B>, ch: &Channel) {
        let Some(l) = &self.local else {
            req.extensions_mut().insert(self.access());
            return;
        };
        let h = req.headers_mut();
        h.remove(header::COOKIE);
        h.remove(header::ORIGIN);
        if let Some(c) = &l.cookie {
            h.insert(header::COOKIE, c.clone());
        }
        if let Some(o) = &l.origin {
            h.insert(header::ORIGIN, o.clone());
        }
        // 通道的优先级与期限交给转发（`to_peer` → `outbound::request_class`），页面自己给了就用页面的
        if !h.contains_key(looklook_protocol::PRIO_HEADER) {
            h.insert(looklook_protocol::PRIO_HEADER, HeaderValue::from_static(ch.prio.name()));
        }
        if let Some(d) = ch.deadline.filter(|_| !h.contains_key(looklook_protocol::DEADLINE_HEADER)) {
            if let Ok(v) = HeaderValue::from_str(&d.as_millis().to_string()) {
                h.insert(looklook_protocol::DEADLINE_HEADER, v);
            }
        }
        req.extensions_mut().insert(axum::extract::ConnectInfo(l.conn));
    }
}

/// `/__looklook/mux` 上 `ctl hello` 附带的设备身份与 TLS 叶子证书绑定证明。
#[derive(Debug, Clone)]
pub struct HelloProof {
    pub key: String,
    pub cert: String,
    pub sig: String,
}

pub type HelloSigner = Arc<dyn Fn(&str) -> Option<HelloProof> + Send + Sync>;

/// 服务一条通道，直到它关闭或请求完成。
pub async fn serve(ctx: Ctx, ch: Channel) {
    serve_mux(ctx, ch, None).await;
}

/// 服务一条通道（可选在 `ctl hello` 上对发起方 `nonce` 返回设备公钥签名与 TLS 证书指纹）。
pub async fn serve_mux(ctx: Ctx, mut ch: Channel, hello_signer: Option<HelloSigner>) {
    let r = if ch.label == "ctl" {
        control(&ctx, &mut ch, hello_signer).await
    } else {
        match ch.recv().await.as_deref().map(frame::parse) {
            Some(Some(Frame::Ctl(head))) => match frame::kind(&head) {
                "req" => http(&ctx, &mut ch, &head).await,
                "ws" => websocket(&ctx, &mut ch, &head).await,
                "resume" => resume_ws(&ctx, &mut ch, &head).await,
                k => Err(anyhow::anyhow!("未知的首帧类型 {k:?}")),
            },
            Some(_) => Err(anyhow::anyhow!("首帧不是控制帧")),
            None => Ok(()),
        }
    };
    if let Err(e) = r {
        tracing::debug!(label = %ch.label, error = %format!("{e:#}"), "通道结束");
    }
}

async fn control(ctx: &Ctx, ch: &mut Channel, hello_signer: Option<HelloSigner>) -> Result<()> {
    while let Some(m) = ch.recv().await {
        if let Some(Frame::Ctl(v)) = frame::parse(&m) {
            match frame::kind(&v) {
                "hello" => {
                    // 心跳只在页面在前台时发
                    ctx.terms.set_away(&ctx.sid, false);
                    // `mux: 2`：支持 LL-Mux v2；`mp: 1`：支持 LL-MP v1 多路径会话（含 WebRTC `mp` DataChannel）
                    let mut reply = json!({ "t": "hello", "proto": looklook_protocol::rtc::PROTO, "dev": ctx.device, "mux": 2, "mp": 1 });
                    if let (Some(nonce), Some(sign)) = (v.get("nonce").and_then(Value::as_str), hello_signer.as_ref()) {
                        if !nonce.is_empty() && nonce.len() <= 128 {
                            if let Some(p) = sign(nonce) {
                                reply["key"] = json!(p.key);
                                reply["cert"] = json!(p.cert);
                                reply["sig"] = json!(p.sig);
                            }
                        }
                    }
                    ch.send(&frame::ctl(&reply))?;
                }
                "bg" => ctx.terms.set_away(&ctx.sid, true),
                "fg" => ctx.terms.set_away(&ctx.sid, false),
                "drop" => {
                    let u = v.get("u").and_then(Value::as_str).unwrap_or("");
                    if let Some(rtc) = ctx.rtc.upgrade() {
                        rtc.drop_peer(&ctx.sid, u);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// 浏览器给的路径：必须是本站的绝对路径。
fn path_of(head: &Value) -> Result<&str> {
    let p = head.get("p").and_then(Value::as_str).unwrap_or("");
    if !p.starts_with('/') || p.starts_with("//") || p.contains(['\r', '\n']) {
        bail!("路径不合法");
    }
    Ok(p)
}

/// 不能由浏览器决定的请求头：连接相关、Host、平台保留的 `x-ll-*`。
fn header_allowed(name: &HeaderName) -> bool {
    let n = name.as_str();
    !(matches!(n, "host" | "connection" | "keep-alive" | "upgrade" | "te" | "trailer" | "transfer-encoding" | "proxy-connection")
        || n.starts_with("x-ll-")
        || n.starts_with("sec-websocket-"))
}

/// 本机页面：`x-ll-device`、`x-ll-prio` 这些就是页面平时直接发的头，照收；Cookie、Origin 以升级时的为准（[`Ctx::prepare`]）。
fn local_header_allowed(name: &HeaderName) -> bool {
    let n = name.as_str();
    !(matches!(n, "host" | "connection" | "keep-alive" | "upgrade" | "te" | "trailer" | "transfer-encoding" | "proxy-connection" | "cookie" | "origin")
        || n.starts_with("sec-websocket-"))
}

#[cfg(test)]
fn headers_of(head: &Value) -> Vec<(HeaderName, HeaderValue)> {
    headers_filtered(head, header_allowed)
}

fn headers_filtered(head: &Value, allowed: fn(&HeaderName) -> bool) -> Vec<(HeaderName, HeaderValue)> {
    head.get("h")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|kv| {
            let (k, v) = (kv.get(0)?.as_str()?, kv.get(1)?.as_str()?);
            let name = HeaderName::from_bytes(k.as_bytes()).ok().filter(allowed)?;
            Some((name, HeaderValue::from_str(v).ok()?))
        })
        .collect()
}

/// 请求体：把收到的数据帧交给路由；`end` 或路由不再读取后丢弃后续数据。
///
/// 有界队列：只有队列有空位时才从通道取下一条（[`Upload::room`]），取走才算“上层收到”、才给对方补额度，
/// 所以上传速度跟着路由的读取速度走（LL-Mux v2 端到端流控；v1 DataChannel 由 [`Channel`] 的积压上限兜底）。
struct Upload(Option<mpsc::Sender<Result<Bytes, Infallible>>>);

/// 请求体队列的长度（条，每条至多一帧 64 KiB）。
const UPLOAD_QUEUE: usize = 8;

impl Upload {
    /// 能不能再从通道取一条：已经不收请求体了（丢弃即可）也算能。
    fn room(&self) -> bool {
        self.0.as_ref().is_none_or(|tx| tx.capacity() > 0 || tx.is_closed())
    }

    /// 队列满时异步等待腾出空位（或接收端关闭），避免 `if upload.room()` 在 `select!` 里丢唤醒死锁。
    async fn wait_room(&mut self) {
        if let Some(tx) = &self.0 {
            if tx.reserve().await.is_err() {
                self.0 = None;
            }
        }
    }

    fn feed(&mut self, msg: &[u8]) {
        match frame::parse(msg) {
            Some(Frame::Data { data, .. }) => {
                if let Some(tx) = &self.0 {
                    // `room()` 保证有空位；路由不读了（关了接收端）就不再收
                    if tx.try_send(Ok(Bytes::copy_from_slice(data))).is_err() {
                        self.0 = None;
                    }
                }
            }
            Some(Frame::Ctl(v)) if frame::kind(&v) == "end" => self.0 = None,
            _ => {}
        }
    }
}

/// 小于这么多字节的响应体不压缩（省不了几个字节，还多一个 gzip 头）。
const GZIP_MIN: u64 = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum GzipMode {
    Once,
    Stream,
}

fn gzip_worth(head: &Value, method: &Method, headers: &axum::http::HeaderMap) -> Option<GzipMode> {
    if head.get("z").and_then(Value::as_str) != Some("gzip") || *method == Method::HEAD || headers.contains_key(header::CONTENT_ENCODING) {
        return None;
    }
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let is_sse = ct.starts_with("text/event-stream");
    let compressible = is_sse || ct.starts_with("text/") || ["json", "javascript", "xml", "wasm"].iter().any(|k| ct.contains(k));
    if !compressible {
        return None;
    }
    if is_sse {
        return Some(GzipMode::Stream);
    }
    match headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
        Some(n) if n >= GZIP_MIN => Some(GzipMode::Once),
        Some(_) => None,
        None => Some(GzipMode::Stream),
    }
}

// Axum may deliver a multi-megabyte file as a single frame. Honor the
// channel window between writes, including the gzip trailer. Reserve one
// byte for the data frame and five for the LL-Mux envelope.
async fn send_http_data(ch: &mut Channel, upload: &mut Upload, data: &[u8]) -> Result<bool> {
    for chunk in data.chunks(frame::CHUNK - 6) {
        while ch.congested() {
            match ch.event().await {
                Some(DcEvent::Msg(m)) => upload.feed(&m),
                Some(DcEvent::Closed) | None => return Ok(false),
                Some(DcEvent::Open | DcEvent::Low) => {}
            }
        }
        ch.send(&frame::data(false, false, chunk))?;
    }
    Ok(true)
}

async fn http(ctx: &Ctx, ch: &mut Channel, head: &Value) -> Result<()> {
    let method = Method::from_bytes(head.get("m").and_then(Value::as_str).unwrap_or("GET").as_bytes()).context("请求方法不合法")?;
    let req_path = path_of(head)?;
    crate::gateway::traffic::record_request(req_path);
    let mut req = Request::builder().method(method.clone()).uri(req_path);
    for (k, v) in headers_filtered(head, if ctx.local.is_some() { local_header_allowed } else { header_allowed }) {
        req = req.header(k, v);
    }
    let (tx, rx) = mpsc::channel(UPLOAD_QUEUE);
    let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) }));
    let mut req = req.header(header::HOST, &ctx.host).body(body)?;
    ctx.prepare(&mut req, ch);
    let mut upload = Upload(Some(tx));

    use tower::ServiceExt;
    let fut = ctx.router.clone().oneshot(req);
    tokio::pin!(fut);
    // 发起方给的期限（LL-Mux v2 的 OPEN 带来）：到时还没有响应头就回 504，丢掉正在处理的请求
    let deadline = tokio::time::sleep(ch.deadline.unwrap_or(Duration::from_secs(86_400 * 365)));
    tokio::pin!(deadline);
    let resp = loop {
        tokio::select! {
            r = &mut fut => break r.unwrap_or_else(|e| match e {}),
            _ = &mut deadline => break crate::error::LocalError::new("DEADLINE_EXCEEDED").into_response(),
            ev = ch.event(), if upload.room() => match ev {
                Some(DcEvent::Msg(m)) => upload.feed(&m),
                Some(_) => {}
                None => return Ok(()), // 浏览器放弃了这个请求
            },
            _ = upload.wait_room(), if !upload.room() => {}
        }
    };

    let (parts, mut body) = resp.into_parts();
    let h: Vec<Value> = parts.headers.iter().filter_map(|(k, v)| Some(json!([k.as_str(), v.to_str().ok()?]))).collect();
    // 头原样给（Content-Length 是解开后的长度，对端解开后照样对）
    let gzip_mode = gzip_worth(head, &method, &parts.headers);
    let mut gz = gzip_mode.map(|_| {
        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default())
    });
    let mut res = json!({ "t": "res", "s": parts.status.as_u16(), "h": h });
    if gzip_mode.is_some() {
        res["z"] = json!("gzip");
    }
    ch.send(&frame::ctl(&res))?;
    let mut writable = true;
    loop {
        tokio::select! {
            // 发不动时也要收事件（等 Low）；这时请求体队列满了多半是路由已不读它，丢掉剩下的
            ev = ch.event(), if upload.room() || !writable => match ev {
                Some(DcEvent::Msg(m)) => upload.feed(&m),
                Some(DcEvent::Low) => writable = !ch.congested(),
                Some(DcEvent::Open) => {}
                Some(DcEvent::Closed) | None => return Ok(()),
            },
            _ = upload.wait_room(), if !upload.room() && writable => {}
            f = body.frame(), if writable => match f {
                None => {
                    if let Some(z) = gz.take() {
                        let tail = z.finish()?;
                        crate::gateway::traffic::record_bytes(&ctx.sid, req_path, 0, tail.len() as u64);
                        if !tail.is_empty() && !send_http_data(ch, &mut upload, &tail).await? {
                            return Ok(());
                        }
                    }
                    break;
                }
                Some(Err(e)) => {
                    ch.send(&frame::ctl(&json!({ "t": "err" })))?;
                    bail!("响应体出错：{e}");
                }
                Some(Ok(f)) => {
                    if let Ok(data) = f.into_data() {
                        let raw_len = data.len() as u64;
                        let data = match &mut gz {
                            Some(z) => {
                                z.write_all(&data)?;
                                if gzip_mode == Some(GzipMode::Stream) {
                                    z.flush()?;
                                }
                                Bytes::from(std::mem::take(z.get_mut()))
                            }
                            None => data,
                        };
                        crate::gateway::traffic::record_bytes(&ctx.sid, req_path, raw_len, data.len() as u64);
                        if !data.is_empty() && !send_http_data(ch, &mut upload, &data).await? {
                            return Ok(());
                        }
                        writable = !ch.congested();
                    }
                }
            },
        }
    }
    ch.send(&frame::ctl(&json!({ "t": "end" })))?;
    Ok(())
}

// Selkies reconnects to the current frame itself. Replaying mouse clicks
// against newer content or sending an old video backlog would be unsafe.
fn ws_resumable(path: &str, head: &Value) -> bool {
    !path.starts_with("/api/browser/") && head.get("resume").and_then(Value::as_bool) == Some(true)
}

async fn websocket(ctx: &Ctx, ch: &mut Channel, head: &Value) -> Result<()> {
    use tungstenite::client::IntoClientRequest;
    let path = path_of(head)?;
    let protos: Vec<&str> = head.get("proto").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let mut req = format!("ws://{}{path}", ctx.host).into_client_request()?;
    if !protos.is_empty() {
        req.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_str(&protos.join(", "))?);
    }

    // 内存里的一条 HTTP/1.1 连接，服务端是本机路由（WebSocket 升级要经过 hyper）。
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    if let Some(l) = &ctx.local {
        for (k, v) in [(header::COOKIE, &l.cookie), (header::ORIGIN, &l.origin)] {
            if let Some(v) = v {
                req.headers_mut().insert(k, v.clone());
            }
        }
    }
    let svc = match &ctx.local {
        Some(l) => ctx.router.clone().layer(axum::Extension(axum::extract::ConnectInfo(l.conn))),
        None => ctx.router.clone().layer(axum::Extension(ctx.access())),
    };
    let server = tokio::spawn(async move {
        let svc = hyper_util::service::TowerToHyperService::new(svc);
        let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(server_io), svc).with_upgrades().await;
    });
    let server = AbortOnDrop(server);

    let (ws, resp) = match tokio_tungstenite::client_async(req, client_io).await {
        Ok(r) => r,
        Err(e) => {
            let code = match &e {
                tungstenite::Error::Http(r) => r.status().as_u16(),
                _ => 1011,
            };
            ch.send(&frame::ctl(&json!({ "t": "close", "code": code })))?;
            bail!("WebSocket 握手失败：{e}");
        }
    };
    let proto = resp.headers().get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let resumable = ws_resumable(path, head);
    let (port, key) = resume::spawn(&ctx.terms, &ctx.sid, ws, server, resumable, ctx.expires);
    ch.send(&frame::ctl(&json!({ "t": "open", "proto": proto, "resume": key })))?;
    attach(ch, port).await
}

/// `{"t":"resume","k":令牌,"rx":已收到的消息数}`：把这条通道接到保留中的终端会话上。
async fn resume_ws(ctx: &Ctx, ch: &mut Channel, head: &Value) -> Result<()> {
    let key = head.get("k").and_then(Value::as_str).unwrap_or("");
    let rx = head.get("rx").and_then(Value::as_u64).unwrap_or(0);
    let Some((port, received)) = ctx.terms.resume(&ctx.sid, key, rx).await else {
        ch.send(&frame::ctl(&json!({ "t": "close", "code": 1006 })))?;
        bail!("续接失败");
    };
    tracing::debug!(rx, received, "终端续接");
    ch.send(&frame::ctl(&json!({ "t": "resumed", "rx": received })))?;
    attach(ch, port).await
}

/// 通道 ↔ 终端会话：浏览器的消息（大的拆成几帧，拼回一条）交给会话，会话的输出按发送缓冲的水位发出去。
/// 通道断了就返回，会话自己决定是保留还是结束。
async fn attach(ch: &mut Channel, mut port: Port) -> Result<()> {
    const MAX_WS_MSG_BYTES: usize = 4 * 1024 * 1024;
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
                        if buf.len().saturating_add(data.len()) > MAX_WS_MSG_BYTES {
                            let _ = ch.send(&frame::ctl(&json!({ "t": "close", "code": 1009 })));
                            let _ = port.inp.send(In::Close);
                            return Ok(());
                        }
                        buf.extend_from_slice(data);
                        if !more {
                            let msg = std::mem::take(&mut buf);
                            let msg = if buf_text { Message::Text(String::from_utf8(msg).context("文本消息不是 UTF-8")?.into()) } else { Message::Binary(msg.into()) };
                            if port.inp.send(In::Msg(msg)).is_err() {
                                return Ok(());
                            }
                        }
                    }
                    Some(Frame::Ctl(v)) if frame::kind(&v) == "close" => {
                        let _ = port.inp.send(In::Close);
                        return Ok(());
                    }
                    _ => {}
                },
                Some(DcEvent::Low) => writable = true,
                Some(DcEvent::Open) => {}
                Some(DcEvent::Closed) | None => return Ok(()),
            },
            o = port.out.recv(), if writable => match o {
                Some(Out::Msg(text, bytes)) => {
                    for f in frame::split(text, &bytes) {
                        ch.send(&f)?;
                    }
                    writable = !ch.congested();
                }
                Some(Out::Close(code)) => {
                    ch.send(&frame::ctl(&json!({ "t": "close", "code": code })))?;
                    return Ok(());
                }
                None => {
                    ch.send(&frame::ctl(&json!({ "t": "close", "code": 1006 })))?;
                    return Ok(());
                }
            },
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_input_does_not_resume_even_for_an_old_boot_page() {
        let yes = json!({"resume":true});
        assert!(ws_resumable("/i/abcd2345/ws", &yes));
        assert!(!ws_resumable("/i/abcd2345/ws", &json!({})));
        for path in [
            "/api/browser/profiles/a/web/api/websockets",
            "/api/browser/profiles/%40srv/workspace-view/lease/web/api/websockets?__llshared=x-a",
            "/api/browser/peer/dev/profiles/a/web/api/websockets",
        ] {
            assert!(!ws_resumable(path, &yes));
        }
    }

    #[test]
    fn paths_and_headers() {
        assert!(path_of(&json!({"p": "/api/x?y=1"})).is_ok());
        for bad in ["", "api", "//evil.example/x", "/a\r\nb"] {
            assert!(path_of(&json!({ "p": bad })).is_err(), "{bad:?}");
        }
        let h = headers_of(&json!({"h": [["Content-Type", "text/plain"], ["host", "evil"], ["X-LL-Session-Cap", "x"], ["x-looklook-client", "1"], ["bad name", "v"]]}));
        let names: Vec<&str> = h.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["content-type", "x-looklook-client"]);
    }

    #[tokio::test]
    async fn sse_streams_gzip_immediately_per_event() {
        use axum::response::sse::{Event, Sse};
        use axum::routing::get;
        use flate2::read::GzDecoder;
        use std::io::Read;

        let (tx, rx) = tokio::sync::mpsc::channel::<String>(4);
        let rx = Arc::new(tokio::sync::Mutex::new(Some(rx)));
        let router = axum::Router::new().route(
            "/api/sse",
            get(move || {
                let rx = rx.clone();
                async move {
                    let rx = rx.lock().await.take().unwrap();
                    let s = futures_util::stream::unfold(rx, |mut rx| async move {
                        let msg = rx.recv().await?;
                        Some((Ok::<_, Infallible>(Event::default().event("delta").data(msg)), rx))
                    });
                    Sse::new(s)
                }
            }),
        );
        let ctx = Ctx {
            router,
            host: "127.0.0.1:1234".into(),
            origin: "http://127.0.0.1:1234".into(),
            sid: "test-sse-gz".into(),
            device: "self".into(),
            terms: Default::default(),
            rtc: std::sync::Weak::new(),
            expires: tokio::time::Instant::now() + Duration::from_secs(60),
            local: None,
            org_ctx: None,
        };
        let (a, b) = tokio::io::duplex(1 << 20);
        let (srv, cli) = tokio::join!(
            tokio_tungstenite::WebSocketStream::from_raw_socket(a, tungstenite::protocol::Role::Server, None),
            tokio_tungstenite::WebSocketStream::from_raw_socket(b, tungstenite::protocol::Role::Client, None),
        );
        tokio::spawn(crate::gateway::local_mux::serve(srv, ctx));
        let (client, _, _) = crate::rtc::llmux::Session::over_ws(cli, crate::rtc::llmux::Side::Client, false);
        assert!(client.ready(Duration::from_secs(5)).await);

        let mut ch = client.open(crate::rtc::llmux::OpenMeta::new("r", crate::rtc::llmux::Prio::View, None)).unwrap();
        ch.send(&frame::ctl(&json!({ "t": "req", "m": "GET", "p": "/api/sse", "h": [], "z": "gzip" }))).unwrap();
        ch.send(&frame::ctl(&json!({ "t": "end" }))).unwrap();

        let res = ch.recv().await.unwrap();
        let Some(Frame::Ctl(v)) = frame::parse(&res) else { panic!("expected res") };
        assert_eq!(v["s"], 200);
        assert_eq!(v["z"], "gzip");

        let payload1 = format!("{{\"items\":[{}]}}", (0..40).map(|i| format!("{{\"id\":\"s{i}\",\"running\":false}}")).collect::<Vec<_>>().join(","));
        tx.send(payload1.clone()).await.unwrap();
        let first_wire = tokio::time::timeout(Duration::from_secs(2), ch.recv()).await.expect("first SSE chunk must flush immediately").unwrap();
        let Some(Frame::Data { data, .. }) = frame::parse(&first_wire) else { panic!("expected data") };
        assert!(data.len() * 4 < payload1.len(), "expected >= 4x gzip compression, got {} vs {}", data.len(), payload1.len());

        let mut all_wire = data.to_vec();
        let payload2 = payload1.replace("\"s0\"", "\"s99\"");
        tx.send(payload2).await.unwrap();
        drop(tx);
        while let Some(m) = ch.recv().await {
            match frame::parse(&m) {
                Some(Frame::Data { data, .. }) => all_wire.extend_from_slice(data),
                Some(Frame::Ctl(v)) if frame::kind(&v) == "end" => break,
                _ => {}
            }
        }
        let mut decoded = String::new();
        GzDecoder::new(&all_wire[..]).read_to_string(&mut decoded).unwrap();
        assert!(decoded.contains("event: delta"));
        assert!(decoded.contains("\"s99\""));
    }
}

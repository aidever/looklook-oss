//! 看看服务端客户端接口（详细设计 §4.4、§7.3）。
//!
//! - 每个 `/api/client/v1` 请求用设备私钥签名（`LL1-REQ`），时间戳取可信时钟推算的平台时间；
//! - 每个响应必须带平台签名（`LL1-RESP`，绑定本次请求的 nonce），验签失败按网络错误处理，
//!   因此响应里的 `server_time`、到期时间可以放心记录；
//! - `TIMESTAMP_SKEW` 时用错误参数里的平台时间校准时钟后重试一次，本机时间不准也能用。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use ed25519_dalek::{SigningKey, VerifyingKey};
use looklook_protocol::dto::WellKnown;
use looklook_protocol::error_code::ErrorBody;
use looklook_protocol::signing::{self, b64, request_canonical, RequestParts};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::clock::TrustedClock;
use crate::util::{parse_time_ms, random_bytes};

pub const CLIENT_API: &str = "/api/client/v1";

#[derive(Debug, Clone, thiserror::Error)]
pub enum PlatformError {
    /// 连不上、超时、响应未通过平台签名校验
    #[error("网络错误：{0}")]
    Network(String),
    /// 平台返回的业务错误
    #[error("{code}")]
    Api { status: u16, code: String, params: Map<String, Value> },
}

impl PlatformError {
    pub fn code(&self) -> &str {
        match self {
            PlatformError::Network(_) => "NETWORK",
            PlatformError::Api { code, .. } => code,
        }
    }
    pub fn is(&self, code: &str) -> bool {
        self.code() == code
    }
}

pub type PResult<T> = Result<T, PlatformError>;

/// 签名身份：登录时为 `-`/`-` + 新生成的密钥（持有证明）。
#[derive(Clone, Copy)]
pub struct Signer<'a> {
    pub device: &'a str,
    pub key_id: &'a str,
    pub key: &'a SigningKey,
}

pub struct Platform {
    http: reqwest::Client,
    updates: reqwest::Client,
    /// 下载安装包用：没有总超时（几十 MB 在慢网络上要好几分钟），只限制连接与两次读之间的间隔
    dl: reqwest::Client,
    /// 信令长连接用：单独的连接池，没有总超时（升级后的连接一直用着）
    ws: reqwest::Client,
    /// 主站地址，如 `https://looklook.example`（无结尾斜杠）
    pub base: String,
    keys: RwLock<HashMap<String, VerifyingKey>>,
    pub clock: Arc<TrustedClock>,
}

/// `*.localhost` 按 RFC 6761 一律解析到本机，开发环境不依赖系统 DNS。
pub fn localhost_addr(host: &str) -> Option<IpAddr> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    (h == "localhost" || h.ends_with(".localhost")).then_some(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

/// 开发与测试：`LOOKLOOK_RESOLVE=host=ip[,host=ip]` 指定主机名解析（同 curl --resolve）。
pub fn resolve_override(host: &str) -> Option<IpAddr> {
    std::env::var("LOOKLOOK_RESOLVE")
        .ok()?
        .split(',')
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(h, _)| h.eq_ignore_ascii_case(host))
        .and_then(|(_, ip)| ip.trim().parse().ok())
}

/// 下载实时进度（含速度、预计剩余时间、续传位置与重试次数）。
#[derive(Debug, Clone, Copy, Default)]
pub struct DownloadProgress {
    pub done: u64,
    pub total: Option<u64>,
    pub speed_bps: u64,
    pub eta_seconds: Option<u64>,
    pub resumed_from: u64,
    pub attempt: u8,
}

#[derive(Debug, Clone)]
pub enum DownloadError {
    Cancelled,
    Failed(PlatformError),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadError::Cancelled => write!(f, "下载已取消"),
            DownloadError::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// 计算本地文件的 SHA-256（小写十六进制）。
pub fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(data_encoding::HEXLOWER.encode(&h.finalize()))
}

impl Platform {
    pub fn new(base: &str, keys: HashMap<String, VerifyingKey>, clock: Arc<TrustedClock>) -> anyhow::Result<Self> {
        let base = base.trim().trim_end_matches('/').to_string();
        let url = reqwest::Url::parse(&base).map_err(|_| anyhow::anyhow!("服务端地址无效：{base}"))?;
        let builder = || {
            let mut b = reqwest::Client::builder().user_agent(concat!("looklook-client/", env!("CARGO_PKG_VERSION"))).connect_timeout(Duration::from_secs(10));
            if let Some(host) = url.host_str() {
                let port = url.port_or_known_default().unwrap_or(80);
                if let Some(ip) = localhost_addr(host).or_else(|| resolve_override(host)) {
                    b = b.resolve(host, SocketAddr::new(ip, port));
                }
            }
            b
        };
        let http = builder().timeout(Duration::from_secs(30)).build()?;
        // 更新检查可能带本机随机标识，不把它转发给重定向目标。
        let updates = builder().timeout(Duration::from_secs(30)).redirect(reqwest::redirect::Policy::none()).build()?;
        let dl = builder().read_timeout(Duration::from_secs(60)).build()?;
        let ws = builder().build()?;
        Ok(Self { http, updates, dl, ws, base, keys: RwLock::new(keys), clock })
    }

    pub fn has_keys(&self) -> bool {
        !self.keys.read().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    pub fn keys_b64(&self) -> HashMap<String, String> {
        self.keys.read().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), b64(v.as_bytes()))).collect()
    }

    pub fn key(&self, kid: &str) -> Option<VerifyingKey> {
        self.keys.read().unwrap_or_else(|e| e.into_inner()).get(kid).copied()
    }

    /// 首次使用时从 `/.well-known/looklook.json` 取平台公钥并固定下来（没有内置公钥的构建）。
    pub async fn pin_keys_from_well_known(&self) -> PResult<HashMap<String, String>> {
        let wk: WellKnown = self.get_json_url(&format!("{}/.well-known/looklook.json", self.base)).await?;
        let mut map = HashMap::new();
        for k in &wk.platform_keys {
            if let Some(vk) = signing::parse_public_key(&k.public_key) {
                map.insert(k.kid.clone(), vk);
            }
        }
        if map.is_empty() {
            return Err(PlatformError::Network("平台没有公布公钥".into()));
        }
        *self.keys.write().unwrap_or_else(|e| e.into_inner()) = map;
        if let Some(t) = parse_time_ms(&wk.server_time) {
            if !self.clock.has_anchor() {
                self.clock.set(t);
            }
        }
        Ok(self.keys_b64())
    }

    async fn get_json_url<T: DeserializeOwned>(&self, url: &str) -> PResult<T> {
        Self::get_json(self.http.get(url)).await
    }

    pub async fn check_update<T: DeserializeOwned>(&self, path: &str, install_id: Option<String>) -> PResult<T> {
        let mut request = self.updates.get(format!("{}/api/public/v1{path}", self.base));
        if let Some(id) = install_id {
            request = request.header("x-looklook-install", id);
        }
        Self::get_json(request).await
    }

    async fn get_json<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> PResult<T> {
        let r = request.send().await.map_err(net)?;
        let status = r.status().as_u16();
        let body = r.bytes().await.map_err(net)?;
        if status >= 400 {
            return Err(api_error(status, &body));
        }
        serde_json::from_slice(&body).map_err(|e| PlatformError::Network(format!("响应格式错误：{e}")))
    }

    /// 公共接口（无签名）：检查更新、推广位等。
    pub async fn public<T: DeserializeOwned>(&self, path_and_query: &str) -> PResult<T> {
        self.get_json_url(&format!("{}/api/public/v1{path_and_query}", self.base)).await
    }

    /// 下载文件到 `dest`，边下边算 SHA-256（小写十六进制）。`progress(已下载, 总大小)`；超过 `max` 字节中止。
    pub async fn download(&self, url: &str, dest: &std::path::Path, max: u64, progress: impl Fn(u64, Option<u64>)) -> PResult<String> {
        let cancel = tokio_util::sync::CancellationToken::new();
        self.download_resumable(url, dest, None, max, cancel, |p| progress(p.done, p.total)).await.map_err(|e| match e {
            DownloadError::Cancelled => PlatformError::Network("下载已取消".into()),
            DownloadError::Failed(err) => err,
        })
    }

    /// 断点续传 + 自动退避重试 + 可取消 + 实时速度/剩余时间估算的文件下载。
    /// 先写入 `<dest>.part`，完成后再原子改名到 `dest`；中途失败或取消保留 `.part` 供下次续传。
    pub async fn download_resumable(
        &self,
        url: &str,
        dest: &std::path::Path,
        expected_size: Option<u64>,
        max: u64,
        cancel: tokio_util::sync::CancellationToken,
        progress: impl Fn(DownloadProgress),
    ) -> Result<String, DownloadError> {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

        const MAX_ATTEMPTS: u8 = 4;
        let part = dest.with_extension(format!(
            "{}.part",
            dest.extension().and_then(|e| e.to_str()).unwrap_or("bin")
        ));
        if let Some(parent) = part.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| DownloadError::Failed(PlatformError::Network(format!("创建目录失败：{e}"))))?;
        }

        let mut last_err = PlatformError::Network("下载失败".into());
        for attempt in 1..=MAX_ATTEMPTS {
            if cancel.is_cancelled() {
                return Err(DownloadError::Cancelled);
            }
            if attempt > 1 {
                let backoff = Duration::from_secs(1u64 << (attempt - 2).min(3));
                tokio::select! {
                    _ = cancel.cancelled() => return Err(DownloadError::Cancelled),
                    _ = tokio::time::sleep(backoff) => {}
                }
            }

            let existing = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
            let existing = if existing >= max || expected_size.is_some_and(|s| s > 0 && existing > s) {
                let _ = tokio::fs::remove_file(&part).await;
                0
            } else {
                existing
            };

            let mut req = self.dl.get(url);
            if existing > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
            }

            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err(DownloadError::Cancelled),
                r = req.send() => r,
            };
            let mut r = match resp {
                Ok(r) => r,
                Err(e) => {
                    last_err = net(e);
                    continue;
                }
            };

            let status = r.status();
            if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
                let _ = tokio::fs::remove_file(&part).await;
                last_err = PlatformError::Network("HTTP 416".into());
                continue;
            }
            if !status.is_success() {
                let code = status.as_u16();
                last_err = PlatformError::Network(format!("HTTP {code}"));
                if code >= 500 || code == 429 || code == 408 {
                    continue;
                }
                return Err(DownloadError::Failed(last_err));
            }

            let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT && existing > 0;
            let start_offset = if resumed { existing } else { 0 };
            let content_len = r.content_length();
            let total = match (resumed, content_len) {
                (true, Some(rem)) => Some(start_offset.saturating_add(rem)),
                (false, Some(len)) => Some(len),
                _ => expected_size.filter(|n| *n > 0),
            };
            if total.is_some_and(|t| t > max) {
                return Err(DownloadError::Failed(PlatformError::Network("文件太大".into())));
            }

            let io = |e: std::io::Error| DownloadError::Failed(PlatformError::Network(format!("写入失败：{e}")));
            let mut h = Sha256::new();
            let mut f = if resumed {
                let mut f = tokio::fs::OpenOptions::new().read(true).write(true).open(&part).await.map_err(io)?;
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = f.read(&mut buf).await.map_err(io)?;
                    if n == 0 {
                        break;
                    }
                    h.update(&buf[..n]);
                }
                f.seek(std::io::SeekFrom::End(0)).await.map_err(io)?;
                f
            } else {
                tokio::fs::File::create(&part).await.map_err(io)?
            };

            let mut done = start_offset;
            let mut window_start = std::time::Instant::now();
            let mut window_bytes: u64 = 0;
            let mut speed_bps: u64 = 0;
            let mut last_emit = std::time::Instant::now() - Duration::from_secs(1);

            progress(DownloadProgress {
                done,
                total,
                speed_bps: 0,
                eta_seconds: None,
                resumed_from: start_offset,
                attempt,
            });

            let mut chunk_err: Option<PlatformError> = None;
            loop {
                let next = tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = f.flush().await;
                        return Err(DownloadError::Cancelled);
                    }
                    c = r.chunk() => c,
                };
                match next {
                    Ok(Some(chunk)) => {
                        done += chunk.len() as u64;
                        if done > max {
                            let _ = tokio::fs::remove_file(&part).await;
                            return Err(DownloadError::Failed(PlatformError::Network("文件太大".into())));
                        }
                        h.update(&chunk);
                        f.write_all(&chunk).await.map_err(io)?;
                        window_bytes += chunk.len() as u64;

                        let elapsed = window_start.elapsed();
                        if elapsed >= Duration::from_millis(500) {
                            let instant_bps = ((window_bytes as f64) / elapsed.as_secs_f64()) as u64;
                            speed_bps = if speed_bps == 0 { instant_bps } else { (speed_bps * 3 + instant_bps * 2) / 5 };
                            window_start = std::time::Instant::now();
                            window_bytes = 0;
                        }
                        if last_emit.elapsed() >= Duration::from_millis(200) {
                            let eta_seconds = total.and_then(|t| {
                                let rem = t.saturating_sub(done);
                                (speed_bps > 0).then(|| (rem + speed_bps - 1) / speed_bps)
                            });
                            progress(DownloadProgress {
                                done,
                                total,
                                speed_bps,
                                eta_seconds,
                                resumed_from: start_offset,
                                attempt,
                            });
                            last_emit = std::time::Instant::now();
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = f.flush().await;
                        chunk_err = Some(net(e));
                        break;
                    }
                }
            }

            if let Some(err) = chunk_err {
                last_err = err;
                continue;
            }

            f.flush().await.map_err(io)?;
            drop(f);
            progress(DownloadProgress {
                done,
                total: total.or(Some(done)),
                speed_bps,
                eta_seconds: Some(0),
                resumed_from: start_offset,
                attempt,
            });
            tokio::fs::rename(&part, dest).await.map_err(io)?;
            return Ok(data_encoding::HEXLOWER.encode(&h.finalize()));
        }

        Err(DownloadError::Failed(last_err))
    }

    /// 签名请求。`body` 由 nonce 生成（密钥轮换的持有证明要绑定本次请求的 nonce）。
    pub async fn call_raw(
        &self,
        method: &str,
        path: &str,
        signer: Signer<'_>,
        body: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync),
    ) -> PResult<(u16, bytes::Bytes)> {
        let full = format!("{CLIENT_API}{path}");
        let mut retried = false;
        loop {
            let nonce = b64(&random_bytes::<16>());
            let bytes = body(&nonce);
            let ts = self.clock.now_ms();
            let raw = bytes.clone().unwrap_or_default();
            let canonical = request_canonical(&RequestParts {
                method,
                path_and_query: &full,
                device: signer.device,
                key: signer.key_id,
                timestamp_ms: ts,
                nonce: &nonce,
                body: &raw,
            });
            let m: reqwest::Method = method.parse().map_err(|_| PlatformError::Network("bad method".into()))?;
            let mut req = self
                .http
                .request(m, format!("{}{full}", self.base))
                .header(signing::HDR_DEVICE, signer.device)
                .header(signing::HDR_KEY, signer.key_id)
                .header(signing::HDR_TIMESTAMP, ts.to_string())
                .header(signing::HDR_NONCE, &nonce)
                .header(signing::HDR_SIGNATURE, signing::sign(signer.key, &canonical));
            if let Some(b) = bytes {
                req = req.header("content-type", "application/json").body(b);
            }
            let resp = req.send().await.map_err(net)?;
            let status = resp.status().as_u16();
            let kid = header(&resp, signing::HDR_PLATFORM_KEY);
            let sig = header(&resp, signing::HDR_PLATFORM_SIGNATURE);
            let body_bytes = resp.bytes().await.map_err(net)?;
            let verified = match (kid.and_then(|k| self.key(&k)), sig) {
                (Some(vk), Some(s)) => signing::verify(&vk, &signing::response_canonical(&nonce, status, &body_bytes), &s),
                _ => false,
            };
            if !verified {
                return Err(PlatformError::Network("平台响应签名校验失败".into()));
            }
            if status >= 400 {
                let err = api_error(status, &body_bytes);
                if let PlatformError::Api { code, params, .. } = &err {
                    if code == "TIMESTAMP_SKEW" && !retried {
                        if let Some(t) = params.get("server_time").and_then(Value::as_str).and_then(parse_time_ms) {
                            self.clock.set(t);
                            retried = true;
                            continue;
                        }
                    }
                }
                return Err(err);
            }
            return Ok((status, body_bytes));
        }
    }

    /// 签名透传请求（用于云端空间 `/api/cloud/*` 同源代理与原生 SSE `/api/client/v1/stream/*` 流式透传）。
    /// `long_lived = true` 时走无总超时的连接池，避免 SSE 长连接被 30 秒超时切断。
    pub async fn call_signed_stream(
        &self,
        method: &str,
        path_and_query: &str,
        signer: Signer<'_>,
        extra_headers: &[(String, String)],
        body: Option<Vec<u8>>,
        long_lived: bool,
    ) -> PResult<reqwest::Response> {
        let full = format!("{CLIENT_API}{path_and_query}");
        let nonce = b64(&random_bytes::<16>());
        let ts = self.clock.now_ms();
        let raw = body.as_deref().unwrap_or(b"");
        let canonical = request_canonical(&RequestParts {
            method,
            path_and_query: &full,
            device: signer.device,
            key: signer.key_id,
            timestamp_ms: ts,
            nonce: &nonce,
            body: raw,
        });
        let m: reqwest::Method = method.parse().map_err(|_| PlatformError::Network("bad method".into()))?;
        let client = if long_lived { &self.ws } else { &self.http };
        let mut req = client
            .request(m, format!("{}{full}", self.base))
            .header(signing::HDR_DEVICE, signer.device)
            .header(signing::HDR_KEY, signer.key_id)
            .header(signing::HDR_TIMESTAMP, ts.to_string())
            .header(signing::HDR_NONCE, &nonce)
            .header(signing::HDR_SIGNATURE, signing::sign(signer.key, &canonical));
        for (k, v) in extra_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        req.send().await.map_err(net)
    }

    /// 签名的 `GET` 升级成 WebSocket（信令长连接，`looklook_protocol::rtc::SIGNAL_PATH`）。与普通请求一样走系统代理、
    /// 本机解析覆盖，101 应答也要带有效的平台签名。
    pub async fn websocket(&self, path: &str, signer: Signer<'_>) -> PResult<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
        use tokio_tungstenite::tungstenite::{handshake::client::generate_key, protocol::Role};
        let full = format!("{CLIENT_API}{path}");
        let nonce = b64(&random_bytes::<16>());
        let ts = self.clock.now_ms();
        let canonical = request_canonical(&RequestParts {
            method: "GET",
            path_and_query: &full,
            device: signer.device,
            key: signer.key_id,
            timestamp_ms: ts,
            nonce: &nonce,
            body: b"",
        });
        let req = self
            .ws
            .get(format!("{}{full}", self.base))
            .header(signing::HDR_DEVICE, signer.device)
            .header(signing::HDR_KEY, signer.key_id)
            .header(signing::HDR_TIMESTAMP, ts.to_string())
            .header(signing::HDR_NONCE, &nonce)
            .header(signing::HDR_SIGNATURE, signing::sign(signer.key, &canonical))
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", generate_key());
        let resp = tokio::time::timeout(Duration::from_secs(20), req.send())
            .await
            .map_err(|_| PlatformError::Network("连接平台超时".into()))?
            .map_err(net)?;
        let status = resp.status().as_u16();
        let kid = header(&resp, signing::HDR_PLATFORM_KEY);
        let sig = header(&resp, signing::HDR_PLATFORM_SIGNATURE);
        let verified = |body: &[u8]| match (kid.as_deref().and_then(|k| self.key(k)), sig.as_deref()) {
            (Some(vk), Some(s)) => signing::verify(&vk, &signing::response_canonical(&nonce, status, body), s),
            _ => false,
        };
        if status != 101 {
            let body = resp.bytes().await.map_err(net)?;
            if !verified(&body) {
                return Err(PlatformError::Network(format!("平台响应签名校验失败（HTTP {status}）")));
            }
            return Err(api_error(status, &body));
        }
        if !verified(b"") {
            return Err(PlatformError::Network("平台响应签名校验失败".into()));
        }
        let io = resp.upgrade().await.map_err(net)?;
        Ok(tokio_tungstenite::WebSocketStream::from_raw_socket(io, Role::Client, None).await)
    }

    /// 无需签名的请求（浏览器授权登录：此时设备还没有密钥身份）。仍要求响应带有效的平台签名。
    pub async fn call_unsigned<T: DeserializeOwned>(&self, path: &str, body: &(impl Serialize + Sync)) -> PResult<T> {
        let nonce = b64(&random_bytes::<16>());
        let resp = self
            .http
            .post(format!("{}{CLIENT_API}{path}", self.base))
            .header(signing::HDR_NONCE, &nonce)
            .json(body)
            .send()
            .await
            .map_err(net)?;
        let status = resp.status().as_u16();
        let kid = header(&resp, signing::HDR_PLATFORM_KEY);
        let sig = header(&resp, signing::HDR_PLATFORM_SIGNATURE);
        let bytes = resp.bytes().await.map_err(net)?;
        let verified = match (kid.and_then(|k| self.key(&k)), sig) {
            (Some(vk), Some(s)) => signing::verify(&vk, &signing::response_canonical(&nonce, status, &bytes), &s),
            _ => false,
        };
        if !verified {
            return Err(PlatformError::Network("平台响应签名校验失败".into()));
        }
        if status >= 400 {
            return Err(api_error(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|e| PlatformError::Network(format!("响应格式错误：{e}")))
    }

    pub async fn call<T: DeserializeOwned>(&self, method: &str, path: &str, signer: Signer<'_>, body: Option<&(impl Serialize + Sync)>) -> PResult<T> {
        let json = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        let (_, bytes) = self.call_raw(method, path, signer, &|_| json.clone()).await?;
        serde_json::from_slice(&bytes).map_err(|e| PlatformError::Network(format!("响应格式错误：{e}")))
    }

    /// 期望 204 的签名请求。
    pub async fn call_empty(&self, method: &str, path: &str, signer: Signer<'_>, body: Option<&(impl Serialize + Sync)>) -> PResult<()> {
        let json = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        self.call_raw(method, path, signer, &|_| json.clone()).await.map(|_| ())
    }
}

fn header(r: &reqwest::Response, name: &str) -> Option<String> {
    r.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
}

fn net(e: reqwest::Error) -> PlatformError {
    PlatformError::Network(e.without_url().to_string())
}

fn api_error(status: u16, body: &[u8]) -> PlatformError {
    match serde_json::from_slice::<ErrorBody>(body) {
        Ok(b) => PlatformError::Api { status, code: b.error.code.as_str(), params: b.error.params },
        // 协议里没有的错误码也按原样传给界面
        Err(_) => match serde_json::from_slice::<Value>(body).ok().and_then(|v| v["error"]["code"].as_str().map(str::to_owned)) {
            Some(code) => PlatformError::Api { status, code, params: Map::new() },
            None => PlatformError::Network(format!("HTTP {status}")),
        },
    }
}

/// 解析内置/配置的平台公钥：`p1=base64url,p2=base64url`。
pub fn parse_key_list(s: &str) -> HashMap<String, VerifyingKey> {
    s.split(',')
        .filter_map(|kv| kv.trim().split_once('='))
        .filter_map(|(k, v)| signing::parse_public_key(v.trim()).map(|vk| (k.trim().to_string(), vk)))
        .collect()
}

/// 当前进程是否以 root 身份运行（仅 Unix；Windows 恒为 false）。
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_names() {
        assert!(localhost_addr("looklook.localhost").is_some());
        assert!(localhost_addr("relay.looklook.localhost.").is_some());
        assert!(localhost_addr("localhost").is_some());
        assert!(localhost_addr("looklook.example").is_none());
        assert!(localhost_addr("notlocalhost").is_none());
    }

    #[test]
    fn key_list() {
        let k = SigningKey::from_bytes(&[9u8; 32]).verifying_key();
        let m = parse_key_list(&format!("p1={}, bad=xx", b64(k.as_bytes())));
        assert_eq!(m.len(), 1);
        assert_eq!(m["p1"], k);
    }

    #[test]
    fn error_bodies() {
        let e = api_error(409, br#"{"error":{"code":"DEVICE_ALREADY_LOGGED_IN","params":{"device_name":"x"},"request_id":"r"}}"#);
        assert!(e.is("DEVICE_ALREADY_LOGGED_IN"));
        let e = api_error(400, br#"{"error":{"code":"SOMETHING_NEW"}}"#);
        assert!(e.is("SOMETHING_NEW"));
        assert!(api_error(502, b"<html>").is("NETWORK"));
    }
}

//! ChatGPT 订阅 OAuth 支持：
//! 1. 零配置复用本机已登录的 Codex `~/.codex/auth.json`（或 `$CODEX_HOME/auth.json`）凭证；
//! 2. 独立内置 PKCE S256 浏览器 OAuth 流程（含本地 loopback 回调监听 + 远程粘贴回调 URL 回填），
//!    无需本机安装 Codex CLI 即可直接用 ChatGPT Plus/Pro/Team 订阅调用 Responses API；
//! 3. 自动 `refresh_token` 续期，令牌以私有权限写入 `<home>/model/translator-chatgpt.json`。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const OPENAI_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const OPENAI_AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const OPENAI_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const OPENAI_OAUTH_SCOPE: &str = "openid profile email offline_access";
const DEFAULT_CALLBACK_PORT: u16 = 1455;
const CALLBACK_PATH: &str = "/auth/callback";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatGptTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub source: String, // "translator" | "codex"
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct OAuthStatusView {
    pub state: String, // "idle" | "running" | "ok" | "failed"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub has_token: bool,
    pub codex_ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_email: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingFlow {
    state_param: String,
    code_verifier: String,
    redirect_uri: String,
    auth_url: String,
    created_at_ms: i64,
}

#[derive(Default)]
struct OAuthInner {
    state: String,
    error: Option<String>,
    pending: Option<PendingFlow>,
    listener_abort: Option<tokio::task::AbortHandle>,
    /// 复用 Codex 令牌后若触发刷新，仅保存在内存中，避免永久覆盖/遮蔽 ~/.codex/auth.json
    codex_refreshed: Option<ChatGptTokens>,
    /// 记录刷新时磁盘上的原始 access_token；若外部重新登录 Codex 导致磁盘变化，立即失效内存缓存
    codex_disk_token: Option<String>,
}

pub struct ChatGptOAuth {
    home: PathBuf,
    http: reqwest::Client,
    inner: Mutex<OAuthInner>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl ChatGptOAuth {
    pub fn new(home: PathBuf) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            home,
            http,
            inner: Mutex::new(OAuthInner {
                state: "idle".into(),
                error: None,
                pending: None,
                listener_abort: None,
                codex_refreshed: None,
                codex_disk_token: None,
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn token_path(&self) -> PathBuf {
        self.home.join("model").join("translator-chatgpt.json")
    }

    /// 读取独立的翻译官 ChatGPT OAuth 凭证
    pub fn load_own_tokens(&self) -> Option<ChatGptTokens> {
        let raw = std::fs::read_to_string(self.token_path()).ok()?;
        let mut t: ChatGptTokens = serde_json::from_str(&raw).ok()?;
        if t.access_token.trim().is_empty() {
            return None;
        }
        if t.email.is_none() {
            t.email = t.id_token.as_deref().and_then(extract_email_from_jwt);
        }
        if t.account_id.is_none() {
            t.account_id = t
                .id_token
                .as_deref()
                .or(Some(t.access_token.as_str()))
                .and_then(extract_account_id_from_jwt);
        }
        t.source = "translator".into();
        Some(t)
    }

    /// 零配置检测本机 Codex CLI 的 `~/.codex/auth.json`（或 `$CODEX_HOME/auth.json`）
    pub fn load_codex_tokens(&self) -> Option<ChatGptTokens> {
        let codex_home = crate::agents::codex_home();
        read_codex_auth_json(&codex_home.join("auth.json"))
    }

    /// 优先返回翻译官独立 OAuth 令牌，其次零配置复用 Codex OAuth 令牌（含内存刷新态）
    pub fn load_effective_tokens(&self) -> Option<ChatGptTokens> {
        if let Some(own) = self.load_own_tokens() {
            return Some(own);
        }
        let disk_codex = self.load_codex_tokens()?;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref m) = g.codex_refreshed {
            // 仅当磁盘上的 ~/.codex/auth.json 原始 token 未变化且账号一致时，才复用内存刷新令牌
            if g.codex_disk_token.as_deref() == Some(disk_codex.access_token.as_str())
                && m.account_id == disk_codex.account_id
            {
                return Some(m.clone());
            }
            // 外部 Codex CLI 已刷新或换号：立即丢弃旧内存缓存
            g.codex_refreshed = None;
            g.codex_disk_token = None;
        }
        Some(disk_codex)
    }

    pub fn save_own_tokens(&self, tokens: &ChatGptTokens) -> Result<()> {
        let path = self.token_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_vec_pretty(tokens)?;
        crate::util::write_private(&path, &body)?;
        Ok(())
    }

    pub fn logout(&self) -> Result<()> {
        let path = self.token_path();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = g.listener_abort.take() {
            h.abort();
        }
        g.state = "idle".into();
        g.error = None;
        g.pending = None;
        g.codex_refreshed = None;
        g.codex_disk_token = None;
        Ok(())
    }

    pub fn status(&self) -> OAuthStatusView {
        let own = self.load_own_tokens();
        let codex = self.load_codex_tokens();
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = if g.state == "running" {
            "running".to_string()
        } else if own.is_some() {
            "ok".to_string()
        } else if !g.state.is_empty() {
            g.state.clone()
        } else {
            "idle".to_string()
        };
        OAuthStatusView {
            state,
            auth_url: g.pending.as_ref().map(|p| p.auth_url.clone()),
            redirect_uri: g.pending.as_ref().map(|p| p.redirect_uri.clone()),
            email: own.as_ref().and_then(|t| t.email.clone()),
            error: g.error.clone(),
            has_token: own.is_some(),
            codex_ready: codex.is_some(),
            codex_email: codex.and_then(|t| t.email),
        }
    }

    /// 启动 PKCE S256 浏览器 OAuth 登录，并在本地 loopback 端口等待回调（同时支持远程粘贴回调 URL）
    pub async fn start_login(self: &Arc<Self>) -> Result<OAuthStatusView> {
        // 先终止可能遗留的上一次监听任务，释放 1455 端口
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = g.listener_abort.take() {
                h.abort();
            }
        }
        // 给 runtime 一点时间释放旧 socket
        tokio::task::yield_now().await;

        let verifier = random_urlsafe(32);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state_param = random_urlsafe(24);

        // 优先绑定 OpenAI 官方默认端口 1455（短暂重试等待旧监听释放），被占用时回退到随机本地端口
        let mut bound = None;
        for _ in 0..5 {
            if let Ok(l) = TcpListener::bind(("127.0.0.1", DEFAULT_CALLBACK_PORT)).await {
                bound = Some(l);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let listener = match bound {
            Some(l) => l,
            None => TcpListener::bind(("127.0.0.1", 0))
                .await
                .context("bind local oauth callback port")?,
        };
        let port = listener.local_addr()?.port();
        let redirect_uri = format!("http://localhost:{port}{CALLBACK_PATH}");

        let mut url = reqwest::Url::parse(OPENAI_AUTHORIZE_URL)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", OPENAI_OAUTH_CLIENT_ID)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", OPENAI_OAUTH_SCOPE)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("id_token_add_organizations", "true")
            .append_pair("codex_cli_simplified_flow", "true")
            .append_pair("state", &state_param);
        let auth_url = url.to_string();

        let flow = PendingFlow {
            state_param: state_param.clone(),
            code_verifier: verifier,
            redirect_uri: redirect_uri.clone(),
            auth_url: auth_url.clone(),
            created_at_ms: crate::util::system_ms(),
        };

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.state = "running".into();
            g.error = None;
            g.pending = Some(flow);
        }

        // Spawn loopback HTTP listener (10 min deadline; ignores /favicon.ico & unrelated probes)
        let me = Arc::clone(self);
        let expected_state = state_param;
        let handle = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return;
                }
                let Ok(Ok((mut stream, _))) = tokio::time::timeout(remaining, listener.accept()).await else {
                    return;
                };
                let mut buf = vec![0u8; 8192];
                let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await {
                    Ok(Ok(n)) if n > 0 => n,
                    _ => continue,
                };
                let req_line = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_line.lines().next().unwrap_or("");
                let raw_target = first_line.split_whitespace().nth(1).unwrap_or("");
                let path_only = raw_target.split('?').next().unwrap_or("");
                if path_only != CALLBACK_PATH {
                    let body = "Not Found";
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    continue;
                }
                let fake_full = format!("http://localhost{raw_target}");
                let outcome = me.complete_from_callback_url(&fake_full, Some(&expected_state), true).await;
                let (status_line, body, should_exit) = match outcome {
                    Ok(_) => (
                        "HTTP/1.1 200 OK",
                        "<html><body style=\"font-family:system-ui;padding:32px;text-align:center\"><h2>ChatGPT 登录成功</h2><p>可以关闭此页面并返回 LookLook。</p></body></html>",
                        true,
                    ),
                    Err(e) => {
                        let msg = e.to_string();
                        // 若是 state 不匹配或无 code 的探测请求，不中断本次登录监听，继续等待真正回调
                        let stray = msg.contains("state mismatch") || msg.contains("missing authorization code");
                        let html = if msg.contains("cancelled") {
                            "<html><body style=\"font-family:system-ui;padding:32px;text-align:center\"><h2>登录已取消</h2></body></html>"
                        } else {
                            "<html><body style=\"font-family:system-ui;padding:32px;text-align:center\"><h2>登录失败</h2><p>请返回 LookLook 查看错误详情并重试。</p></body></html>"
                        };
                        ("HTTP/1.1 400 Bad Request", html, !stray)
                    }
                };
                let resp = format!(
                    "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
                if should_exit {
                    return;
                }
            }
        });

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.listener_abort = Some(handle.abort_handle());
        }

        Ok(self.status())
    }

    /// 供前端远程粘贴回调 URL 回填（或本地 loopback 回调调用）
    pub async fn submit_callback_url(&self, callback_url: &str) -> Result<OAuthStatusView> {
        self.complete_from_callback_url(callback_url, None, false).await?;
        Ok(self.status())
    }

    async fn complete_from_callback_url(
        &self,
        callback_url: &str,
        expected_state_override: Option<&str>,
        from_loopback: bool,
    ) -> Result<()> {
        let parsed = reqwest::Url::parse(callback_url.trim())
            .map_err(|_| anyhow!("invalid callback URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("invalid callback URL scheme");
        }
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        if !matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]") || parsed.path() != CALLBACK_PATH {
            bail!("callback URL must point to localhost{CALLBACK_PATH}");
        }

        let mut code: Option<String> = None;
        let mut state: Option<String> = None;
        let mut err: Option<String> = None;
        let mut err_desc: Option<String> = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                "error_description" => err_desc = Some(v.into_owned()),
                _ => {}
            }
        }

        // 原子校验并取出 pending，避免本地回调与手动粘贴并发重复兑换同一授权码
        let flow = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ref cur) = g.pending else {
                bail!("no active OAuth login session");
            };
            if crate::util::system_ms() - cur.created_at_ms > 15 * 60 * 1000 {
                g.pending = None;
                g.state = "failed".into();
                g.error = Some("OAuth login session expired".into());
                bail!("OAuth login session expired");
            }
            let expected = expected_state_override.unwrap_or(&cur.state_param);
            if state.as_deref() != Some(expected) {
                if !from_loopback {
                    g.state = "failed".into();
                    g.error = Some("OAuth state mismatch".into());
                }
                bail!("OAuth state mismatch");
            }
            if let Some(e) = err {
                let msg = err_desc.unwrap_or(e);
                g.pending = None;
                g.state = "failed".into();
                g.error = Some(msg.clone());
                bail!("{msg}");
            }
            if code.is_none() {
                bail!("callback URL missing authorization code");
            }
            g.pending.take().unwrap()
        };

        let code = code.unwrap();

        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", OPENAI_OAUTH_CLIENT_ID),
            ("code", code.as_str()),
            ("redirect_uri", flow.redirect_uri.as_str()),
            ("code_verifier", flow.code_verifier.as_str()),
        ];

        let resp = self
            .http
            .post(OPENAI_TOKEN_URL)
            .form(&form)
            .send()
            .await
            .context("exchange oauth authorization code")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let msg = format!("token exchange failed ({status}): {}", text.chars().take(200).collect::<String>());
            self.mark_failed(&msg);
            bail!("{msg}");
        }

        let val: serde_json::Value = resp.json().await.context("parse oauth token response")?;
        let tokens = parse_token_response(&val, None)?;
        self.save_own_tokens(&tokens)?;

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.state = "ok".into();
            g.error = None;
            g.pending = None;
        }
        Ok(())
    }

    /// 获取可用的访问令牌；若已临近过期或调用方传入触发 401 的旧令牌则加锁单飞续期
    pub async fn get_valid_tokens(&self, failed_access_token: Option<&str>) -> Result<ChatGptTokens> {
        let Some(current) = self.load_effective_tokens() else {
            bail!("ChatGPT OAuth not logged in");
        };
        let now = crate::util::system_ms();
        let near_expiry = current
            .expires_at_ms
            .map(|exp| exp <= now + 60_000)
            .unwrap_or(false);

        if failed_access_token.is_none() && !near_expiry {
            return Ok(current);
        }

        let _guard = self.refresh_lock.lock().await;
        // 持锁重检：若并发协程已经刷新出新 access_token，直接复用，避免 rotating refresh_token 重复提交
        let latest = self.load_effective_tokens().unwrap_or(current);
        if let Some(bad) = failed_access_token {
            if latest.access_token != bad {
                return Ok(latest);
            }
        } else {
            let still_near = latest
                .expires_at_ms
                .map(|exp| exp <= crate::util::system_ms() + 60_000)
                .unwrap_or(false);
            if !still_near {
                return Ok(latest);
            }
        }

        let Some(rt) = latest.refresh_token.clone().filter(|s| !s.is_empty()) else {
            return Ok(latest);
        };
        let orig_disk_token = if latest.source == "codex" {
            self.load_codex_tokens().map(|t| t.access_token)
        } else {
            None
        };

        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", OPENAI_OAUTH_CLIENT_ID),
            ("refresh_token", rt.as_str()),
        ];
        let resp = self
            .http
            .post(OPENAI_TOKEN_URL)
            .form(&form)
            .send()
            .await
            .context("refresh ChatGPT OAuth token")?;
        if !resp.status().is_success() {
            let status = resp.status();
            if latest.source == "codex" {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.codex_refreshed = None;
                g.codex_disk_token = None;
            }
            bail!("ChatGPT OAuth token refresh failed ({status})");
        }
        let val: serde_json::Value = resp.json().await.context("parse refresh response")?;
        let mut refreshed = parse_token_response(&val, Some(&latest))?;
        refreshed.source = latest.source.clone();
        if latest.source == "codex" {
            // 仅缓存在内存中，不写 translator-chatgpt.json 以免永久遮蔽 ~/.codex/auth.json
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.codex_refreshed = Some(refreshed.clone());
            g.codex_disk_token = orig_disk_token;
        } else if let Err(e) = self.save_own_tokens(&refreshed) {
            tracing::warn!("translator: failed to persist refreshed ChatGPT OAuth tokens: {e}");
        }
        Ok(refreshed)
    }

    fn mark_failed(&self, msg: &str) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.state = "failed".into();
        g.error = Some(msg.to_string());
    }
}

fn parse_token_response(val: &serde_json::Value, prev: Option<&ChatGptTokens>) -> Result<ChatGptTokens> {
    let access_token = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("oauth response missing access_token"))?
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| prev.and_then(|p| p.refresh_token.clone()));
    let id_token = val
        .get("id_token")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| prev.and_then(|p| p.id_token.clone()));
    let expires_in = val.get("expires_in").and_then(|v| v.as_i64());
    let expires_at_ms = expires_in
        .map(|secs| crate::util::system_ms() + secs * 1000)
        .or_else(|| extract_exp_ms_from_jwt(&access_token));
    let email = id_token
        .as_deref()
        .and_then(extract_email_from_jwt)
        .or_else(|| prev.and_then(|p| p.email.clone()));
    let account_id = id_token
        .as_deref()
        .or(Some(access_token.as_str()))
        .and_then(extract_account_id_from_jwt)
        .or_else(|| prev.and_then(|p| p.account_id.clone()));

    Ok(ChatGptTokens {
        access_token,
        refresh_token,
        id_token,
        account_id,
        email,
        expires_at_ms,
        source: "translator".into(),
    })
}

fn read_codex_auth_json(path: &Path) -> Option<ChatGptTokens> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let tokens = val.get("tokens")?;
    let access_token = tokens.get("access_token")?.as_str()?.trim().to_string();
    if access_token.is_empty() {
        return None;
    }
    let refresh_token = tokens
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(String::from);
    let id_token = tokens
        .get("id_token")
        .and_then(|v| v.as_str())
        .map(String::from);
    let account_id = tokens
        .get("account_id")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| {
            id_token
                .as_deref()
                .or(Some(access_token.as_str()))
                .and_then(extract_account_id_from_jwt)
        });
    let email = id_token.as_deref().and_then(extract_email_from_jwt);
    let expires_at_ms = extract_exp_ms_from_jwt(&access_token);

    Some(ChatGptTokens {
        access_token,
        refresh_token,
        id_token,
        account_id,
        email,
        expires_at_ms,
        source: "codex".into(),
    })
}

fn decode_jwt_payload(jwt: &str) -> Option<serde_json::Value> {
    let part = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(part)
        .or_else(|_| URL_SAFE.decode(part))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn extract_email_from_jwt(jwt: &str) -> Option<String> {
    let payload = decode_jwt_payload(jwt)?;
    payload
        .get("email")
        .and_then(|v| v.as_str())
        .or_else(|| {
            payload
                .get("https://api.openai.com/profile")
                .and_then(|p| p.get("email"))
                .and_then(|v| v.as_str())
        })
        .map(String::from)
}

fn extract_account_id_from_jwt(jwt: &str) -> Option<String> {
    let payload = decode_jwt_payload(jwt)?;
    payload
        .get("https://api.openai.com/auth")
        .and_then(|a| a.get("chatgpt_account_id"))
        .and_then(|v| v.as_str())
        .map(String::from)
}

fn extract_exp_ms_from_jwt(jwt: &str) -> Option<i64> {
    let payload = decode_jwt_payload(jwt)?;
    payload.get("exp").and_then(|v| v.as_i64()).map(|s| s * 1000)
}

fn random_urlsafe(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

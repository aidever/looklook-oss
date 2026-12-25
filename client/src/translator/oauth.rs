//! Sign in with ChatGPT — https://developers.openai.com/siwc/token-sharing-open-source/sign-in
use std::path::PathBuf;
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

const REGISTER: &str = "dynamic_agent_client";
pub(super) const RESOURCE: &str = "https://api.openai.com/v1";
const OPENAI_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const OPENAI_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const OPENAI_OAUTH_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CALLBACK_PATH: &str = "/auth/callback";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatGptTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    client_id: String,
    subject: String,
    scope: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Registration {
    host: String,
    client_id: String,
    subject: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingFlow {
    nonce: String,
    registration: Registration,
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
        let t: ChatGptTokens = serde_json::from_str(&raw).ok()?;
        (!t.access_token.is_empty()
            && plan_access(&t.scope)
            && t.client_id != REGISTER
            && !t.subject.is_empty())
        .then_some(t)
    }

    fn registration_path(&self) -> PathBuf {
        self.home.join("model/translator-registration.json")
    }

    fn register(&self, reg: &Registration) -> Result<()> {
        std::fs::create_dir_all(self.home.join("model"))?;
        crate::util::write_private(&self.registration_path(), &serde_json::to_vec(reg)?)?;
        Ok(())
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

    pub async fn logout(&self) -> Result<()> {
        let _guard = self.refresh_lock.lock().await;
        if let Some(t) = self.load_own_tokens() {
            if let Some(rt) = t.refresh_token {
                self.http
                    .post("https://auth.openai.com/api/accounts/oauth/revoke")
                    .form(&[
                        ("token", rt.as_str()),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", &t.client_id),
                    ])
                    .send()
                    .await?
                    .error_for_status()?;
            }
        }
        let path = self.token_path();
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = g.listener_abort.take() {
            h.abort();
        }
        g.state = "idle".into();
        g.error = None;
        g.pending = None;
        Ok(())
    }

    pub fn status(&self) -> OAuthStatusView {
        let own = self.load_own_tokens();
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
        }
    }

    /// 启动 PKCE S256 浏览器 OAuth 登录，并在本地 loopback 端口等待回调（同时支持远程粘贴回调 URL）
    pub async fn start_login(self: &Arc<Self>) -> Result<OAuthStatusView> {
        let _guard = self.refresh_lock.lock().await;
        let registration: Registration = match std::fs::read(self.registration_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let r = Registration {
                    host: uuid::Uuid::new_v4().urn().to_string(),
                    client_id: REGISTER.into(),
                    subject: None,
                };
                self.register(&r)?;
                r
            }
            Err(e) => return Err(e.into()),
        };
        let nonce = random_urlsafe(24);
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

        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");

        let mut url = reqwest::Url::parse(OPENAI_AUTHORIZE_URL)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &registration.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", OPENAI_OAUTH_SCOPE)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("nonce", &nonce)
            .append_pair("resource", RESOURCE)
            .append_pair("ext_agent_host_id", &registration.host)
            .append_pair("state", &state_param);
        if registration.client_id == REGISTER {
            url.query_pairs_mut()
                .append_pair("agent_name_hint", "Looklook");
        }
        let auth_url = url.to_string();

        let flow = PendingFlow {
            nonce,
            registration,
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
                let Ok(Ok((mut stream, _))) =
                    tokio::time::timeout(remaining, listener.accept()).await
                else {
                    return;
                };
                let mut buf = vec![0u8; 8192];
                let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
                    .await
                {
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
                let fake_full = format!("http://127.0.0.1:{port}{raw_target}");
                let outcome = me
                    .complete_from_callback_url(&fake_full, Some(&expected_state), true)
                    .await;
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
        self.complete_from_callback_url(callback_url, None, false)
            .await?;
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
        if !matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
            || parsed.path() != CALLBACK_PATH
        {
            bail!("callback URL must point to localhost{CALLBACK_PATH}");
        }

        let mut issued = None;
        let mut code: Option<String> = None;
        let mut state: Option<String> = None;
        let mut err: Option<String> = None;
        let mut err_desc: Option<String> = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "client_id" => issued = Some(v.into_owned()),
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                "error_description" => err_desc = Some(v.into_owned()),
                _ => {}
            }
        }

        let _guard = self.refresh_lock.lock().await;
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
            if expected != cur.state_param
                || state.as_deref() != Some(expected)
                || callback_url.trim().split('?').next() != Some(cur.redirect_uri.as_str())
            {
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

        let result = self.exchange(flow, issued, code.unwrap()).await;
        if let Err(e) = &result {
            self.mark_failed(&e.to_string());
        }
        result
    }

    async fn exchange(
        &self,
        flow: PendingFlow,
        issued: Option<String>,
        code: String,
    ) -> Result<()> {
        let mut reg = flow.registration;
        if reg.client_id == REGISTER {
            reg.client_id = issued
                .filter(|v| !v.is_empty() && v != REGISTER)
                .context("missing issued client ID")?;
            self.register(&reg)?;
        } else if issued.as_ref().is_some_and(|id| id != &reg.client_id) {
            bail!("ChatGPT client ID mismatch");
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", reg.client_id.as_str()),
            ("resource", RESOURCE),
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
            bail!("token exchange failed ({status})");
        }
        let val: serde_json::Value = resp.json().await?;
        let jwt = val["id_token"].as_str().context("missing ID token")?;
        let kid = jsonwebtoken::decode_header(jwt)?
            .kid
            .context("missing key ID")?;
        let keys: jsonwebtoken::jwk::JwkSet = self
            .http
            .get("https://auth.openai.com/.well-known/jwks.json")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let key =
            jsonwebtoken::DecodingKey::from_jwk(keys.find(&kid).context("unknown signing key")?)?;
        let mut checks = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
        checks.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        checks.set_audience(&[&reg.client_id]);
        checks.set_issuer(&["https://auth.openai.com"]);
        let claims = jsonwebtoken::decode::<serde_json::Value>(jwt, &key, &checks)?.claims;
        let subject = claims["sub"].as_str().context("missing subject")?;
        if claims["nonce"] != flow.nonce || reg.subject.as_deref().is_some_and(|old| old != subject)
        {
            bail!("ChatGPT identity mismatch");
        }
        reg.subject = Some(subject.into());
        self.register(&reg)?;
        let tokens = parse_token_response(&val, None, &reg.client_id, subject)?;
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
    pub async fn get_valid_tokens(
        &self,
        failed_access_token: Option<&str>,
    ) -> Result<ChatGptTokens> {
        let Some(current) = self.load_own_tokens() else {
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
        let latest = self.load_own_tokens().context("ChatGPT signed out")?;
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

        let rt = latest
            .refresh_token
            .as_deref()
            .context("Sign in to ChatGPT again")?;
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", &latest.client_id),
            ("refresh_token", rt),
            ("resource", RESOURCE),
        ];
        let val: serde_json::Value = self
            .http
            .post(OPENAI_TOKEN_URL)
            .form(&form)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let refreshed =
            parse_token_response(&val, Some(&latest), &latest.client_id, &latest.subject)?;
        self.save_own_tokens(&refreshed)?;
        Ok(refreshed)
    }

    fn mark_failed(&self, msg: &str) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.state = "failed".into();
        g.error = Some(msg.to_string());
    }
}

fn plan_access(scope: &str) -> bool {
    scope
        .split_whitespace()
        .any(|s| s == "chatgpt.tokens.use.direct")
}

fn parse_token_response(
    val: &serde_json::Value,
    prev: Option<&ChatGptTokens>,
    client_id: &str,
    subject: &str,
) -> Result<ChatGptTokens> {
    let scope = val["scope"]
        .as_str()
        .or_else(|| prev.map(|p| p.scope.as_str()))
        .unwrap_or_default();
    if !plan_access(scope) {
        bail!("ChatGPT plan access not granted (chatgpt.tokens.use.direct)")
    }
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
    let email = prev
        .and_then(|p| p.email.clone())
        .or_else(|| id_token.as_deref().and_then(extract_email_from_jwt));
    Ok(ChatGptTokens {
        access_token,
        refresh_token,
        id_token,
        client_id: client_id.into(),
        subject: subject.into(),
        scope: scope.into(),
        email,
        expires_at_ms,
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

fn extract_exp_ms_from_jwt(jwt: &str) -> Option<i64> {
    let payload = decode_jwt_payload(jwt)?;
    payload
        .get("exp")
        .and_then(|v| v.as_i64())
        .map(|s| s * 1000)
}

fn random_urlsafe(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requires_independent_registration_and_plan_permission() {
        let dir = tempfile::tempdir().unwrap();
        let auth = ChatGptOAuth::new(dir.path().into());
        std::fs::create_dir_all(dir.path().join("model")).unwrap();
        std::fs::write(
            auth.token_path(),
            br#"{"access_token":"legacy","source":"translator"}"#,
        )
        .unwrap();
        assert!(!auth.status().has_token);
        assert!(auth.get_valid_tokens(None).await.is_err());
        let flow = auth.start_login().await.unwrap();
        let url = reqwest::Url::parse(flow.auth_url.as_ref().unwrap()).unwrap();
        assert!(url.as_str().starts_with(OPENAI_AUTHORIZE_URL));
        let params = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(params["client_id"], REGISTER);
        assert_eq!(params["resource"], RESOURCE);
        assert!(plan_access(&params["scope"]));
        assert!(params["redirect_uri"].starts_with("http://127.0.0.1:"));
        assert!(auth
            .submit_callback_url(&format!(
                "{}?code=test&state={}",
                params["redirect_uri"], params["state"]
            ))
            .await
            .is_err());
        assert!(!auth.status().has_token);
        assert!(!plan_access("openid chatgpt.tokens.use.direct.other"));
        assert!(parse_token_response(
            &serde_json::json!({"access_token":"x","scope":"openid"}),
            None,
            "app",
            "user"
        )
        .is_err());
    }
}

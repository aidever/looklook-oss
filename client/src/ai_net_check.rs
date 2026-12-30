//! OpenAI / Claude / Gemini 域名的连通性与 Cloudflare / 风控 / 地区封锁检测。
//!
//! 401（未认证）或正常的 API 参数/鉴权错误表示请求已经到达目标服务且未被 WAF / 风控拦截，判定为连通正常（`ok`）；
//! 命中 Cloudflare Challenge（`cf-mitigated`、CF HTML 验证页、1020/1015）、第三方 WAF/验证码页、
//! 地区限制（`unsupported_country_region_territory`、`User location is not supported`、451）
//! 或请求限流（429）时明确区分并回报 `cf_ray`、HTTP 状态码与摘要。

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

static LAST_REPORT: Mutex<Option<CheckReport>> = Mutex::new(None);

/// 最近一次 AI 网络体检的结果（供运维健康面板快速读取，不阻塞发网络请求）
pub fn last_report() -> Option<CheckReport> {
    LAST_REPORT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
pub(crate) fn set_last_report_for_test(report: Option<CheckReport>) {
    *LAST_REPORT.lock().unwrap_or_else(|e| e.into_inner()) = report;
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

struct Target {
    provider: &'static str,
    domain: &'static str,
    url: &'static str,
    headers: &'static [(&'static str, &'static str)],
}

const TARGETS: &[Target] = &[
    Target { provider: "openai", domain: "api.openai.com", url: "https://api.openai.com/v1/models", headers: &[] },
    Target { provider: "openai", domain: "chatgpt.com", url: "https://chatgpt.com/backend-api/me", headers: &[] },
    Target { provider: "claude", domain: "api.anthropic.com", url: "https://api.anthropic.com/v1/models", headers: &[] },
    Target { provider: "claude", domain: "claude.ai", url: "https://claude.ai/api/organizations", headers: &[] },
    // Google 对完全无凭据的 GET /v1beta/models 返回通用的 403 PERMISSION_DENIED / ACCESS_DENIED，
    // 无法与真实拒绝区分；附带占位 x-goog-api-key 后返回 400 API_KEY_INVALID，且不污染展示的 URL。
    Target {
        provider: "gemini",
        domain: "generativelanguage.googleapis.com",
        url: "https://generativelanguage.googleapis.com/v1beta/models",
        headers: &[("x-goog-api-key", "looklook-probe")],
    },
    Target { provider: "gemini", domain: "gemini.google.com", url: "https://gemini.google.com/", headers: &[] },
];

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub provider: &'static str,
    pub domain: &'static str,
    pub url: &'static str,
    /// `ok` | `blocked_cf` | `blocked_region` | `blocked_risk` | `unreachable` | `unknown` | `challenge` | `rate_limited`
    pub status: &'static str,
    pub http_status: Option<u16>,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cf_ray: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cf_colo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ProbeResult {
    pub fn is_inconclusive(&self) -> bool {
        matches!(self.status, "unknown" | "challenge")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub checked_at: i64,
    pub items: Vec<ProbeResult>,
}

/// 并发探测 OpenAI / Claude / Gemini 的核心域名
pub async fn run() -> CheckReport {
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(3))
        .user_agent("Mozilla/5.0 (compatible; LooklookNetCheck/1.0)")
        .build()
        .unwrap_or_default();

    // 让探测跟随调用方的生命周期，关闭出口 IP 监控时一起取消未完成的请求。
    let items = futures_util::future::join_all(TARGETS.iter().map(|target| probe_one(&client, target))).await;
    let report = CheckReport {
        checked_at: crate::util::system_ms(),
        items,
    };
    *LAST_REPORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(report.clone());
    report
}

async fn probe_one(client: &reqwest::Client, target: &Target) -> ProbeResult {
    let start = Instant::now();
    let mut req = client
        .get(target.url)
        .header("Accept", "application/json, text/html;q=0.9");
    for &(name, value) in target.headers {
        req = req.header(name, value);
    }
    let mut resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let latency_ms = start.elapsed().as_millis() as u64;
            let reason = if e.is_timeout() {
                "timeout".to_string()
            } else if e.is_connect() {
                let s = e.to_string().to_lowercase();
                if s.contains("dns") || s.contains("resolve") || s.contains("lookup") {
                    "dns".to_string()
                } else if s.contains("tls") || s.contains("ssl") || s.contains("cert") || s.contains("handshake") {
                    "tls".to_string()
                } else {
                    "connect".to_string()
                }
            } else {
                "network".to_string()
            };
            return ProbeResult {
                provider: target.provider,
                domain: target.domain,
                url: target.url,
                status: "unreachable",
                http_status: None,
                latency_ms,
                cf_ray: None,
                cf_colo: None,
                reason: Some(reason),
            };
        }
    };

    let status_code = resp.status().as_u16();
    let headers = resp.headers();
    let server = headers.get("server").and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
    let content_type = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
    let cf_mitigated = headers.get("cf-mitigated").and_then(|v| v.to_str().ok()).map(|s| s.to_lowercase());
    let cf_ray = headers.get("cf-ray").and_then(|v| v.to_str().ok()).map(String::from);
    let cf_colo = cf_ray.as_deref().and_then(|r| r.rsplit_once('-')).map(|(_, colo)| colo.to_string()).filter(|c| !c.is_empty());

    // 流式读取前 8 KiB 用于特征识别，避免拉取大页面，也避免慢网速超时丢弃已读到的头部内容
    let body = {
        let mut buf = Vec::with_capacity(8192);
        let read_fut = async {
            while buf.len() < 8192 {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        let remain = 8192 - buf.len();
                        let take = chunk.len().min(remain);
                        buf.extend_from_slice(&chunk[..take]);
                    }
                    _ => break,
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(4), read_fut).await;
        String::from_utf8_lossy(&buf).into_owned()
    };
    let latency_ms = start.elapsed().as_millis() as u64;

    let (status, reason) = classify(
        status_code,
        &server,
        &content_type,
        cf_mitigated.as_deref(),
        cf_ray.is_some(),
        &body,
    );

    ProbeResult {
        provider: target.provider,
        domain: target.domain,
        url: target.url,
        status,
        http_status: Some(status_code),
        latency_ms,
        cf_ray,
        cf_colo,
        reason,
    }
}

/// 根据 HTTP 状态码、响应头与响应体判断是否被 Cloudflare / WAF / 地区封锁 / 风控拦截。
/// 401（未认证）及正常的无 API Key 鉴权提示（如 Gemini 403 unregistered callers）均视为连通正常。
pub(crate) fn classify(
    code: u16,
    server: &str,
    content_type: &str,
    cf_mitigated: Option<&str>,
    has_cf_ray: bool,
    body: &str,
) -> (&'static str, Option<String>) {
    let lower = body.to_lowercase();
    let is_cf = server.contains("cloudflare") || has_cf_ray;
    let is_html = content_type.contains("text/html");

    // 1. 明确的 Cloudflare 显式 IP 封禁（1006/1007/1008/1106 或 "Your IP address has been banned"）
    //    优先于普通 cf-mitigated: challenge，避免与非浏览器反机器人验证混淆
    let cf_ip_ban_markers = [
        "your ip address has been banned",
        "error 1006",
        "error 1007",
        "error 1008",
        "error 1106",
    ];
    if matches!(code, 403 | 429 | 503 | 520..=530)
        && is_cf
        && cf_ip_ban_markers.iter().any(|m| lower.contains(m))
    {
        return ("blocked_cf", Some("cf_ip_ban".into()));
    }

    // 2. 明确的 Cloudflare 挑战头（cf-mitigated: challenge 等）
    if let Some(m) = cf_mitigated {
        if m == "challenge" {
            return ("challenge", Some("cf_challenge".into()));
        }
    }

    // 2. 401 未认证明确不算风控
    if code == 401 {
        return ("ok", None);
    }

    // 3. 地区/合规封锁（451 或 403/400 返回明确的地区不支持信息）
    if code == 451 {
        return ("blocked_region", Some("http_451".into()));
    }
    let region_markers = [
        "unsupported_country_region_territory",
        "country, region, or territory not supported",
        "user location is not supported",
        "location is not supported",
        "not available in your country",
        "not available in your region",
        "region is not supported",
    ];
    if matches!(code, 400 | 403) && region_markers.iter().any(|m| lower.contains(m)) {
        let why = if lower.contains("unsupported_country") || lower.contains("country, region") {
            "unsupported_region"
        } else if lower.contains("user location is not supported") || lower.contains("location is not supported") {
            "location_not_supported"
        } else {
            "region_forbidden"
        };
        return ("blocked_region", Some(why.into()));
    }

    // 4. Cloudflare WAF / Bot Fight / Turnstile / 1020 / 1015 拦截页
    let cf_markers = [
        "cf-browser-verification",
        "/cdn-cgi/challenge-platform",
        "just a moment...",
        "attention required! | cloudflare",
        "sorry, you have been blocked",
        "cf-turnstile",
        "error 1020",
        "error 1015",
        "you are unable to access",
        "enable javascript and cookies to continue",
    ];
    if matches!(code, 403 | 429 | 503 | 520..=530) && is_cf && cf_markers.iter().any(|m| lower.contains(m)) {
        if lower.contains("error 1020") || lower.contains("been blocked") || lower.contains("you are unable to access") {
            return ("blocked_cf", Some("cf_waf_block".into()));
        }
        if lower.contains("error 1015") {
            return ("rate_limited", Some("cf_rate_limit".into()));
        }
        return ("challenge", Some("cf_challenge".into()));
    }

    // 5. 非 Cloudflare 的通用 WAF / 验证码 / Google Sorry 页
    let waf_markers = [
        "/sorry/index",
        "unusual traffic from your computer",
        "g-recaptcha",
        "hcaptcha",
        "bot detection",
        "web application firewall",
    ];
    if matches!(code, 403 | 429 | 503) && is_html && waf_markers.iter().any(|m| lower.contains(m)) {
        return ("blocked_risk", Some("waf_or_captcha".into()));
    }

    if code == 429 {
        return ("rate_limited", Some("http_429".into()));
    }

    // 匿名探测只认明确的鉴权提示。普通权限拒绝无法证明 IP 被封或账号可用。
    if code == 403 {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(body) {
            if json.pointer("/error/details/error_code").and_then(|v| v.as_str()) == Some("account_session_invalid") {
                return ("ok", None);
            }
        }
        let auth_markers = [
            "unregistered callers", "missing api key", "api key is required",
            "authentication required", "missing bearer", "invalid_api_key",
        ];
        if !is_html && auth_markers.iter().any(|m| lower.contains(m)) {
            return ("ok", None);
        }
        return ("unknown", Some("http_403".into()));
    }

    // 2xx / 3xx / 400 / 404 / 405 等说明已正常抵达目标服务
    if (200..400).contains(&code) || matches!(code, 400 | 404 | 405) {
        return ("ok", None);
    }

    ("unreachable", Some(format!("http_{code}")))
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn unauthorized_401_is_ok() {
        let (st, reason) = classify(401, "cloudflare", "application/json", None, true, r#"{"error":{"message":"You didn't provide an API key"}}"#);
        assert_eq!(st, "ok");
        assert!(reason.is_none());
    }

    #[test]
    fn cf_mitigated_challenge_is_inconclusive() {
        let (st, reason) = classify(403, "cloudflare", "text/html", Some("challenge"), true, "<html>Just a moment...</html>");
        assert_eq!(st, "challenge");
        assert_eq!(reason.as_deref(), Some("cf_challenge"));
    }

    #[test]
    fn cf_html_block_page_is_blocked_cf() {
        let (st, reason) = classify(403, "cloudflare", "text/html; charset=utf-8", None, true, "<title>Attention Required! | Cloudflare</title>Sorry, you have been blocked");
        assert_eq!(st, "blocked_cf");
        assert_eq!(reason.as_deref(), Some("cf_waf_block"));
    }

    #[test]
    fn openai_geo_block_is_blocked_region() {
        let (st, reason) = classify(403, "cloudflare", "application/json", None, true, r#"{"error":{"code":"unsupported_country_region_territory","message":"Country, region, or territory not supported"}}"#);
        assert_eq!(st, "blocked_region");
        assert_eq!(reason.as_deref(), Some("unsupported_region"));
    }

    #[test]
    fn gemini_unregistered_403_is_ok() {
        let (st, reason) = classify(403, "scaffolding on httpserver2", "application/json", None, false, r#"{"error":{"code":403,"message":"Method doesn't allow unregistered callers (callers without established identity). Please use API Key or other form of API consumer identity to call this API."}}"#);
        assert_eq!(st, "ok");
        assert!(reason.is_none());
    }

    #[test]
    fn gemini_probe_header_and_invalid_key_400() {
        let gemini_api = super::TARGETS.iter().find(|t| t.domain == "generativelanguage.googleapis.com").unwrap();
        assert_eq!(gemini_api.headers, &[("x-goog-api-key", "looklook-probe")]);
        for target in super::TARGETS.iter().filter(|t| t.domain != "generativelanguage.googleapis.com") {
            assert!(target.headers.is_empty(), "unexpected probe headers for {}", target.domain);
        }

        let invalid_key = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID","domain":"googleapis.com","metadata":{"service":"generativelanguage.googleapis.com"}}]}}"#;
        assert_eq!(classify(400, "scaffolding on HTTPServer2", "application/json; charset=UTF-8", None, false, invalid_key), ("ok", None));

        let geo_block = r#"{"error":{"code":400,"message":"User location is not supported for the API use.","status":"FAILED_PRECONDITION"}}"#;
        assert_eq!(classify(400, "scaffolding on HTTPServer2", "application/json; charset=UTF-8", None, false, geo_block), ("blocked_region", Some("location_not_supported".into())));
    }

    #[test]
    fn google_sorry_captcha_is_blocked_risk() {
        let (st, reason) = classify(429, "gws", "text/html", None, false, "<html>Our systems have detected unusual traffic from your computer network /sorry/index</html>");
        assert_eq!(st, "blocked_risk");
        assert_eq!(reason.as_deref(), Some("waf_or_captcha"));
    }

    #[test]
    fn cf_explicit_ip_ban_is_cf_ip_ban() {
        let (st1, r1) = classify(403, "cloudflare", "text/html", None, true, "<html>Error 1006: Access denied. Your IP address has been banned.</html>");
        assert_eq!(st1, "blocked_cf");
        assert_eq!(r1.as_deref(), Some("cf_ip_ban"));

        let (st2, r2) = classify(403, "cloudflare", "text/html", Some("challenge"), true, "<html>Error 1106</html>");
        assert_eq!(st2, "blocked_cf");
        assert_eq!(r2.as_deref(), Some("cf_ip_ban"));
    }

    #[test]
    fn anonymous_web_and_api_responses() {
        let claude = r#"{"error":{"details":{"error_code":"account_session_invalid"},"message":"Invalid authorization","type":"permission_error"}}"#;
        assert_eq!(classify(403, "cloudflare", "application/json", None, true, claude), ("ok", None));
        assert_eq!(classify(401, "cloudflare", "application/json", None, true, r#"{"detail":"Unauthorized"}"#), ("ok", None));
        let gemini = r#"{"error":{"status":"PERMISSION_DENIED","details":[{"reason":"ACCESS_DENIED"}]}}"#;
        for body in [gemini, "Request not allowed", "Missing permissions for API key", ""] {
            assert_eq!(classify(403, "", "application/json", None, false, body).0, "unknown");
        }
        assert_eq!(classify(403, "cloudflare", "text/html", None, true, "Access denied").0, "unknown");
        assert_eq!(classify(403, "cloudflare", "text/html", None, true, "Just a moment...").0, "challenge");
        assert_eq!(classify(429, "", "application/json", None, false, "").0, "rate_limited");
    }
}

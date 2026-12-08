//! 统一的对外分享基址（Origin）解析：
//! 供会话分享、文档分享等所有需要生成“发给团队/外部同事的链接”的场景共用。
//!
//! 优先级（从高到低）：
//! 1. `custom_https`：用户在“网络与访问”中配置的公网 HTTPS 反代 / 隧道 / 域名地址
//! 2. `direct_https`：本机 `direct_tls` 已就绪的公网 IPv4 / IPv6 HTTPS 直连地址
//! 3. `custom`：用户配置的其他自定义穿透 / DDNS / 端口映射地址（非回环）
//! 4. `lan`：开启局域网访问（`allow_lan`）时的本机局域网地址
//!
//! 严格过滤：绝不返回 `127.0.0.1`、`localhost`、链路本地地址或个人平台中转域名。

use std::collections::HashSet;
use std::net::IpAddr;

use looklook_protocol::direct::{DirectEndpoint, EndpointKind};
use serde::{Deserialize, Serialize};

use crate::direct_tls::parse_custom_url;
use crate::gateway::App;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareOrigin {
    /// 规范化的 Origin（不含末尾 `/`），如 `https://team.example.com` 或 `http://192.168.1.10:1234`
    pub origin: String,
    /// `custom_https` | `direct_https` | `custom` | `lan`
    pub kind: String,
    /// 是否公网/穿透可达（`false` 表示仅局域网或内网）
    pub public: bool,
}

fn normalize_origin(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let u = reqwest::Url::parse(s).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    let host = u.host_str()?.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return None;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = ip.to_canonical();
        let unusable = ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_multicast()
            || match ip {
                IpAddr::V4(v) => v.is_link_local() || v.is_broadcast(),
                IpAddr::V6(v) => (v.segments()[0] & 0xffc0) == 0xfe80,
            };
        if unusable {
            return None;
        }
    }
    Some(u.origin().ascii_serialization())
}

fn push_unique(out: &mut Vec<ShareOrigin>, seen: &mut HashSet<String>, raw: &str, kind: &str, public: bool) {
    let Some(origin) = normalize_origin(raw) else { return };
    if seen.insert(origin.clone()) {
        out.push(ShareOrigin { origin, kind: kind.to_string(), public });
    }
}

/// 纯数据收集逻辑（便于单元测试）：按优先级聚合本机所有对外可达的分享基址。
pub fn collect_origins(
    custom_urls: &[String],
    endpoints: &[DirectEndpoint],
    allow_lan: bool,
    lan_ips: &[IpAddr],
    port: u16,
) -> Vec<ShareOrigin> {
    let mut custom_https = Vec::new();
    let mut custom_other = Vec::new();
    for raw in custom_urls {
        let Ok(parsed) = parse_custom_url(raw, port) else { continue };
        let is_public = parsed.kind != EndpointKind::Lan;
        if let Some(https_origin) = parsed.https_origin.as_deref() {
            custom_https.push((https_origin.to_string(), is_public));
        } else {
            let candidate = if parsed.canonical.contains("://") {
                parsed.canonical
            } else {
                format!("http://{}", parsed.canonical)
            };
            custom_other.push((candidate, is_public));
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // 1. 用户自设公网 HTTPS 地址优先，内网 HTTPS 次之
    for (url, _) in custom_https.iter().filter(|(_, p)| *p) {
        push_unique(&mut out, &mut seen, url, "custom_https", true);
    }

    // 2. 自动公网 HTTPS 直连（direct_tls 有效端点）
    for ep in endpoints {
        if matches!(ep.kind, EndpointKind::Public | EndpointKind::Ipv6) && ep.url.starts_with("https://") {
            push_unique(&mut out, &mut seen, &ep.url, "direct_https", true);
        }
    }

    // 3. 用户自设的其他地址（内网 HTTPS / 显式 HTTP / 自定义穿透端口）
    for (url, is_public) in custom_https.iter().filter(|(_, p)| !*p) {
        push_unique(&mut out, &mut seen, url, "custom_https", *is_public);
    }
    for (url, is_public) in &custom_other {
        push_unique(&mut out, &mut seen, url, "custom", *is_public);
    }

    // 4. 局域网地址（需开启 allow_lan）
    if allow_lan && port > 0 {
        for ip in lan_ips {
            let url = match ip {
                IpAddr::V4(v4) => format!("http://{v4}:{port}"),
                IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
            };
            push_unique(&mut out, &mut seen, &url, "lan", false);
        }
    }

    out
}

/// 解析当前机器对外可达的分享基址列表。
pub fn resolve_origins(app: &App) -> Vec<ShareOrigin> {
    let acc = app.access();
    let dir = app.direct.config();
    let endpoints = app.direct.endpoints(&acc);
    let lan_ips = if acc.allow_lan {
        crate::gateway::access::own_lan_ips()
    } else {
        Vec::new()
    };
    collect_origins(&dir.custom_urls, &endpoints, acc.allow_lan, &lan_ips, app.ui_addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn ep(kind: EndpointKind, url: &str) -> DirectEndpoint {
        DirectEndpoint { kind, url: url.to_string(), web_tls: true, until: 0 }
    }

    #[test]
    fn prioritizes_custom_https_then_direct_then_custom_then_lan() {
        let custom = vec![
            "http://ddns.example.com:8080".to_string(),
            "https://team.example.com/".to_string(),
        ];
        let eps = vec![
            ep(EndpointKind::Public, "https://203.0.113.10:1234"),
            ep(EndpointKind::Lan, "http://192.168.1.8:1234"),
        ];
        let lans = vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 8)), IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))];
        let got = collect_origins(&custom, &eps, true, &lans, 1234);
        let urls: Vec<(&str, &str, bool)> = got.iter().map(|x| (x.origin.as_str(), x.kind.as_str(), x.public)).collect();
        assert_eq!(
            urls,
            vec![
                ("https://team.example.com", "custom_https", true),
                ("https://203.0.113.10:1234", "direct_https", true),
                ("http://ddns.example.com:8080", "custom", true),
                ("http://192.168.1.8:1234", "lan", false),
            ]
        );
    }

    #[test]
    fn excludes_lan_when_disabled_and_filters_loopback() {
        let custom = vec!["http://127.0.0.1:1234".to_string(), "http://localhost:1234".to_string()];
        let lans = vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 8))];
        let got = collect_origins(&custom, &[], false, &lans, 1234);
        assert!(got.is_empty());
    }

    #[test]
    fn formats_ipv6_lan_and_deduplicates() {
        let custom = vec!["https://team.example.com".to_string(), "https://team.example.com/".to_string()];
        let lans = vec![IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1))];
        let got = collect_origins(&custom, &[], true, &lans, 8443);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].origin, "https://team.example.com");
        assert_eq!(got[1].origin, "http://[fd00::1]:8443");
    }
}

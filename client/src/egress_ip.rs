//! 出口 IP 定时检测与 AI 连通性联动（管理台“系统”页 + 全局微状态条）。
//!
//! - 两段式策略：默认关闭，开启后每 10 分钟跑一次极轻量纯 IP 探活（IPv4 优先走纯 IPv4 域名源 `api4.ipify.org` / `ipv4.icanhazip.com`，
//!   保证命中域名代理分流规则且不被双栈 IPv6 干扰；同时轻量补查 `www.cloudflare.com/cdn-cgi/trace` 拿 `colo`/`loc`/`warp`；
//!   IPv6 并行探测）。仅在首次探测、IP 变更、上次富化失败/缓存超 24 小时或手动刷新时，才调用免 Key GeoIP/ASN/类型富化源。
//! - 当检测到出口 IP 变更、首次探测、上次异常恢复或手动刷新时，自动联动 `crate::ai_net_check::run()` 探测 OpenAI / Claude / Gemini 连通性。
//! - 所有检测请求默认走标准 `reqwest::Client`（自动继承系统/环境代理配置），保证与本机终端 CLI 的实际出口口径一致。

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

/// 定时轻探活间隔（10 分钟）
const PROBE_INTERVAL: Duration = Duration::from_secs(600);
/// 富化信息缓存时长（24 小时）
const ENRICH_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// 出口漂移黄灯提示窗口（30 分钟后自动回落，历史时间线保留）
const DRIFT_WARN_TTL_MS: i64 = 30 * 60 * 1000;
/// 手动刷新防刷冷却（15 秒）
const REFRESH_COOLDOWN_MS: i64 = 15_000;
/// 历史漂移记录上限
const MAX_HISTORY: usize = 20;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const CF_TRACE_TIMEOUT: Duration = Duration::from_secs(3);
const V6_TIMEOUT: Duration = Duration::from_secs(3);
const ENRICH_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Serialize)]
pub struct AiEndpoint {
    provider: &'static str,
    kind: &'static str,
    status: &'static str,
    http_status: Option<u16>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AiSummary {
    /// `ok` | `blocked_cf` | `blocked_region` | `blocked_risk` | `unreachable` | `rate_limited` | `unknown`
    pub claude: String,
    pub openai: String,
    pub gemini: String,
    pub endpoints: Vec<AiEndpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cf_colo: Option<String>,
    pub checked_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EgressHistoryItem {
    pub t: i64,
    /// `init` | `drift` | `v6_leak` | `error`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isp: Option<String>,
    /// `ok` | `warn` | `danger`
    pub level: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EgressSnapshot {
    pub checked_at: i64,
    pub enriched_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6_country_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6_asn: Option<String>,
    pub ipv6_is_datacenter: bool,
    pub v6_leak: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isp: Option<String>,
    /// `residential` | `datacenter` | `mobile` | `business` | `unknown`
    pub usage_type: String,
    pub is_datacenter: bool,
    pub is_proxy: bool,
    pub is_vpn: bool,
    pub is_tor: bool,
    pub is_abuser: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cf_colo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warp: Option<String>,
    pub drifted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drifted_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_country_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl EgressSnapshot {
    pub fn drift_active_at(&self, now_ms: i64) -> bool {
        self.drifted
            && self
                .drifted_at
                .is_some_and(|t| now_ms.saturating_sub(t) < DRIFT_WARN_TTL_MS)
    }

    /// 综合状态：`pending` | `ok` | `warn` | `danger`
    pub fn status_level_at(&self, now_ms: i64) -> &'static str {
        if self.checked_at == 0 {
            return "pending";
        }
        if self.ip.is_none() || self.error.is_some() {
            return "danger";
        }
        if self.ai_blocked() {
            return "danger";
        }
        if self.v6_leak || self.drift_active_at(now_ms) || self.is_tor || self.is_abuser {
            return "warn";
        }
        "ok"
    }

    pub fn status_level(&self) -> &'static str {
        self.status_level_at(crate::util::system_ms())
    }

    pub fn ai_blocked(&self) -> bool {
        self.ai.as_ref().is_some_and(|ai| {
            [ai.claude.as_str(), ai.openai.as_str(), ai.gemini.as_str()]
                .iter()
                .any(|s| *s != "ok" && *s != "unknown" && !s.is_empty())
        })
    }

    fn redacted(&self) -> Self {
        let mut s = self.clone();
        s.ip = None;
        s.ipv6 = None;
        s.prev_ip = None;
        s
    }
}

#[derive(Default)]
struct State {
    current: EgressSnapshot,
    history: VecDeque<EgressHistoryItem>,
}

pub struct EgressMonitor {
    enabled: tokio::sync::watch::Sender<bool>,
    state: Mutex<State>,
    probe_lock: tokio::sync::Mutex<()>,
    checking: AtomicBool,
    last_refresh_at: AtomicI64,
}

impl EgressMonitor {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            enabled: tokio::sync::watch::Sender::new(false),
            state: Mutex::new(State::default()),
            probe_lock: tokio::sync::Mutex::new(()),
            checking: AtomicBool::new(false),
            last_refresh_at: AtomicI64::new(0),
        })
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.enabled.send_if_modified(|value| {
            if *value == enabled {
                return false;
            }
            *value = enabled;
            if !enabled {
                *state = State::default();
                self.last_refresh_at.store(0, Ordering::Relaxed);
            }
            true
        });
    }

    /// 关闭时只等待设置变化。开启后立即检测，之后每 10 分钟一次。
    pub async fn run(self: Arc<Self>) {
        let mut enabled = self.enabled.subscribe();
        loop {
            if !*enabled.borrow_and_update() {
                let _ = enabled.changed().await;
                continue;
            }
            self.probe(false).await;
            tokio::select! {
                _ = enabled.changed() => {},
                _ = tokio::time::sleep(PROBE_INTERVAL) => {},
            }
        }
    }

    /// 手动强制刷新（先拿串行锁再做 15s 防刷冷却；失败态不锁死，允许立即重试）
    pub async fn refresh(&self, admin: bool) -> Value {
        if !admin {
            return self.view_for(false);
        }
        let _serial = self.probe_lock.lock().await;
        let now = crate::util::system_ms();
        let last = self.last_refresh_at.load(Ordering::Relaxed);
        let (checked_at, has_error) = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (s.current.checked_at, s.current.error.is_some())
        };
        if should_skip_refresh(checked_at, has_error, last, now) {
            return self.view_for(true);
        }
        let ok = self.probe_locked(true).await;
        if ok {
            self.last_refresh_at
                .store(crate::util::system_ms(), Ordering::Relaxed);
        }
        self.view_for(true)
    }

    /// 全局状态栏用的精简摘要（挂在 `/api/status` 的 `metrics.egress` 下）
    pub fn brief_for(&self, admin: bool) -> Value {
        if !*self.enabled.borrow() {
            return Value::Null;
        }
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = &s.current;
        let now = crate::util::system_ms();
        let checking = self.checking.load(Ordering::Relaxed);
        serde_json::json!({
            "status": cur.status_level_at(now),
            "checking": checking,
            "checked_at": cur.checked_at,
            "ip": if admin { cur.ip.as_deref() } else { None },
            "ipv6": if admin { cur.ipv6.as_deref() } else { None },
            "ipv6_country_code": cur.ipv6_country_code,
            "ipv6_asn": cur.ipv6_asn,
            "v6_leak": cur.v6_leak,
            "country_code": cur.country_code,
            "city": cur.city,
            "asn": cur.asn,
            "isp": cur.isp,
            "usage_type": cur.usage_type,
            "is_datacenter": cur.is_datacenter,
            "is_proxy": cur.is_proxy || cur.is_vpn || cur.is_tor,
            "cf_colo": cur.cf_colo,
            "drifted": cur.drift_active_at(now),
            "drifted_at": cur.drifted_at,
            "prev_ip": if admin { cur.prev_ip.as_deref() } else { None },
            "prev_country_code": cur.prev_country_code,
            "ai": cur.ai,
            "ai_blocked": cur.ai_blocked(),
            "error": cur.error,
        })
    }

    /// 供翻译官读取当前出口国家码、漂移状态及 IPv6 泄漏标记（探活失败时返回 None 以标记 ip_pending）
    pub fn snapshot_country(&self) -> (Option<String>, bool, bool) {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = crate::util::system_ms();
        let live_country = if s.current.error.is_some() {
            None
        } else {
            s.current.country_code.clone()
        };
        (
            live_country,
            s.current.drift_active_at(now),
            s.current.v6_leak,
        )
    }

    /// `/system` 详情卡用的完整视图（含漂移历史时间线）
    pub fn view_for(&self, admin: bool) -> Value {
        if !*self.enabled.borrow() {
            return serde_json::json!({ "status": "disabled", "checking": false });
        }
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = if admin {
            s.current.clone()
        } else {
            s.current.redacted()
        };
        let history: Vec<EgressHistoryItem> = s
            .history
            .iter()
            .map(|h| {
                if admin {
                    h.clone()
                } else {
                    let mut x = h.clone();
                    x.ip = None;
                    x.prev_ip = None;
                    x
                }
            })
            .collect();
        serde_json::json!({
            "status": cur.status_level(),
            "checking": self.checking.load(Ordering::Relaxed),
            "interval_secs": PROBE_INTERVAL.as_secs(),
            "current": cur,
            "history": history,
        })
    }

    async fn probe(&self, force: bool) -> bool {
        let _serial = self.probe_lock.lock().await;
        self.probe_locked(force).await
    }

    /// 必须在持有 `self.probe_lock` 时调用；返回本次探测是否拿到有效出口 IP
    async fn probe_locked(&self, force: bool) -> bool {
        let mut enabled = self.enabled.subscribe();
        if !*enabled.borrow() {
            return false;
        }
        // 定时与手动探测共用此入口，关闭时取消在途请求。
        tokio::select! {
            biased;
            _ = enabled.changed() => false,
            ok = self.collect_probe(force) => ok,
        }
    }

    async fn collect_probe(&self, force: bool) -> bool {
        self.checking.store(true, Ordering::SeqCst);
        let _guard = CheckingGuard(&self.checking);

        let now = crate::util::system_ms();
        let prev = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .clone();

        let client = build_client(PROBE_TIMEOUT);
        let cf_client = build_client(CF_TRACE_TIMEOUT);
        let v6_client = build_client(V6_TIMEOUT);

        let (v4_res, cf_res, v6_res) = tokio::join!(
            probe_v4(&client),
            probe_cf_trace(&cf_client),
            probe_v6(&v6_client),
        );

        let v4_ip = v4_res.or_else(|| {
            cf_res
                .as_ref()
                .filter(|c| c.ip.parse::<Ipv4Addr>().is_ok())
                .map(|c| c.ip.clone())
        });

        let Some(ip) = v4_ip else {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !*self.enabled.borrow() {
                return false;
            }
            s.current.checked_at = now;
            s.current.error = Some("probe_failed".to_string());
            if prev.error.is_none() {
                push_history(
                    &mut s.history,
                    EgressHistoryItem {
                        t: now,
                        kind: "error".to_string(),
                        prev_ip: prev.ip.clone(),
                        prev_country: prev.country_code.clone(),
                        ip: None,
                        country_code: None,
                        city: None,
                        isp: None,
                        level: "danger".to_string(),
                        note: "出口 IP 探测失败，请检查网络连接或代理配置".to_string(),
                    },
                );
            }
            return false;
        };

        let ip_changed = prev.ip.as_deref() != Some(ip.as_str());
        let is_first = prev.ip.is_none();
        let enrich_stale = prev.enriched_at == 0 || (now.saturating_sub(prev.enriched_at) > ENRICH_TTL_MS);
        let need_enrich = force || is_first || ip_changed || enrich_stale || prev.country_code.is_none();

        let enrich_res = if need_enrich {
            let enrich_client = build_client(ENRICH_TIMEOUT);
            enrich_ip(&enrich_client, &ip).await
        } else {
            None
        };

        let mut next = build_next_snapshot(&prev, ip, v6_res.clone(), cf_res.as_ref(), enrich_res, now);

        // 检测 IPv6 归属国 + ASN/机房属性（识别 v4 走代理、v6 泄漏直连，含同国家机房泄露）
        if let Some(v6) = &v6_res {
            let v6_changed = prev.ipv6.as_deref() != Some(v6.as_str());
            if force || v6_changed || prev.ipv6_country_code.is_none() {
                let enrich_client = build_client(ENRICH_TIMEOUT);
                if let Some(info) = enrich_ip(&enrich_client, v6).await {
                    next.ipv6_country_code = info.country_code;
                    next.ipv6_asn = info.asn;
                    next.ipv6_is_datacenter = info.is_datacenter;
                } else if !v6_changed {
                    next.ipv6_country_code = prev.ipv6_country_code.clone();
                    next.ipv6_asn = prev.ipv6_asn.clone();
                    next.ipv6_is_datacenter = prev.ipv6_is_datacenter;
                } else {
                    next.ipv6_country_code = None;
                    next.ipv6_asn = None;
                    next.ipv6_is_datacenter = false;
                }
            } else {
                next.ipv6_country_code = prev.ipv6_country_code.clone();
                next.ipv6_asn = prev.ipv6_asn.clone();
                next.ipv6_is_datacenter = prev.ipv6_is_datacenter;
            }
            next.v6_leak = detect_v6_leak(
                next.country_code.as_deref(),
                next.asn.as_deref(),
                next.is_datacenter,
                next.ipv6_country_code.as_deref(),
                next.ipv6_asn.as_deref(),
                next.ipv6_is_datacenter,
            );
        } else {
            next.ipv6_country_code = None;
            next.ipv6_asn = None;
            next.ipv6_is_datacenter = false;
            next.v6_leak = false;
        }

        // 记录漂移状态（30 分钟后自动回落，手动刷新确认后清除）
        if !is_first && ip_changed {
            next.drifted = true;
            next.drifted_at = Some(now);
            next.prev_ip = prev.ip.clone();
            next.prev_country_code = prev.country_code.clone();
        } else if !force && prev.drift_active_at(now) {
            next.drifted = true;
            next.drifted_at = prev.drifted_at;
            next.prev_ip = prev.prev_ip.clone();
            next.prev_country_code = prev.prev_country_code.clone();
        } else {
            next.drifted = false;
            next.drifted_at = None;
            next.prev_ip = None;
            next.prev_country_code = None;
        }

        // 首次探测、IP 变更、上次异常/拦截待恢复或手动刷新时，自动联动 ai_net_check
        let need_ai_check =
            force || is_first || ip_changed || prev.ai.is_none() || prev.error.is_some() || prev.ai_blocked();
        if need_ai_check {
            let report = crate::ai_net_check::run().await;
            next.ai = Some(summarize_ai_report(&report));
            if next.cf_colo.is_none() {
                next.cf_colo = next.ai.as_ref().and_then(|a| a.cf_colo.clone());
            }
        } else {
            next.ai = prev.ai.clone();
        }

        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !*self.enabled.borrow() {
            return false;
        }
        if is_first {
            let level = next.status_level_at(now).to_string();
            let note = build_event_note(&next, false);
            push_history(
                &mut s.history,
                EgressHistoryItem {
                    t: now,
                    kind: "init".to_string(),
                    prev_ip: None,
                    prev_country: None,
                    ip: next.ip.clone(),
                    country_code: next.country_code.clone(),
                    city: next.city.clone(),
                    isp: next.isp.clone(),
                    level,
                    note,
                },
            );
        } else if ip_changed {
            let level = if next.ai_blocked() { "danger" } else { "warn" }.to_string();
            let note = build_event_note(&next, true);
            push_history(
                &mut s.history,
                EgressHistoryItem {
                    t: now,
                    kind: "drift".to_string(),
                    prev_ip: prev.ip.clone(),
                    prev_country: prev.country_code.clone(),
                    ip: next.ip.clone(),
                    country_code: next.country_code.clone(),
                    city: next.city.clone(),
                    isp: next.isp.clone(),
                    level,
                    note,
                },
            );
        } else if next.v6_leak && !prev.v6_leak {
            let same_country = match (&next.country_code, &next.ipv6_country_code) {
                (Some(c4), Some(c6)) => c4.eq_ignore_ascii_case(c6),
                _ => false,
            };
            let note = if same_country {
                format!(
                    "检测到双栈不一致：IPv4({}) 与 IPv6({}) 网络类型/ASN 不一致",
                    next.asn.as_deref().unwrap_or("?"),
                    next.ipv6_asn.as_deref().unwrap_or("?")
                )
            } else {
                format!(
                    "检测到双栈不一致：IPv4({}) 与 IPv6({}) 归属地区不同",
                    next.country_code.as_deref().unwrap_or("?"),
                    next.ipv6_country_code.as_deref().unwrap_or("?")
                )
            };
            push_history(
                &mut s.history,
                EgressHistoryItem {
                    t: now,
                    kind: "v6_leak".to_string(),
                    prev_ip: next.ip.clone(),
                    prev_country: next.country_code.clone(),
                    ip: next.ipv6.clone(),
                    country_code: next.ipv6_country_code.clone(),
                    city: None,
                    isp: None,
                    level: "warn".to_string(),
                    note,
                },
            );
        }
        s.current = next;
        true
    }
}

fn should_skip_refresh(checked_at: i64, has_error: bool, last_refresh_at: i64, now: i64) -> bool {
    checked_at > 0 && !has_error && now.saturating_sub(last_refresh_at) < REFRESH_COOLDOWN_MS
}

/// 构造新快照：IP 未变时保留上一份已富化元数据，富化失败不会抹空旧字段
fn build_next_snapshot(
    prev: &EgressSnapshot,
    ip: String,
    v6: Option<String>,
    trace: Option<&TraceInfo>,
    enrich: Option<EnrichInfo>,
    now: i64,
) -> EgressSnapshot {
    let ip_changed = prev.ip.as_deref() != Some(ip.as_str());
    let mut snap = if ip_changed {
        EgressSnapshot {
            checked_at: now,
            enriched_at: 0,
            ip: Some(ip),
            ipv6: v6,
            country_code: trace.and_then(|c| c.loc.clone()),
            cf_colo: trace.and_then(|c| c.colo.clone()),
            warp: trace.and_then(|c| c.warp.clone()),
            usage_type: "unknown".to_string(),
            ..Default::default()
        }
    } else {
        let mut s = prev.clone();
        s.checked_at = now;
        s.error = None;
        s.ipv6 = v6;
        if let Some(c) = trace {
            if c.colo.is_some() {
                s.cf_colo = c.colo.clone();
            }
            if c.warp.is_some() {
                s.warp = c.warp.clone();
            }
            if s.country_code.is_none() && c.loc.is_some() {
                s.country_code = c.loc.clone();
            }
        }
        s
    };

    if let Some(info) = enrich {
        snap.enriched_at = now;
        if info.country.is_some() {
            snap.country = info.country;
        }
        if info.country_code.is_some() {
            snap.country_code = info.country_code;
        }
        snap.region = info.region;
        snap.city = info.city;
        snap.timezone = info.timezone;
        snap.asn = info.asn;
        snap.isp = info.isp;
        snap.usage_type = info.usage_type;
        snap.is_datacenter = info.is_datacenter;
        snap.is_proxy = info.is_proxy;
        snap.is_vpn = info.is_vpn;
        snap.is_tor = info.is_tor;
        snap.is_abuser = info.is_abuser;
    }
    snap
}

fn detect_v6_leak(
    v4_cc: Option<&str>,
    v4_asn: Option<&str>,
    v4_dc: bool,
    v6_cc: Option<&str>,
    v6_asn: Option<&str>,
    v6_dc: bool,
) -> bool {
    if let (Some(c4), Some(c6)) = (v4_cc, v6_cc) {
        if !c4.eq_ignore_ascii_case(c6) {
            return true;
        }
    }
    if !v4_dc && v6_dc {
        if let (Some(a4), Some(a6)) = (v4_asn, v6_asn) {
            if !a4.eq_ignore_ascii_case(a6) {
                return true;
            }
        }
    }
    false
}

struct CheckingGuard<'a>(&'a AtomicBool);
impl Drop for CheckingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn push_history(list: &mut VecDeque<EgressHistoryItem>, item: EgressHistoryItem) {
    list.push_front(item);
    while list.len() > MAX_HISTORY {
        list.pop_back();
    }
}

fn build_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .user_agent("LooklookEgressProbe/1.0")
        .build()
        .unwrap_or_default()
}

fn build_event_note(snap: &EgressSnapshot, is_drift: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if is_drift {
        parts.push("出口 IP 发生变更".to_string());
    } else {
        parts.push("首次探测完成".to_string());
    }
    if snap.v6_leak {
        parts.push("存在 IPv6 双栈地区不一致".to_string());
    }
    if let Some(ai) = &snap.ai {
        let mut blocked = Vec::new();
        if ai.claude != "ok" && ai.claude != "unknown" {
            blocked.push(format!("Claude({})", ai_reason_zh(&ai.claude)));
        }
        if ai.openai != "ok" && ai.openai != "unknown" {
            blocked.push(format!("OpenAI({})", ai_reason_zh(&ai.openai)));
        }
        if ai.gemini != "ok" && ai.gemini != "unknown" {
            blocked.push(format!("Gemini({})", ai_reason_zh(&ai.gemini)));
        }
        if blocked.is_empty() && ai.endpoints.iter().any(|e| matches!(e.status, "challenge" | "unknown")) {
            parts.push("部分 AI 接口待确认".to_string());
        } else if blocked.is_empty() {
            parts.push("AI 连通性正常".to_string());
        } else {
            parts.push(format!("AI 异常：{}", blocked.join("、")));
        }
    }
    parts.join(" · ")
}

fn ai_reason_zh(s: &str) -> &'static str {
    match s {
        "blocked_cf" => "CF 拦截",
        "rate_limited" => "请求限流",
        "blocked_region" => "地区封锁",
        "blocked_risk" => "风控限流",
        "unreachable" => "不可达",
        _ => "异常",
    }
}

fn is_api_domain(domain: &str) -> bool {
    domain.starts_with("api.") || domain.starts_with("generativelanguage.")
}

fn summarize_ai_report(report: &crate::ai_net_check::CheckReport) -> AiSummary {
    // 保留旧客户端的汇总字段。明确异常优先，网页验证不覆盖正常的 API。
    let pick = |provider: &str| -> String {
        let mut items = report.items.iter().filter(|i| i.provider == provider);
        if let Some(failure) = items.clone().find(|i| i.status != "ok" && !i.is_inconclusive()) {
            return failure.status.to_string();
        }
        let api_ok = items.clone().any(|i| is_api_domain(i.domain) && i.status == "ok");
        if api_ok && !items.any(|i| i.status == "unknown") {
            "ok".into()
        } else {
            "unknown".into()
        }
    };
    let endpoints = report.items.iter().map(|item| AiEndpoint {
        provider: item.provider,
        kind: if is_api_domain(item.domain) { "api" } else { "web" },
        status: if item.reason.as_deref() == Some("cf_ip_ban") { "ip_ban" } else { item.status },
        http_status: item.http_status,
    }).collect();
    let cf_colo = report.items.iter().find_map(|i| i.cf_colo.clone());
    AiSummary {
        claude: pick("claude"),
        openai: pick("openai"),
        gemini: pick("gemini"),
        endpoints,
        cf_colo,
        checked_at: report.checked_at,
    }
}

#[derive(Debug, Clone)]
struct TraceInfo {
    ip: String,
    loc: Option<String>,
    colo: Option<String>,
    warp: Option<String>,
}

/// 纯 IPv4 域名源：走域名分流规则，且不返回 IPv6
async fn probe_v4(client: &reqwest::Client) -> Option<String> {
    for url in ["https://api4.ipify.org", "https://ipv4.icanhazip.com"] {
        if let Ok(resp) = client.get(url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let ip = text.trim();
                    if ip.parse::<Ipv4Addr>().is_ok() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    None
}

/// Cloudflare 域名 trace：补充 `colo` / `loc` / `warp`，同时作为 IPv4 兜底
async fn probe_cf_trace(client: &reqwest::Client) -> Option<TraceInfo> {
    let resp = client
        .get("https://www.cloudflare.com/cdn-cgi/trace")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let text = resp.text().await.ok()?;
    parse_cf_trace(&text)
}

async fn probe_v6(client: &reqwest::Client) -> Option<String> {
    for url in ["https://api6.ipify.org", "https://ipv6.icanhazip.com"] {
        if let Ok(resp) = client.get(url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let ip = text.trim();
                    if ip.parse::<Ipv6Addr>().is_ok() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    None
}

fn parse_cf_trace(body: &str) -> Option<TraceInfo> {
    let mut ip = None;
    let mut loc = None;
    let mut colo = None;
    let mut warp = None;
    for line in body.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim() {
                "ip" => {
                    if v.parse::<IpAddr>().is_ok() {
                        ip = Some(v.to_string());
                    }
                }
                "loc" => loc = Some(v.to_uppercase()),
                "colo" => colo = Some(v.to_uppercase()),
                "warp" => warp = Some(v.to_string()),
                _ => {}
            }
        }
    }
    ip.map(|ip| TraceInfo {
        ip,
        loc,
        colo,
        warp,
    })
}

#[derive(Debug, Clone, Default)]
struct EnrichInfo {
    country: Option<String>,
    country_code: Option<String>,
    region: Option<String>,
    city: Option<String>,
    timezone: Option<String>,
    asn: Option<String>,
    isp: Option<String>,
    usage_type: String,
    is_datacenter: bool,
    is_proxy: bool,
    is_vpn: bool,
    is_tor: bool,
    is_abuser: bool,
}

async fn enrich_ip(client: &reqwest::Client, ip: &str) -> Option<EnrichInfo> {
    // 主源：api.ipapi.is（免 Key HTTPS，一次拿到 GeoIP + ASN + 住宅/机房/代理/VPN/Tor 标记）
    if let Ok(resp) = client
        .get(format!("https://api.ipapi.is/?q={ip}"))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(v) = resp.json::<Value>().await {
                if v.get("error").is_none() {
                    if let Some(info) = parse_ipapi_is(&v) {
                        return Some(info);
                    }
                }
            }
        }
    }
    // 备源：ipwho.is（免 Key HTTPS）
    if let Ok(resp) = client.get(format!("https://ipwho.is/{ip}")).send().await {
        if resp.status().is_success() {
            if let Ok(v) = resp.json::<Value>().await {
                if v.get("success").and_then(|s| s.as_bool()) != Some(false) {
                    if let Some(info) = parse_ipwhois(&v) {
                        return Some(info);
                    }
                }
            }
        }
    }
    None
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_ipapi_is(v: &Value) -> Option<EnrichInfo> {
    let loc = v.get("location");
    let asn_obj = v.get("asn");
    let company = v.get("company");

    let country_code = non_empty_str(loc.and_then(|l| l.get("country_code"))).map(|s| s.to_uppercase());
    let country = non_empty_str(loc.and_then(|l| l.get("country")));
    let region = non_empty_str(loc.and_then(|l| l.get("state")));
    let city = non_empty_str(loc.and_then(|l| l.get("city")));
    let timezone = non_empty_str(loc.and_then(|l| l.get("timezone")));

    let asn = asn_obj
        .and_then(|a| a.get("asn"))
        .and_then(|n| n.as_u64().map(|x| format!("AS{x}")).or_else(|| n.as_str().map(str::to_string)));
    let isp = non_empty_str(asn_obj.and_then(|a| a.get("org")))
        .or_else(|| non_empty_str(company.and_then(|c| c.get("name"))));

    let is_datacenter = v.get("is_datacenter").and_then(|b| b.as_bool()).unwrap_or(false);
    let is_mobile = v.get("is_mobile").and_then(|b| b.as_bool()).unwrap_or(false);
    let is_proxy = v.get("is_proxy").and_then(|b| b.as_bool()).unwrap_or(false);
    let is_vpn = v.get("is_vpn").and_then(|b| b.as_bool()).unwrap_or(false);
    let is_tor = v.get("is_tor").and_then(|b| b.as_bool()).unwrap_or(false);
    let is_abuser = v.get("is_abuser").and_then(|b| b.as_bool()).unwrap_or(false);

    let asn_type = asn_obj
        .and_then(|a| a.get("type"))
        .and_then(|t| t.as_str())
        .or_else(|| company.and_then(|c| c.get("type")).and_then(|t| t.as_str()))
        .unwrap_or("");

    let usage_type = classify_usage_type(is_datacenter, is_mobile, asn_type).to_string();

    if country_code.is_none() && asn.is_none() && isp.is_none() {
        return None;
    }

    Some(EnrichInfo {
        country,
        country_code,
        region,
        city,
        timezone,
        asn,
        isp,
        usage_type,
        is_datacenter,
        is_proxy,
        is_vpn,
        is_tor,
        is_abuser,
    })
}

fn parse_ipwhois(v: &Value) -> Option<EnrichInfo> {
    let country_code = non_empty_str(v.get("country_code")).map(|s| s.to_uppercase());
    let country = non_empty_str(v.get("country"));
    let region = non_empty_str(v.get("region"));
    let city = non_empty_str(v.get("city"));
    let timezone = non_empty_str(v.get("timezone").and_then(|t| t.get("id")));
    let conn = v.get("connection");
    let asn = conn
        .and_then(|c| c.get("asn"))
        .and_then(|n| n.as_u64().filter(|&x| x > 0).map(|x| format!("AS{x}")));
    let isp = non_empty_str(conn.and_then(|c| c.get("isp")))
        .or_else(|| non_empty_str(conn.and_then(|c| c.get("org"))));

    if country_code.is_none() && asn.is_none() && isp.is_none() {
        return None;
    }

    Some(EnrichInfo {
        country,
        country_code,
        region,
        city,
        timezone,
        asn,
        isp,
        usage_type: "unknown".to_string(),
        ..Default::default()
    })
}

fn classify_usage_type(is_datacenter: bool, is_mobile: bool, asn_type: &str) -> &'static str {
    if is_mobile {
        return "mobile";
    }
    if is_datacenter || asn_type.eq_ignore_ascii_case("hosting") {
        return "datacenter";
    }
    match asn_type.to_ascii_lowercase().as_str() {
        "isp" => "residential",
        "business" | "education" | "government" => "business",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_skips_all_probes_and_clears_live_country() {
        let monitor = EgressMonitor::new();
        assert!(!monitor.probe(false).await);
        assert_eq!(monitor.refresh(true).await["status"], "disabled");
        assert_eq!(monitor.state.lock().unwrap().current.checked_at, 0);
        monitor.set_enabled(true);
        monitor.state.lock().unwrap().current.country_code = Some("US".into());
        monitor.set_enabled(true);
        assert_eq!(monitor.snapshot_country().0.as_deref(), Some("US"));
        monitor.set_enabled(false);
        assert_eq!(monitor.snapshot_country(), (None, false, false));
        assert!(monitor.brief_for(true).is_null());
        assert_eq!(monitor.refresh(true).await["status"], "disabled");
    }

    #[test]
    fn parses_cf_trace() {
        let raw = "fl=21f123\nh=www.cloudflare.com\nip=47.152.88.14\nts=1734840000.123\nvisit_scheme=https\ncolo=LAX\nloc=US\nwarp=off\n";
        let t = parse_cf_trace(raw).expect("should parse");
        assert_eq!(t.ip, "47.152.88.14");
        assert_eq!(t.loc.as_deref(), Some("US"));
        assert_eq!(t.colo.as_deref(), Some("LAX"));
        assert_eq!(t.warp.as_deref(), Some("off"));
    }

    #[test]
    fn classifies_usage_type() {
        assert_eq!(classify_usage_type(false, false, "isp"), "residential");
        assert_eq!(classify_usage_type(true, false, "isp"), "datacenter");
        assert_eq!(classify_usage_type(false, true, "isp"), "mobile");
        assert_eq!(classify_usage_type(false, false, "hosting"), "datacenter");
        assert_eq!(classify_usage_type(false, false, "business"), "business");
        assert_eq!(classify_usage_type(false, false, ""), "unknown");
    }

    #[test]
    fn computes_status_level_and_drift_ttl() {
        let mut s = EgressSnapshot::default();
        assert_eq!(s.status_level_at(10_000), "pending");

        s.checked_at = 10_000;
        s.ip = Some("1.2.3.4".into());
        assert_eq!(s.status_level_at(10_000), "ok");

        // 漂移在 30 分钟窗口内为 warn，过期自动回落 ok
        s.drifted = true;
        s.drifted_at = Some(10_000);
        assert_eq!(s.status_level_at(10_000 + 60_000), "warn");
        assert_eq!(s.status_level_at(10_000 + DRIFT_WARN_TTL_MS + 1), "ok");

        s.v6_leak = true;
        assert_eq!(s.status_level_at(10_000 + DRIFT_WARN_TTL_MS + 1), "warn");

        s.ai = Some(AiSummary {
            claude: "blocked_region".into(),
            openai: "ok".into(),
            gemini: "ok".into(),
            endpoints: vec![],
            cf_colo: Some("HKG".into()),
            checked_at: 10_000,
        });
        assert_eq!(s.status_level_at(10_000), "danger");
    }

    #[test]
    fn preserves_metadata_when_enrich_fails_on_same_ip() {
        let prev = EgressSnapshot {
            checked_at: 1_000,
            enriched_at: 1_000,
            ip: Some("47.152.88.14".into()),
            country: Some("United States".into()),
            country_code: Some("US".into()),
            city: Some("Los Angeles".into()),
            asn: Some("AS5650".into()),
            isp: Some("Frontier".into()),
            usage_type: "residential".into(),
            ..Default::default()
        };

        // 同 IP 富化失败：保留旧元数据且不推进 enriched_at
        let kept = build_next_snapshot(&prev, "47.152.88.14".into(), None, None, None, 2_000);
        assert_eq!(kept.country_code.as_deref(), Some("US"));
        assert_eq!(kept.city.as_deref(), Some("Los Angeles"));
        assert_eq!(kept.asn.as_deref(), Some("AS5650"));
        assert_eq!(kept.usage_type, "residential");
        assert_eq!(kept.enriched_at, 1_000);
        assert_eq!(kept.checked_at, 2_000);

        // IP 变更但富化失败：重置旧元数据，仅使用新 trace 兜底
        let trace = TraceInfo {
            ip: "1.1.1.2".into(),
            loc: Some("JP".into()),
            colo: Some("NRT".into()),
            warp: Some("off".into()),
        };
        let reset = build_next_snapshot(&prev, "1.1.1.2".into(), None, Some(&trace), None, 3_000);
        assert_eq!(reset.country_code.as_deref(), Some("JP"));
        assert_eq!(reset.city, None);
        assert_eq!(reset.asn, None);
        assert_eq!(reset.usage_type, "unknown");
        assert_eq!(reset.enriched_at, 0);
    }

    #[test]
    fn refresh_cooldown_never_locks_out_errors() {
        let now = 50_000;
        // 正常状态冷却期内跳过
        assert!(should_skip_refresh(45_000, false, 45_000, now));
        // 超过 15s 冷却期放行
        assert!(!should_skip_refresh(30_000, false, 30_000, now));
        // 探测失败态不锁死，允许立即重试
        assert!(!should_skip_refresh(45_000, true, 45_000, now));
        // 尚无数据时放行
        assert!(!should_skip_refresh(0, false, 45_000, now));
    }

    #[test]
    fn detects_cross_country_and_same_country_dc_v6_leak() {
        // 跨国泄露
        assert!(detect_v6_leak(Some("US"), Some("AS5650"), false, Some("CN"), Some("AS4134"), false));
        // 同国家：v4 住宅 + v6 不同 ASN 机房 -> 判定泄露
        assert!(detect_v6_leak(Some("US"), Some("AS5650"), false, Some("US"), Some("AS14061"), true));
        // 同国家同 ASN 住宅 -> 正常
        assert!(!detect_v6_leak(Some("US"), Some("AS5650"), false, Some("US"), Some("AS5650"), false));
        // 同国家双栈都是机房 -> 不误报
        assert!(!detect_v6_leak(Some("US"), Some("AS14061"), true, Some("US"), Some("AS16509"), true));
    }

    #[test]
    fn claude_web_cf_challenge_does_not_false_alarm_when_api_ok() {
        use crate::ai_net_check::{CheckReport, ProbeResult};

        let mk = |provider, domain, status, reason: Option<&str>| ProbeResult {
            provider,
            domain,
            url: "",
            status,
            http_status: Some(if status == "ok" { 401 } else { 403 }),
            latency_ms: 120,
            cf_ray: Some("abc-LAX".into()),
            cf_colo: Some("LAX".into()),
            reason: reason.map(str::to_string),
        };

        // 场景 1：api.anthropic.com 正常，仅 claude.ai 触发非浏览器 cf-mitigated: challenge -> 不误报红灯
        let report_soft = CheckReport {
            checked_at: 1000,
            items: vec![
                mk("claude", "api.anthropic.com", "ok", None),
                mk("claude", "claude.ai", "challenge", Some("cf_challenge")),
            ],
        };
        assert_eq!(summarize_ai_report(&report_soft).claude, "ok");

        assert_eq!(summarize_ai_report(&report_soft).endpoints[1].status, "challenge");

        let mut gemini = CheckReport {
            checked_at: 1000,
            items: vec![
                mk("gemini", "generativelanguage.googleapis.com", "unknown", Some("http_403")),
                mk("gemini", "gemini.google.com", "ok", None),
            ],
        };
        let summary = summarize_ai_report(&gemini);
        assert_eq!(summary.gemini, "unknown");
        assert_eq!(summary.endpoints[0].kind, "api");
        assert_eq!(summary.endpoints[1].kind, "web");
        gemini.items[1].status = "blocked_region";
        assert_eq!(summarize_ai_report(&gemini).gemini, "blocked_region");

        // 场景 2：claude.ai 明确返回 Cloudflare IP 封禁（1006/1007/1008/1106）-> 必须告警
        let report_ban = CheckReport {
            checked_at: 2000,
            items: vec![
                mk("claude", "api.anthropic.com", "ok", None),
                mk("claude", "claude.ai", "blocked_cf", Some("cf_ip_ban")),
            ],
        };
        assert_eq!(summarize_ai_report(&report_ban).claude, "blocked_cf");

        // 场景 3：api.anthropic.com 命中地区封锁 -> 必须告警
        let report_api_block = CheckReport {
            checked_at: 3000,
            items: vec![
                mk("claude", "api.anthropic.com", "blocked_region", Some("unsupported_region")),
                mk("claude", "claude.ai", "ok", None),
            ],
        };
        assert_eq!(summarize_ai_report(&report_api_block).claude, "blocked_region");
    }
}

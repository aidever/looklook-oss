//! 管理台的直接访问控制（不经过看看服务器、直接连到这台机器端口的访问）。
//!
//! 管理台默认监听 `0.0.0.0:1234`，但按来源 IP 放行：
//! - **这台机器自己**（127.0.0.1 / ::1，或连接两端是同一个 IP）：总是放行，不需要访问码；
//!   在 Docker 等环境里运行时，宿主机的浏览器是经网关（如 172.17.0.1）连进来的，可以在启动时用
//!   `--local-from` / `LOOKLOOK_LOCAL_FROM` 指定也当作这台机器的 IP 或网段（见 [`set_local_from`]），默认没有；
//! - **局域网**（192.168.x.x、10.x.x.x、172.16–31.x.x、100.64/10、169.254/16、fc00::/7、fe80::/10）：
//!   打开“允许局域网访问”后放行；
//! - **白名单**：用户自己添加的 IP、网段或域名（例如公司固定公网 IP；动态 IP 用 DDNS 域名，按解析结果放行，见 [`Resolved`]）；
//! - 其他一律拒绝。
//!
//! 局域网和白名单访问在启用访问码后还要输入访问码。访问码只保存在本机数据库（`access` 键），
//! 不上传；浏览器里保存的是由它派生的 Cookie，换访问码后旧 Cookie 全部失效。输错次数按 IP 限制。
//!
//! 所有来源都检查 Host：只接受 localhost、IP 地址、局域网名字（单段名、`.local`、`.lan`、`.home.arpa`、
//! `.internal`）和用户设置的打开地址，挡住 DNS 重绑定（恶意网站把自己的域名解析到本机来读取终端）。

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::settings::{parse_open_host, OpenHost};
use crate::store::Store;

const KEY: &str = "access";
pub const COOKIE: &str = "ll_access";
/// 访问码表单提交地址（不和管理台、终端路由冲突）
pub const FORM_PATH: &str = "/__looklook/access";
pub const MAX_ALLOWED: usize = 32;
/// 本机来源的访问者键（永不限流、永不降速）
pub const VISITOR_LOCAL: &str = "local";
/// 全局访问码失败降速阈值：一小时内超过此次数后，每次提交先延迟再判（永不全局锁死）
pub const GLOBAL_MAX_FAILS: u32 = 100;
/// 全局失败计数与通知去重窗口（1 小时）
pub const GLOBAL_WINDOW: Duration = Duration::from_secs(3600);
/// 全局超阈值后的服务端固定延迟（2 秒）
pub const GLOBAL_SLOW_DELAY: Duration = Duration::from_secs(2);
/// 单个访问者前 3 次输错不等，之后按 `min(2^(n-3), 900)` 秒指数退避
const FREE_FAILS: u32 = 3;
const MAX_BACKOFF_SECS: u64 = 900;
/// 单条访问者失败记录的过期时间（1 小时无新失败自动清掉）
const ENTRY_TTL: Duration = Duration::from_secs(3600);
/// 内存保护上限，避免被伪造大量键耗尽内存
const MAX_TRACKED_KEYS: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AccessConfig {
    /// 允许局域网里的其他设备打开管理台
    pub allow_lan: bool,
    /// 额外允许的 IP、网段或域名（白名单），如 `203.0.113.7`、`203.0.113.0/24`、`home.example.com`
    pub allowed_ips: Vec<String>,
    /// 局域网 / 白名单访问是否需要访问码
    pub code_enabled: bool,
    /// 访问码（只存在本机数据库）
    pub code: String,
    /// 启动时打开的地址（主机部分）；为空表示 127.0.0.1。看看装在 NAS 等别的机器上时使用。
    pub open_host: String,
}

impl Default for AccessConfig {
    fn default() -> Self {
        Self { allow_lan: false, allowed_ips: Vec::new(), code_enabled: false, code: generate_code(), open_host: String::new() }
    }
}

impl AccessConfig {
    pub fn load(store: &Store) -> Self {
        let mut c: Self = store.get(KEY).ok().flatten().unwrap_or_default();
        if c.code.trim().is_empty() {
            c.code = generate_code();
        }
        // 存进去之前都校验过；万一不合法（手改数据库等）就丢掉那一项。
        c.allowed_ips.retain(|s| parse_entry(s).is_ok());
        if parse_open_host(&c.open_host).is_err() {
            c.open_host.clear();
        }
        c
    }

    /// 白名单里的域名。
    pub fn domains(&self) -> impl Iterator<Item = &str> {
        self.allowed_ips.iter().map(String::as_str).filter(|s| matches!(parse_entry(s), Ok(Entry::Domain(_))))
    }

    pub fn save(&self, store: &Store) -> anyhow::Result<()> {
        store.set(KEY, self)
    }

    /// 打开地址；`None` 表示用 127.0.0.1。
    pub fn open_host(&self) -> Option<OpenHost> {
        if self.open_host.trim().is_empty() {
            return None;
        }
        parse_open_host(&self.open_host).ok()
    }

    /// 浏览器 Cookie 里保存的值：由访问码派生，不直接保存访问码。
    pub fn cookie_value(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"looklook-access\0");
        h.update(normalize_code(&self.code).as_bytes());
        data_encoding::HEXLOWER.encode(&h.finalize())
    }

    pub fn code_matches(&self, input: &str) -> bool {
        let (a, b) = (normalize_code(input), normalize_code(&self.code));
        !a.is_empty() && ct_eq(&a, &b)
    }
}

/// 访问来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Peer {
    /// 这台机器自己
    Local,
    /// 局域网（已允许）
    Lan,
    /// 白名单（已允许）
    Listed,
    /// 公网来源经 HTTPS 直连（docs/09 §4.3）：必须有直连 Cookie（平台票据或至少 12 位的访问码换来的）
    Public,
    /// 不允许
    Denied,
}

impl Peer {
    pub fn needs_code(self, cfg: &AccessConfig) -> bool {
        matches!(self, Peer::Lan | Peer::Listed) && cfg.code_enabled
    }
}

/// 启动时指定、也当作这台机器的来源（`--local-from`），只设置一次。
static LOCAL_FROM: OnceLock<Vec<(IpAddr, u8)>> = OnceLock::new();

pub fn set_local_from(nets: Vec<(IpAddr, u8)>) {
    let _ = LOCAL_FROM.set(nets);
}

/// 来源是不是启动时指定也当作这台机器的 IP 或网段。
pub fn local_from(ip: IpAddr) -> bool {
    LOCAL_FROM.get().is_some_and(|nets| nets.iter().any(|(net, len)| in_net(ip, *net, *len)))
}

/// 判断来源。`same_host`：连接两端是同一个 IP（从这台机器用自己的局域网地址打开），也算本机。
/// `resolved`：白名单里的域名当前解析出来的 IP（[`Resolved::ips`]）。
pub fn classify(ip: IpAddr, cfg: &AccessConfig, same_host: bool, resolved: &[IpAddr]) -> Peer {
    let ip = ip.to_canonical();
    if ip.is_loopback() || same_host {
        return Peer::Local;
    }
    if cfg.allowed_ips.iter().filter_map(|s| parse_net(s).ok()).any(|(net, len)| in_net(ip, net, len)) || resolved.iter().any(|r| r.to_canonical() == ip) {
        return Peer::Listed;
    }
    if cfg.allow_lan && is_lan(ip) {
        return Peer::Lan;
    }
    Peer::Denied
}

pub fn is_lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private() || v.is_link_local() || (o[0] == 100 && (64..128).contains(&o[1]))
        }
        IpAddr::V6(v) => {
            let s = v.segments()[0];
            (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

/// 解析白名单的一项：单个 IP 或 `IP/前缀长度`。错误是界面 `error:rule.*` 的规则名。
pub fn parse_net(input: &str) -> Result<(IpAddr, u8), &'static str> {
    let s = input.trim();
    if s.is_empty() {
        return Err("ip_format");
    }
    let (addr, len) = match s.split_once('/') {
        Some((a, l)) => (a, Some(l)),
        None => (s, None),
    };
    let addr = addr.trim_start_matches('[').trim_end_matches(']');
    let ip: IpAddr = addr.parse().map_err(|_| "ip_format")?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let len = match len {
        None => max,
        Some(l) => l.parse::<u8>().ok().filter(|n| *n <= max).ok_or("ip_prefix")?,
    };
    // 0.0.0.0/0 之类等于对全网开放，不允许；太宽的网段也不允许。
    if len < if ip.is_ipv4() { 8 } else { 32 } || ip.is_unspecified() {
        return Err("ip_too_wide");
    }
    if ip.is_loopback() {
        return Err("ip_loopback");
    }
    Ok((ip, len))
}

/// 白名单的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Net(IpAddr, u8),
    /// 域名（小写、不带结尾的点），按解析出来的 IP 放行
    Domain(String),
}

/// 解析白名单的一项：IP、网段或域名。
pub fn parse_entry(input: &str) -> Result<Entry, &'static str> {
    match parse_net(input) {
        Ok((ip, len)) => Ok(Entry::Net(ip, len)),
        // 有字母、不是 IPv6 的才当域名，`203.0.113` 之类的笔误仍然报 IP 格式不对。
        Err("ip_format") if input.chars().any(|c| c.is_ascii_alphabetic()) && !input.contains(':') => match parse_open_host(input) {
            Ok(OpenHost::Name(n)) if n == "localhost" || n.ends_with(".localhost") => Err("ip_loopback"),
            Ok(OpenHost::Name(n)) => Ok(Entry::Domain(n)),
            _ => Err("ip_format"),
        },
        Err(e) => Err(e),
    }
}

/// 规范写法。
pub fn format_entry(e: &Entry) -> String {
    match e {
        Entry::Net(ip, len) => format_net((*ip, *len)),
        Entry::Domain(n) => n.clone(),
    }
}

/// 规范写法（去掉多余空格，单个 IP 不带 /32）。
pub fn format_net(net: (IpAddr, u8)) -> String {
    let max = if net.0.is_ipv4() { 32 } else { 128 };
    if net.1 == max {
        net.0.to_string()
    } else {
        format!("{}/{}", net.0, net.1)
    }
}

fn in_net(ip: IpAddr, net: IpAddr, len: u8) -> bool {
    match (ip.to_canonical(), net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let mask = if len == 0 { 0 } else { u32::MAX << (32 - len as u32) };
            u32::from(a) & mask == u32::from(b) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let mask = if len == 0 { 0 } else { u128::MAX << (128 - len as u32) };
            u128::from(a) & mask == u128::from(b) & mask
        }
        _ => false,
    }
}

/// 请求头 Host 是否可以接受（见模块说明）。`name` 已去掉端口和方括号。
#[cfg(test)]
pub fn host_allowed(name: &str, open_host: Option<&OpenHost>) -> bool {
    host_allowed_with_custom(name, open_host, &[])
}

/// 请求头 Host 校验（额外允许用户在“穿透与加速地址”里配置的域名）。
pub fn host_allowed_with_custom(name: &str, open_host: Option<&OpenHost>, custom_hosts: &[String]) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    if n == "localhost" || n.ends_with(".localhost") || n.parse::<IpAddr>().is_ok() {
        return true;
    }
    if open_host.is_some_and(|h| h.matches(&n)) {
        return true;
    }
    if custom_hosts.iter().any(|h| h.eq_ignore_ascii_case(&n)) {
        return true;
    }
    // 局域网名字：这些不能在公网注册，攻击者没法把它们解析到你的机器上。
    let lan_name = !n.contains('.') || [".local", ".lan", ".home.arpa", ".internal"].iter().any(|s| n.ends_with(s));
    lan_name && parse_open_host(&n).is_ok()
}

/// 访问码：12 位，去掉容易看错的字符，分成三组，例如 `K7MQ-2XRA-9WTD`（拒绝采样消除模偏差）。
pub fn generate_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    const LIMIT: u8 = (256 / ALPHABET.len() * ALPHABET.len()) as u8; // 248
    let mut chars = Vec::with_capacity(12);
    while chars.len() < 12 {
        for b in crate::util::random_bytes::<16>() {
            if b < LIMIT {
                chars.push(ALPHABET[b as usize % ALPHABET.len()] as char);
                if chars.len() == 12 {
                    break;
                }
            }
        }
    }
    chars.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

/// 访问码至少这么多个字符（不算空格和短横线）。和公网打开的要求一样，自己设的码在局域网和公网都能用。
pub const MIN_CODE: usize = 12;

/// 自己设置的访问码：12–64 个字符，不能有空格等控制字符。
pub fn check_custom_code(code: &str) -> Result<(), &'static str> {
    let n = normalize_code(code).chars().count();
    if !(MIN_CODE..=64).contains(&n) || code.chars().any(|c| c.is_control()) {
        return Err("code_length");
    }
    Ok(())
}

/// 比较时不区分大小写，忽略空格和短横线（手机上输入更方便）。
fn normalize_code(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_uppercase).collect()
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 当前进程是否运行在 Docker / Podman / Kubernetes 容器内。
pub fn in_container() -> bool {
    if std::path::Path::new("/.dockerenv").exists()
        || std::path::Path::new("/run/.containerenv").exists()
        || std::env::var_os("KUBERNETES_SERVICE_HOST").is_some()
    {
        return true;
    }
    #[cfg(target_os = "linux")]
    if let Ok(s) = std::fs::read_to_string("/proc/1/cgroup") {
        if ["docker", "containerd", "kubepods", "libpod"].iter().any(|k| s.contains(k)) {
            return true;
        }
    }
    false
}

fn is_cgnat_v4(ip: IpAddr) -> bool {
    matches!(ip.to_canonical(), IpAddr::V4(v) if v.octets()[0] == 100 && (64..128).contains(&v.octets()[1]))
}

/// 跳过 Docker / 容器 / 虚拟机网桥、回环与代理虚拟网卡（保留 Tailscale / ZeroTier / WireGuard 等组网网卡）。
fn is_virtual_bridge_iface(name: &str, ip: IpAddr) -> bool {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() || n == "lo" || n == "lo0" {
        return true;
    }
    const SKIP_PREFIXES: &[&str] = &[
        "docker",
        "br-",
        "veth",
        "virbr",
        "cni",
        "flannel",
        "kube",
        "podman",
        "lxc",
        "lxd",
        "vmnet",
        "vboxnet",
        "cali",
        "weave",
        "cilium",
        "nerdctl",
    ];
    if SKIP_PREFIXES.iter().any(|p| n.starts_with(p)) {
        return true;
    }
    // Windows WSL / Docker Desktop / Hyper-V 虚拟交换机
    if n.starts_with("vethernet (wsl") || n.starts_with("vethernet (default switch") || n.starts_with("vethernet (docker") {
        return true;
    }
    // 代理软件常用的 tun/utun 网卡：只有 Tailscale/CGNAT 网段才算组网地址
    if (n.starts_with("tun") || n.starts_with("utun") || n.starts_with("tap")) && !is_cgnat_v4(ip) {
        return true;
    }
    false
}

/// Docker / Podman / Kubernetes 常见容器内部桥接私网网段（外部局域网设备无法直连）。
fn is_container_internal_v4(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            let o = v.octets();
            (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 10 && matches!(o[1], 88 | 89 | 244))
        }
        IpAddr::V6(_) => false,
    }
}

fn filter_lan_ifaces(ifaces: Vec<(String, IpAddr)>, in_ctr: bool) -> Vec<IpAddr> {
    if in_ctr {
        // 如果容器里能看到 docker0 / br-，说明处于 --network host 模式，可按宿主机处理；
        // 否则如果只有单个 eth0 容器桥接私网（如 172.17.0.2），说明处于 bridge 模式，容器内 IP 无法给外部局域网使用。
        let has_host_bridge = ifaces.iter().any(|(name, _)| {
            let n = name.to_ascii_lowercase();
            n.starts_with("docker") || n.starts_with("br-")
        });
        let mut non_lo_names: Vec<String> = ifaces
            .iter()
            .filter(|(name, ip)| !ip.is_loopback() && !matches!(name.to_ascii_lowercase().as_str(), "lo" | "lo0"))
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect();
        non_lo_names.sort();
        non_lo_names.dedup();
        if !has_host_bridge && non_lo_names.len() == 1 {
            let cand: Vec<IpAddr> = ifaces
                .iter()
                .filter(|(_, ip)| is_lan(*ip) && !ip.is_loopback())
                .map(|(_, ip)| ip.to_canonical())
                .collect();
            if !cand.is_empty() && cand.iter().all(|ip| is_container_internal_v4(*ip)) {
                return Vec::new();
            }
        }
    }

    let mut ips: Vec<IpAddr> = ifaces
        .into_iter()
        .filter(|(name, ip)| !is_virtual_bridge_iface(name, *ip))
        .map(|(_, ip)| ip.to_canonical())
        .filter(|ip| {
            is_lan(*ip)
                && !matches!(ip, IpAddr::V4(v) if v.is_link_local())
                && !matches!(ip, IpAddr::V6(v) if (v.segments()[0] & 0xffc0) == 0xfe80)
        })
        .collect();
    // 排序优先级：192.168 > 10.x > 100.64/10 (Tailscale) > 172.16-31 > IPv6 ULA
    let rank = |ip: &IpAddr| match ip {
        IpAddr::V4(v) if v.octets()[0] == 192 => 0u8,
        IpAddr::V4(v) if v.octets()[0] == 10 => 1,
        IpAddr::V4(_) if is_cgnat_v4(*ip) => 2,
        IpAddr::V4(_) => 3,
        IpAddr::V6(_) => 4,
    };
    ips.sort_by_key(|ip| (rank(ip), *ip));
    ips.dedup();
    ips
}

/// 这台机器的局域网 IP（自动过滤 Docker / 虚拟机网桥、代理虚拟网卡与容器内部 bridge 地址）。
pub fn own_lan_ips() -> Vec<IpAddr> {
    let ifaces = local_ip_address::list_afinet_netifas().unwrap_or_default();
    filter_lan_ifaces(ifaces, in_container())
}

/// 白名单里域名的解析结果。后台每分钟解析一次（[`Resolved::run`]）；
/// 有不在名单里的来源时最多每 15 秒再补解析一次，DDNS 的 IP 刚变时不用等太久。
#[derive(Default)]
pub struct Resolved {
    ips: RwLock<HashMap<String, Vec<IpAddr>>>,
    last: Mutex<Option<Instant>>,
}

const RESOLVE_EVERY: Duration = Duration::from_secs(60);
const RESOLVE_RETRY: Duration = Duration::from_secs(15);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);

impl Resolved {
    /// 这些域名当前解析出来的所有 IP。
    pub fn ips(&self, cfg: &AccessConfig) -> Vec<IpAddr> {
        let m = self.ips.read().unwrap_or_else(|e| e.into_inner());
        cfg.domains().filter_map(|d| m.get(d)).flatten().copied().collect()
    }

    /// 每个域名解析出来的 IP（界面显示用）。
    pub fn view(&self, cfg: &AccessConfig) -> HashMap<String, Vec<String>> {
        let m = self.ips.read().unwrap_or_else(|e| e.into_inner());
        cfg.domains().map(|d| (d.to_string(), m.get(d).map(|v| v.iter().map(IpAddr::to_string).collect()).unwrap_or_default())).collect()
    }

    /// 重新解析所有域名。解析失败时保留上次的结果（DNS 偶尔出错不至于把自己挡在外面）。
    pub async fn refresh(&self, cfg: &AccessConfig) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        let domains: Vec<String> = cfg.domains().map(str::to_string).collect();
        let lookups = domains.iter().map(|d| async move {
            let r = tokio::time::timeout(RESOLVE_TIMEOUT, tokio::net::lookup_host((d.as_str(), 0))).await;
            let ips: Option<Vec<IpAddr>> = match r {
                Ok(Ok(addrs)) => Some(addrs.map(|a| a.ip().to_canonical()).collect()),
                _ => None,
            };
            if ips.is_none() {
                tracing::debug!(domain = %d, "白名单域名解析失败");
            }
            (d.clone(), ips)
        });
        let results = futures_util::future::join_all(lookups).await;
        let mut m = self.ips.write().unwrap_or_else(|e| e.into_inner());
        m.retain(|k, _| domains.contains(k));
        for (d, ips) in results {
            if let Some(mut ips) = ips {
                ips.sort();
                ips.dedup();
                m.insert(d, ips);
            }
        }
    }

    /// 来源不在名单里时调用：距上次解析超过 15 秒就再解析一次，返回是否解析了。
    pub async fn refresh_if_stale(&self, cfg: &AccessConfig) -> bool {
        if cfg.domains().next().is_none() {
            return false;
        }
        {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| t.elapsed() < RESOLVE_RETRY) {
                return false;
            }
            *last = Some(Instant::now());
        }
        self.refresh(cfg).await;
        true
    }

    /// 后台定时解析；`cfg` 每次取当前的访问设置。
    pub async fn run(self: std::sync::Arc<Self>, cfg: impl Fn() -> AccessConfig) {
        loop {
            let c = cfg();
            if c.domains().next().is_some() {
                self.refresh(&c).await;
            }
            tokio::time::sleep(RESOLVE_EVERY).await;
        }
    }
}

/// 命中的用户自定义穿透 / 反代地址信息（用于计算 [`visitor_key`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TunnelHost<'a> {
    pub host: &'a str,
    pub trust_forwarded: bool,
}

/// 挂在请求扩展里的访问者键（由 `local_guard` 算出，供 `to_shared` 等后续中间件复用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisitorKey(pub String);

/// 访问码表单页的错误原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeError {
    /// 访问码不对（未触发退避，可立即重试）
    Wrong,
    /// 访问码不对，并进入退避冷却（需等 `secs` 秒后再试）
    WrongWait(u64),
    /// 仍在退避冷却中（需等 `secs` 秒后再试）
    Wait(u64),
    /// 访问码不足 12 位，不能用于公网打开
    Short,
}

/// 从转发头提取客户端 IP：优先 `CF-Connecting-IP`，否则取 `X-Forwarded-For` 最后一个有效项。
pub fn forwarded_ip(headers: &HeaderMap) -> Option<IpAddr> {
    if let Some(ip) = headers.get("cf-connecting-ip").and_then(|v| v.to_str().ok()).and_then(parse_forwarded_addr) {
        return Some(ip);
    }
    // 多个 X-Forwarded-For 头按顺序展开，只取最末尾那一项（最靠近本机的反代追加，客户端无法伪造前置项）
    let last = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .rfind(|s| !s.is_empty())?;
    parse_forwarded_addr(last)
}

fn parse_forwarded_addr(s: &str) -> Option<IpAddr> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ip) = s.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return Some(ip.to_canonical());
    }
    s.parse::<SocketAddr>().ok().map(|a| a.ip().to_canonical())
}

fn format_ip_bucket(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{}/64", Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
    }
}

fn cookie_digest_16(cookie: &str) -> String {
    let digest = Sha256::digest(cookie.as_bytes());
    data_encoding::HEXLOWER.encode(&digest[..8])
}

/// 访问者键（`docs/TRANSPORT_DESIGN_2026-12-09.md` §8），同时用于访问码退避与共享电脑路由记忆：
/// - `Peer::Local` → `"local"`（不限流）；
/// - 带有效会话 Cookie（访问码 / 直连 / 成员）→ `"session:<cookie 摘要前 16 位>"`；
/// - 匹配用户配置的穿透域名且对端是回环：若该地址开了 `trust_forwarded`，取 `CF-Connecting-IP`，
///   否则取 `X-Forwarded-For` 最后一个；没开或没有有效转发头 → `"tunnel:<host>"`；
/// - 其他 → `"ip:<IPv4 或 IPv6 /64>"`。
pub fn visitor_key(peer: Peer, peer_ip: IpAddr, headers: &HeaderMap, valid_cookie: Option<&str>, tunnel: Option<TunnelHost<'_>>) -> String {
    if peer == Peer::Local {
        return VISITOR_LOCAL.to_string();
    }
    if let Some(c) = valid_cookie.filter(|s| !s.is_empty()) {
        return format!("session:{}", cookie_digest_16(c));
    }
    let canon = peer_ip.to_canonical();
    if let Some(t) = tunnel.filter(|_| canon.is_loopback()) {
        if t.trust_forwarded {
            if let Some(fwd) = forwarded_ip(headers) {
                return format!("ip:{}", format_ip_bucket(fwd));
            }
        }
        return format!("tunnel:{}", t.host.trim_end_matches('.').to_ascii_lowercase());
    }
    format!("ip:{}", format_ip_bucket(canon))
}

/// 第 `fails` 次访问码失败后需要等待的秒数：前 3 次不等，之后 `min(2^(n-3), 900)` 秒。
pub fn backoff_secs(fails: u32) -> u64 {
    if fails <= FREE_FAILS {
        0
    } else {
        (1u64 << (fails - FREE_FAILS).min(10)).min(MAX_BACKOFF_SECS)
    }
}

#[derive(Debug, Clone, Copy)]
struct EntryState {
    fails: u32,
    last_fail: Instant,
    retry_until: Option<Instant>,
}

/// 一次访问码失败后的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailOutcome {
    /// 需要等待的秒数（前 3 次为 `None`，本机始终为 `None`）
    pub wait_secs: Option<u64>,
    /// 本次失败是否触发“一小时内全局失败超过 100 次”的提醒（一小时最多一次）
    pub global_alert: bool,
    /// 当前一小时窗口内的全局失败数（至少计到 `GLOBAL_MAX_FAILS + 1`）
    pub global_fails: u32,
}

struct LimiterState {
    entries: HashMap<String, EntryState>,
    /// 最近一小时内的全局失败时间点（最多保留 `GLOBAL_MAX_FAILS + 1` 条，足以精确判定是否超过阈值且内存有界）
    global_fails: VecDeque<Instant>,
    last_global_alert: Option<Instant>,
    slow_delay: Duration,
}

impl Default for LimiterState {
    fn default() -> Self {
        Self { entries: HashMap::new(), global_fails: VecDeque::new(), last_global_alert: None, slow_delay: GLOBAL_SLOW_DELAY }
    }
}

/// 访问码限流器（按 `visitor_key` 指数退避 + 全局超阈值只降速不锁死；本机 `local` 永不受影响）。
#[derive(Default)]
pub struct Limiter(Mutex<LimiterState>);

impl Limiter {
    fn prune_entries(entries: &mut HashMap<String, EntryState>, now: Instant) {
        entries.retain(|_, st| now.saturating_duration_since(st.last_fail) < ENTRY_TTL);
        if entries.len() > MAX_TRACKED_KEYS {
            let mut by_age: Vec<(String, Instant)> = entries.iter().map(|(k, st)| (k.clone(), st.last_fail)).collect();
            by_age.sort_by_key(|(_, t)| *t);
            for (k, _) in by_age.into_iter().take(entries.len() - MAX_TRACKED_KEYS) {
                entries.remove(&k);
            }
        }
    }

    fn prune_global(fails: &mut VecDeque<Instant>, now: Instant) {
        while fails.front().is_some_and(|t| now.saturating_duration_since(*t) >= GLOBAL_WINDOW) {
            fails.pop_front();
        }
    }

    /// 全局超阈值后的服务端延迟（默认 2 秒）。
    pub fn slow_delay(&self) -> Duration {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).slow_delay
    }

    /// 测试用：调整全局降速延迟，避免测试长时间等待。
    #[cfg(test)]
    pub fn set_slow_delay(&self, delay: Duration) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).slow_delay = delay;
    }

    /// 若该访问者仍在退避冷却中，返回还需等待的秒数（向上取整，至少 1 秒）；本机始终返回 `None`。
    pub fn retry_after(&self, key: &str) -> Option<u64> {
        self.retry_after_at(key, Instant::now())
    }

    fn retry_after_at(&self, key: &str, now: Instant) -> Option<u64> {
        if key == VISITOR_LOCAL {
            return None;
        }
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_entries(&mut s.entries, now);
        let until = s.entries.get(key)?.retry_until?;
        if until <= now {
            return None;
        }
        let rem = until.saturating_duration_since(now);
        let secs = rem.as_secs() + u64::from(rem.subsec_nanos() > 0);
        Some(secs.max(1))
    }

    /// 当前是否处于全局降速状态（最近一小时失败 > 100 次）。本机永不降速。
    pub fn global_slow(&self, key: &str) -> bool {
        self.global_slow_at(key, Instant::now())
    }

    fn global_slow_at(&self, key: &str, now: Instant) -> bool {
        if key == VISITOR_LOCAL {
            return false;
        }
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_global(&mut s.global_fails, now);
        s.global_fails.len() > GLOBAL_MAX_FAILS as usize
    }

    /// 记录一次访问码失败，返回退避等待秒数与是否应发主人提醒。本机直接忽略。
    pub fn fail(&self, key: &str) -> FailOutcome {
        self.fail_at(key, Instant::now())
    }

    fn fail_at(&self, key: &str, now: Instant) -> FailOutcome {
        if key == VISITOR_LOCAL {
            return FailOutcome { wait_secs: None, global_alert: false, global_fails: 0 };
        }
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_entries(&mut s.entries, now);
        let st = s.entries.entry(key.to_string()).or_insert(EntryState { fails: 0, last_fail: now, retry_until: None });
        st.fails = st.fails.saturating_add(1);
        st.last_fail = now;
        let wait = backoff_secs(st.fails);
        st.retry_until = (wait > 0).then(|| now + Duration::from_secs(wait));

        Self::prune_global(&mut s.global_fails, now);
        s.global_fails.push_back(now);
        let cap = GLOBAL_MAX_FAILS as usize + 1;
        while s.global_fails.len() > cap {
            s.global_fails.pop_front();
        }
        let gf = s.global_fails.len() as u32;
        let global_alert = if gf > GLOBAL_MAX_FAILS && s.last_global_alert.is_none_or(|t| now.saturating_duration_since(t) >= GLOBAL_WINDOW) {
            s.last_global_alert = Some(now);
            true
        } else {
            false
        };
        FailOutcome { wait_secs: (wait > 0).then_some(wait), global_alert, global_fails: gf }
    }

    /// 校验成功后清零该访问者的失败退避记录。
    pub fn clear(&self, key: &str) {
        if key == VISITOR_LOCAL {
            return;
        }
        self.0.lock().unwrap_or_else(|e| e.into_inner()).entries.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn classify_sources() {
        let mut c = AccessConfig::default();
        assert_eq!(classify(ip("127.0.0.1"), &c, false, &[]), Peer::Local);
        assert_eq!(classify(ip("::ffff:127.0.0.1"), &c, false, &[]), Peer::Local);
        assert_eq!(classify(ip("192.168.1.20"), &c, true, &[]), Peer::Local);
        assert_eq!(classify(ip("192.168.1.30"), &c, false, &[]), Peer::Denied);
        assert_eq!(classify(ip("203.0.113.7"), &c, false, &[]), Peer::Denied);
        c.allow_lan = true;
        for lan in ["192.168.1.30", "10.1.2.3", "172.20.0.5", "100.100.1.1", "169.254.3.4", "fd00::5", "fe80::1"] {
            assert_eq!(classify(ip(lan), &c, false, &[]), Peer::Lan, "{lan}");
        }
        assert_eq!(classify(ip("172.32.0.1"), &c, false, &[]), Peer::Denied);
        assert_eq!(classify(ip("203.0.113.7"), &c, false, &[]), Peer::Denied);
        c.allowed_ips = vec!["203.0.113.0/24".into(), "2001:db8::1".into()];
        assert_eq!(classify(ip("203.0.113.7"), &c, false, &[]), Peer::Listed);
        assert_eq!(classify(ip("203.0.114.7"), &c, false, &[]), Peer::Denied);
        assert_eq!(classify(ip("2001:db8::1"), &c, false, &[]), Peer::Listed);
        let ddns = AccessConfig { allowed_ips: vec!["home.example.com".into()], ..AccessConfig::default() };
        assert_eq!(classify(ip("198.51.100.9"), &ddns, false, &[]), Peer::Denied);
        assert_eq!(classify(ip("198.51.100.9"), &ddns, false, &[ip("198.51.100.9")]), Peer::Listed);
        assert_eq!(classify(ip("::ffff:198.51.100.9"), &ddns, false, &[ip("198.51.100.9")]), Peer::Listed);
        assert!(!Peer::Local.needs_code(&AccessConfig { code_enabled: true, ..c.clone() }));
        assert!(Peer::Lan.needs_code(&AccessConfig { code_enabled: true, ..c.clone() }));
        assert!(!Peer::Lan.needs_code(&c));
    }

    #[test]
    fn local_from_nets() {
        assert!(!local_from(ip("172.17.0.1")));
        set_local_from(vec![parse_net("172.17.0.1").unwrap(), parse_net("192.168.65.0/24").unwrap()]);
        assert!(local_from(ip("172.17.0.1")));
        assert!(local_from(ip("::ffff:192.168.65.3")));
        assert!(!local_from(ip("172.17.0.2")));
    }

    #[test]
    fn lan_ips_filter_docker_bridges_and_container_internal() {
        // 1) 宿主机装了 Docker：跳过 docker0、br-xxx、veth、代理 tun0，保留真实网卡和 tailscale0
        let host = vec![
            ("lo".into(), ip("127.0.0.1")),
            ("docker0".into(), ip("172.17.0.1")),
            ("br-a1b2c3d4".into(), ip("172.18.0.1")),
            ("veth12345".into(), ip("169.254.1.2")),
            ("utun3".into(), ip("10.0.0.1")),
            ("utun4".into(), ip("100.88.1.5")),
            ("eth0".into(), ip("192.168.1.20")),
        ];
        assert_eq!(filter_lan_ifaces(host, false), vec![ip("192.168.1.20"), ip("100.88.1.5")]);

        // 2) Docker bridge 容器内：只有 eth0 = 172.17.0.2，过滤掉不可达的容器内 IP
        let ctr_bridge = vec![("lo".into(), ip("127.0.0.1")), ("eth0".into(), ip("172.17.0.2"))];
        assert!(filter_lan_ifaces(ctr_bridge, true).is_empty());

        // 3) Docker --network host 模式：可见 docker0 和宿主机真实网卡，保留宿主机 IP
        let ctr_host = vec![
            ("lo".into(), ip("127.0.0.1")),
            ("docker0".into(), ip("172.17.0.1")),
            ("enp3s0".into(), ip("192.168.50.8")),
        ];
        assert_eq!(filter_lan_ifaces(ctr_host, true), vec![ip("192.168.50.8")]);
    }

    #[test]
    fn whitelist_entries() {
        assert_eq!(parse_net(" 203.0.113.7 "), Ok((ip("203.0.113.7"), 32)));
        assert_eq!(format_net(parse_net("203.0.113.0/24").unwrap()), "203.0.113.0/24");
        assert_eq!(format_net(parse_net("2001:db8::1").unwrap()), "2001:db8::1");
        assert_eq!(parse_net("203.0.113"), Err("ip_format"));
        assert_eq!(parse_net("example.com"), Err("ip_format"));
        assert_eq!(parse_net("203.0.113.0/33"), Err("ip_prefix"));
        assert_eq!(parse_net("0.0.0.0/0"), Err("ip_too_wide"));
        assert_eq!(parse_net("10.0.0.0/4"), Err("ip_too_wide"));
        assert_eq!(parse_net("127.0.0.1"), Err("ip_loopback"));
        assert_eq!(parse_entry(" 4.NAS.Example.org. "), Ok(Entry::Domain("4.nas.example.org".into())));
        assert_eq!(parse_entry("nas"), Ok(Entry::Domain("nas".into())));
        assert_eq!(parse_entry("203.0.113.0/24"), Ok(Entry::Net(ip("203.0.113.0"), 24)));
        assert_eq!(parse_entry("203.0.113"), Err("ip_format"));
        assert_eq!(parse_entry("http://example.com"), Err("ip_format"));
        assert_eq!(parse_entry("example.com/24"), Err("ip_format"));
        assert_eq!(parse_entry("bad_name.com"), Err("ip_format"));
        assert_eq!(parse_entry("localhost"), Err("ip_loopback"));
        let cfg = AccessConfig { allowed_ips: vec!["203.0.113.7".into(), "home.example.com".into()], ..AccessConfig::default() };
        assert_eq!(cfg.domains().collect::<Vec<_>>(), ["home.example.com"]);
    }

    #[test]
    fn hosts() {
        for ok in ["localhost", "127.0.0.1", "192.168.1.20", "fd00::1", "nas", "nas.local", "box.lan", "x.home.arpa"] {
            assert!(host_allowed(ok, None), "{ok}");
        }
        for bad in ["evil.example", "127.0.0.1.evil.example", "nas.local.evil.example", ""] {
            assert!(!host_allowed(bad, None), "{bad}");
        }
        let mine = parse_open_host("nas.example.com").unwrap();
        assert!(host_allowed("NAS.example.com", Some(&mine)));
    }

    #[test]
    fn codes() {
        let c = generate_code();
        assert_eq!(c.len(), 14);
        let cfg = AccessConfig { code: "K7MQ-2XRA-9WTD".into(), ..AccessConfig::default() };
        assert!(cfg.code_matches("k7mq2xra9wtd"));
        assert!(cfg.code_matches(" K7MQ 2XRA 9WTD "));
        assert!(!cfg.code_matches("K7MQ-2XRA-9WTE"));
        assert!(!cfg.code_matches(""));
        let other = AccessConfig { code: "K7MQ-2XRA-9WTE".into(), ..cfg.clone() };
        assert_ne!(cfg.cookie_value(), other.cookie_value());
        assert!(check_custom_code("short").is_err());
        assert!(check_custom_code("eleven-char").is_err(), "11 个字符（不算短横线是 10 个）不够");
        assert!(check_custom_code("my home nas 2026").is_ok());
        assert!(check_custom_code("ABCD-EFGH-JKLM").is_ok());
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                axum::http::HeaderValue::from_str(v).unwrap(),
            );
        }
        m
    }

    #[test]
    fn visitor_key_rules() {
        let empty = HeaderMap::new();
        let tun_off = Some(TunnelHost { host: "code.example.com", trust_forwarded: false });
        let tun_on = Some(TunnelHost { host: "Code.Example.com.", trust_forwarded: true });

        // 1) Peer::Local 始终是 local（即使带了转发头或 cookie）
        let h_cf = headers(&[("cf-connecting-ip", "198.51.100.8"), ("x-forwarded-for", "203.0.113.9")]);
        assert_eq!(visitor_key(Peer::Local, ip("127.0.0.1"), &h_cf, Some("valid-cookie"), tun_on), "local");

        // 2) 带有效会话 Cookie → session:<sha256 前 16 位>（优先于穿透和 IP）
        let k1 = visitor_key(Peer::Public, ip("127.0.0.1"), &h_cf, Some("c.abc123"), tun_on);
        let k2 = visitor_key(Peer::Lan, ip("192.168.1.30"), &empty, Some("c.abc123"), None);
        let k3 = visitor_key(Peer::Public, ip("127.0.0.1"), &h_cf, Some("g.sid2.999.sig"), tun_off);
        assert!(k1.starts_with("session:") && k1.len() == "session:".len() + 16, "{k1}");
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);

        // 3) 穿透域名 + 回环：trust_forwarded=false 忽略所有转发头，落入 tunnel:<host>
        assert_eq!(visitor_key(Peer::Public, ip("127.0.0.1"), &h_cf, None, tun_off), "tunnel:code.example.com");
        assert_eq!(visitor_key(Peer::Public, ip("::1"), &h_cf, None, tun_off), "tunnel:code.example.com");

        // 4) 穿透域名 + 回环：trust_forwarded=true 优先取 CF-Connecting-IP，否则取 X-Forwarded-For 最后一个
        assert_eq!(visitor_key(Peer::Public, ip("127.0.0.1"), &h_cf, None, tun_on), "ip:198.51.100.8");
        let h_xff = headers(&[("x-forwarded-for", "1.1.1.1, 203.0.113.55")]);
        assert_eq!(visitor_key(Peer::Public, ip("127.0.0.1"), &h_xff, None, tun_on), "ip:203.0.113.55");
        let h_xff_multi = headers(&[("x-forwarded-for", "1.1.1.1, 2.2.2.2"), ("x-forwarded-for", "198.51.100.99")]);
        assert_eq!(visitor_key(Peer::Public, ip("::ffff:127.0.0.1"), &h_xff_multi, None, tun_on), "ip:198.51.100.99");
        // X-Forwarded-For 末尾被污染时不回退到前置可伪造 IP，回退 tunnel:<host>
        let h_xff_bad = headers(&[("x-forwarded-for", "198.51.100.1, not-an-ip")]);
        assert_eq!(visitor_key(Peer::Public, ip("127.0.0.1"), &h_xff_bad, None, tun_on), "tunnel:code.example.com");
        // 没带转发头 → tunnel:<host>
        assert_eq!(visitor_key(Peer::Public, ip("127.0.0.1"), &empty, None, tun_on), "tunnel:code.example.com");
        // 转发头里的 IPv6 按 /64 归桶
        let h_cf_v6 = headers(&[("cf-connecting-ip", "2001:db8:abcd:1234:5678::9")]);
        assert_eq!(visitor_key(Peer::Public, ip("127.0.0.1"), &h_cf_v6, None, tun_on), "ip:2001:db8:abcd:1234::/64");

        // 5) 非回环来源即使匹配穿透域名也不信转发头，直接按真实对端 IP
        assert_eq!(visitor_key(Peer::Public, ip("203.0.113.7"), &h_cf, None, tun_on), "ip:203.0.113.7");

        // 6) 其他来源 → ip:<IPv4 或 IPv6 /64>
        assert_eq!(visitor_key(Peer::Lan, ip("192.168.1.30"), &empty, None, None), "ip:192.168.1.30");
        assert_eq!(visitor_key(Peer::Lan, ip("::ffff:192.168.1.30"), &empty, None, None), "ip:192.168.1.30");
        assert_eq!(visitor_key(Peer::Public, ip("2408:8207:1:2:aaaa:bbbb:cccc:dddd"), &empty, None, None), "ip:2408:8207:1:2::/64");
        assert_eq!(visitor_key(Peer::Public, ip("2408:8207:1:2::1"), &empty, None, None), "ip:2408:8207:1:2::/64");
    }

    #[test]
    fn backoff_curve() {
        assert_eq!(backoff_secs(1), 0);
        assert_eq!(backoff_secs(2), 0);
        assert_eq!(backoff_secs(3), 0);
        assert_eq!(backoff_secs(4), 2);
        assert_eq!(backoff_secs(5), 4);
        assert_eq!(backoff_secs(6), 8);
        assert_eq!(backoff_secs(7), 16);
        assert_eq!(backoff_secs(8), 32);
        assert_eq!(backoff_secs(9), 64);
        assert_eq!(backoff_secs(10), 128);
        assert_eq!(backoff_secs(11), 256);
        assert_eq!(backoff_secs(12), 512);
        assert_eq!(backoff_secs(13), 900);
        assert_eq!(backoff_secs(100), 900);
    }

    #[test]
    fn limiter_backoff_global_slow_and_local_exempt() {
        let l = Limiter::default();
        assert_eq!(l.slow_delay(), Duration::from_secs(2));
        let t0 = Instant::now();
        let a = "ip:192.168.1.30";
        let b = "ip:192.168.1.31";

        // 前 3 次失败不等
        for _ in 0..3 {
            assert_eq!(l.retry_after_at(a, t0), None);
            let out = l.fail_at(a, t0);
            assert_eq!(out.wait_secs, None);
        }
        assert_eq!(l.retry_after_at(a, t0), None);

        // 第 4 次失败等 2 秒，冷却期内返回剩余秒数，到期后恢复可试，且不影响访客 b
        let out = l.fail_at(a, t0);
        assert_eq!(out.wait_secs, Some(2));
        assert_eq!(l.retry_after_at(a, t0), Some(2));
        assert_eq!(l.retry_after_at(a, t0 + Duration::from_millis(1200)), Some(1));
        assert_eq!(l.retry_after_at(a, t0 + Duration::from_secs(2)), None);
        assert_eq!(l.retry_after_at(b, t0), None);

        // 冷却过后第 5 次失败等 4 秒；成功清零后从头再算
        let t1 = t0 + Duration::from_secs(2);
        assert_eq!(l.fail_at(a, t1).wait_secs, Some(4));
        l.clear(a);
        assert_eq!(l.retry_after_at(a, t1), None);
        assert_eq!(l.fail_at(a, t1).wait_secs, None);

        // 本机永不限流、永不计入全局
        for _ in 0..20 {
            let out = l.fail_at(VISITOR_LOCAL, t1);
            assert_eq!(out.wait_secs, None);
            assert!(!out.global_alert);
            assert_eq!(l.retry_after_at(VISITOR_LOCAL, t1), None);
        }

        // 全局超过 100 次失败后开启降速，且一小时最多触发一次主人提醒；本机仍不降速
        let l2 = Limiter::default();
        let mut alerts = 0u32;
        for i in 0..GLOBAL_MAX_FAILS {
            let out = l2.fail_at(&format!("ip:203.0.113.{}", i % 200), t0);
            assert!(!out.global_alert, "未超过 {GLOBAL_MAX_FAILS} 次不提醒");
            assert!(!l2.global_slow_at("ip:198.51.100.1", t0));
        }
        // 第 101 次（> 100）：触发全局降速与第一次提醒
        let out101 = l2.fail_at("ip:203.0.113.201", t0);
        assert!(out101.global_alert);
        alerts += 1;
        assert!(l2.global_slow_at("ip:198.51.100.1", t0));
        assert!(!l2.global_slow_at(VISITOR_LOCAL, t0), "本机永不受全局降速影响");

        // 同小时内继续失败不重复提醒
        for i in 0..20 {
            if l2.fail_at(&format!("ip:203.0.114.{i}"), t0 + Duration::from_secs(60)).global_alert {
                alerts += 1;
            }
        }
        assert_eq!(alerts, 1, "同一小时内最多提醒一次");

        // 一小时后窗口滚出：不再降速
        let t_later = t0 + GLOBAL_WINDOW + Duration::from_secs(120);
        assert!(!l2.global_slow_at("ip:198.51.100.1", t_later));
    }
}

//! 本机设置（存本地 SQLite）。设备额度、到期时间、隧道上限等由服务端决定，不在这里。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

use crate::settings_sync;
use crate::store::Store;

const KEY: &str = "settings";
const THEME_REV: u8 = 3;
/// 新 AI 会话默认全权（2026-12-03 核心思想）：旧设置里存的“需要时确认”是当时的默认值，换成现在的默认一次，之后用户自己改回去也会保留
const FULL_REV: u8 = 1;
/// 终端配色（和 instances.rs 的 xterm_theme、src-ui/shared/termTheme.js 保持一致）
pub const THEMES: &[&str] = &["mint", "tangerine", "lagoon", "sunset", "agent", "dark", "light"];
const DEFAULT_THEME: &str = "mint";
/// 在电脑之间同步的设置项（docs/SETTINGS_SYNC.md §4.1）：值只以同步记录为准（settings_sync.rs），
/// `kv.settings` 里也留一份，只是给降级到旧版本时读。其余字段和这台电脑的路径、环境有关，不同步。
pub const SYNCED: &[&str] = &["theme", "font", "font_size", "default_full_access", "attach_days", "idle_stop_days", "idle_stop_minutes", "claude_link_guard"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    /// 新建终端的默认工作文件夹
    pub default_workdir: String,
    /// 终端中文字体：`wenkai`（内置霞鹜文楷等宽）或 `system`（系统黑体）
    pub font: String,
    pub font_size: u8,
    /// 终端配色：见 `THEMES`，默认 `mint`（薄荷）
    pub theme: String,
    /// 配色设置的版本：0 = 默认还是 `dark` 时存下的设置，1 = 默认是 `agent` 时存下的，2 = 默认是 `lagoon` 时存下的；读的时候把当时的默认
    /// 换成现在的默认一次，之后用户自己再选 `dark` / `agent` / `lagoon` 也会保留。字段自己的 serde 默认是 0（不是 Settings::default 里的值）。
    #[serde(default)]
    pub theme_rev: u8,
    /// 在看看服务端显示的电脑名称；为空时用主机名
    pub device_name: String,
    /// 新建终端默认使用的 shell（写法见 shells.rs）；为空时自动选择
    pub default_shell: String,
    /// 有新版本时在空闲时（没有打开的终端）自动下载安装并重启
    pub auto_update: bool,
    /// 更新策略：`auto`（后台下载，空闲自动重启更新）| `download`（后台下载并校验，手动点击重启）| `manual`（仅检查提醒）
    /// 空字符串表示跟随旧版 `auto_update` 开关。
    #[serde(default)]
    pub update_mode: String,
    pub telemetry: bool,
    /// 粘贴的截图、“发给 AI”的文件（附件目录）保留几天，过期自动删除
    pub attach_days: u16,
    /// 新建 AI 会话（Claude Code / Codex / Antigravity）默认带全部权限（默认开：人给任务、AI 自主执行，不逐条审批）。
    /// 项目里用过的跟着那个项目上次的（界面决定）
    pub default_full_access: bool,
    /// 见 `FULL_REV`。字段自己的 serde 默认是 0（不是 Settings::default 里的值）。
    #[serde(default)]
    pub full_rev: u8,
    /// 兼容旧版，非整天向上取整。
    pub idle_stop_days: u16,
    /// 0 禁用，旧版记录缺少该字段时沿用天数。
    #[serde(default)]
    pub idle_stop_minutes: Option<u32>,
    /// 在这台电脑上打开终端会话用哪个终端（native_term.rs 的 id，如 `ghostty`、`wt`）；空 = 看看内置
    #[serde(default)]
    pub native_terminal: String,
    /// 对话模式、助理等看看直接起的 `claude -p` 报给 Anthropic 的入口名用 `looklook`（默认关 = Claude Code 自己的 `sdk-cli`）。
    /// 社区实测 `sdk-*` 入口的 5 小时额度扣得更快（anthropics/claude-code#97074），官方没有表态，所以让用户自己选。见 docs/CLAUDE_SDK.md「入口名」
    #[serde(default)]
    pub claude_entrypoint: bool,
    /// Claude 相关域名链接风控拦截（默认开启）：命中 claude.ai / claude.com / anthropic.com 等域名时
    /// 以红色警告 UI 展示，复制链接提示勿发飞书等会预读网址的应用，本机打开需二次确认。
    /// 没有字段级的 serde 默认：缺这个字段时取 `Settings::default()` 的 true。
    pub claude_link_guard: bool,
    /// 预览功能：终端驱动 AI 感知（默认关闭）。
    /// 开启后启用 termd 的结构化 Snapshot、OSC 9/99/777 通知拦截、按 key 隔离的状态标签与未读生命周期；
    /// 关闭时完全沿用现版本行为。
    #[serde(default)]
    pub preview_term_agent: bool,
    #[serde(default)]
    pub preview_claude_tui: bool,
    #[serde(default)]
    pub preview_agy_tui: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_workdir: default_workdir(),
            font: "wenkai".into(),
            font_size: 15,
            theme: DEFAULT_THEME.into(),
            theme_rev: THEME_REV,
            device_name: String::new(),
            default_shell: String::new(),
            auto_update: true,
            update_mode: "auto".into(),
            telemetry: true,
            attach_days: 7,
            default_full_access: true,
            full_rev: FULL_REV,
            idle_stop_days: 1,
            idle_stop_minutes: Some(60),
            native_terminal: String::new(),
            claude_entrypoint: false,
            claude_link_guard: true,
            preview_term_agent: false,
            preview_claude_tui: false,
            preview_agy_tui: false,
        }
    }
}

fn default_workdir() -> String {
    dirs::home_dir().map(|p| p.display().to_string()).unwrap_or_else(|| if cfg!(windows) { "C:\\".into() } else { "/".into() })
}

impl Settings {
    pub fn native_launch(&self, launch: &str) -> bool {
        self.preview_term_agent && match launch {
            "codex" => true,
            "agy" => self.preview_agy_tui,
            "claude" => self.preview_claude_tui,
            _ => false,
        }
    }

    pub fn load(store: &Store) -> Self {
        Self::load_local(store).synced(store).with_idle_timeout()
    }

    /// 只看 `kv.settings`，不看同步记录。
    fn load_local(store: &Store) -> Self {
        let s: Self = store.get(KEY).ok().flatten().unwrap_or_default();
        s.migrated()
    }

    /// 同步项换成同步记录里的值（有的话）；某一项的值不合法就保留原来的。
    fn synced(self, store: &Store) -> Self {
        let Ok(mut records) = settings_sync::records(store, settings_sync::SETTINGS) else { return self };
        // 新版先写兼容天数，再写分钟。旧版之后改过天数也要生效；同一批导入时优先用分钟。
        records.sort_by(|a, b| (&a.hlc, &a.origin, &a.id).cmp(&(&b.hlc, &b.origin, &b.id)));
        let mut out = self;
        for record in records {
            let k = record.id.as_str();
            if record.deleted || !SYNCED.contains(&k) {
                continue;
            }
            let Some(v) = record.value.and_then(|raw| serde_json::from_str(&raw).ok()) else { continue };
            let mut j = serde_json::to_value(&out).unwrap_or_default();
            j[k] = v;
            if k == "idle_stop_days" {
                j["idle_stop_minutes"] = serde_json::Value::Null;
            }
            if let Ok(s) = serde_json::from_value(j) {
                out = s;
            }
        }
        out
    }

    /// 升级到有同步的版本时（每次启动都调，已有记录的项跳过）：把自己改过的同步项导入同步记录（§10），
    /// 优先级最低，之后任何一台电脑上的真实修改都优先。还是默认值的项不导入。
    pub fn import_synced(store: &Store) -> anyhow::Result<()> {
        let mine = serde_json::to_value(Self::load_local(store))?;
        let def = serde_json::to_value(Self::default())?;
        let items: Vec<(&str, serde_json::Value)> = SYNCED.iter().filter(|k| !mine[**k].is_null() && mine[**k] != def[**k]).map(|k| (*k, mine[*k].clone())).collect();
        settings_sync::import(store, settings_sync::SETTINGS, &items)
    }

    /// 旧设置里的 `dark`（rev 0）、`agent`（rev 1）、`lagoon`（rev 2）是当时的默认值：换成现在的默认配色（只换一次，见 `theme_rev`）。
    fn migrated(mut self) -> Self {
        if self.theme_rev < THEME_REV {
            if (self.theme_rev < 1 && self.theme == "dark") || (self.theme_rev < 2 && self.theme == "agent") || self.theme == "lagoon" {
                self.theme = DEFAULT_THEME.into();
            }
            self.theme_rev = THEME_REV;
        }
        if self.full_rev < FULL_REV {
            self.default_full_access = true;
            self.full_rev = FULL_REV;
        }
        self
    }

    /// 保存；同步项有改动时写成本机的同步记录，返回 true（这时要通知 settings_sync 去同步）。
    pub fn save(&self, store: &Store, now_ms: i64) -> anyhow::Result<bool> {
        let old = serde_json::to_value(Self::load(store))?;
        let new = serde_json::to_value(self)?;
        store.set(KEY, self)?;
        let changed: Vec<(&str, Option<serde_json::Value>)> = SYNCED.iter().filter(|k| old[**k] != new[**k]).map(|k| (*k, Some(new[*k].clone()))).collect();
        if changed.is_empty() {
            return Ok(false);
        }
        settings_sync::write_local(store, now_ms, settings_sync::SETTINGS, &changed)
    }

    pub fn idle_minutes(&self) -> u32 {
        match self.idle_stop_minutes.unwrap_or(u32::from(self.idle_stop_days) * 1440) {
            0 => 0,
            n => n.clamp(5, 365 * 1440),
        }
    }

    fn with_idle_timeout(mut self) -> Self {
        let minutes = self.idle_minutes();
        self.idle_stop_minutes = Some(minutes);
        self.idle_stop_days = minutes.div_ceil(1440) as u16;
        self
    }

    pub fn effective_update_mode(&self) -> &'static str {
        match self.update_mode.as_str() {
            "auto" => "auto",
            "download" => "download",
            "manual" => "manual",
            _ => {
                if self.auto_update {
                    "auto"
                } else {
                    "manual"
                }
            }
        }
    }

    pub fn normalized(mut self) -> Self {
        if !matches!(self.font.as_str(), "wenkai" | "system") {
            self.font = "wenkai".into();
        }
        if !THEMES.contains(&self.theme.as_str()) {
            self.theme = DEFAULT_THEME.into();
        }
        let mode = self.effective_update_mode();
        self.update_mode = mode.into();
        self.auto_update = mode == "auto";
        self.theme_rev = THEME_REV;
        self.full_rev = FULL_REV;
        self.font_size = self.font_size.clamp(10, 28);
        self.attach_days = self.attach_days.clamp(1, 365);
        self = self.with_idle_timeout();
        self.default_workdir = self.default_workdir.trim().to_string();
        if self.default_workdir.is_empty() {
            self.default_workdir = default_workdir();
        }
        self.default_shell = self.default_shell.trim().to_string();
        self.device_name = self.device_name.trim().chars().filter(|c| !c.is_control()).take(64).collect();
        self
    }

    pub fn device_name(&self) -> String {
        if self.device_name.is_empty() {
            crate::util::host_name()
        } else {
            self.device_name.clone()
        }
    }

    /// 终端字体栈：英文 JetBrains Mono，中文霞鹜文楷等宽或系统黑体，最后是系统等宽字体。
    pub fn font_family(&self) -> String {
        let cjk = if self.font == "wenkai" { "\"LXGW WenKai Mono\", " } else { "" };
        format!(
            "\"JetBrains Mono\", {cjk}\"PingFang SC\", \"Hiragino Sans GB\", \"Microsoft YaHei UI\", \"Microsoft YaHei\", \
             \"Noto Sans Mono CJK SC\", \"Noto Sans CJK SC\", \"Sarasa Mono SC\", Menlo, Consolas, monospace"
        )
    }
}

/// 管理台打开地址里的主机部分（访问控制里的“打开地址”，见 gateway/access.rs）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenHost {
    Ip(IpAddr),
    Name(String),
}

impl OpenHost {
    /// 放进网址里的写法（IPv6 带方括号）。
    pub fn url_host(&self) -> String {
        match self {
            OpenHost::Ip(IpAddr::V6(ip)) => format!("[{ip}]"),
            other => other.to_string(),
        }
    }

    /// 请求头 Host（去掉端口、方括号，小写）是否就是这个主机。
    pub fn matches(&self, name: &str) -> bool {
        match self {
            OpenHost::Ip(ip) => name.parse::<IpAddr>().is_ok_and(|x| x == *ip),
            OpenHost::Name(n) => name.trim_end_matches('.').eq_ignore_ascii_case(n),
        }
    }
}

impl std::fmt::Display for OpenHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenHost::Ip(ip) => write!(f, "{ip}"),
            OpenHost::Name(n) => f.write_str(n),
        }
    }
}

/// 校验打开地址：只接受主机本身——IPv4、IPv6（可带方括号）、域名或局域网主机名（如 `nas`、`nas.local`）。
/// 空字符串表示本机。错误是界面 `error:rule.*` 的规则名。
pub fn parse_open_host(input: &str) -> Result<OpenHost, &'static str> {
    let s = input.trim();
    if s.is_empty() {
        return Ok(OpenHost::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }
    if s.contains("://") {
        return Err("host_scheme");
    }
    if s.contains(['/', '?', '#', '@', ' ', '\t']) {
        return Err("host_path");
    }
    // [IPv6] 或裸 IPv6
    if let Some(rest) = s.strip_prefix('[') {
        let Some((inner, tail)) = rest.split_once(']') else { return Err("host_ip") };
        if !tail.is_empty() {
            return Err("host_port");
        }
        let ip: Ipv6Addr = inner.parse().map_err(|_| "host_ip")?;
        return check_ip(IpAddr::V6(ip));
    }
    if s.matches(':').count() >= 2 {
        let ip: Ipv6Addr = s.parse().map_err(|_| "host_ip")?;
        return check_ip(IpAddr::V6(ip));
    }
    if s.contains(':') {
        return Err("host_port");
    }
    let name = s.trim_end_matches('.').to_ascii_lowercase();
    // 全是数字和点：只能是完整的 IPv4（挡住 192.168.1 或 300.1.1.1 这类笔误）。
    if name.chars().all(|c| c.is_ascii_digit() || c == '.') {
        let ip: Ipv4Addr = name.parse().map_err(|_| "host_ip")?;
        return check_ip(IpAddr::V4(ip));
    }
    if name.len() > 253 || name.is_empty() {
        return Err("host_name");
    }
    for label in name.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-');
        if !ok {
            return Err("host_name");
        }
    }
    // 顶级域不能全是数字（例如 foo.123，多半是 IP 打错了）
    if name.rsplit('.').next().is_some_and(|tld| tld.chars().all(|c| c.is_ascii_digit())) {
        return Err("host_name");
    }
    Ok(OpenHost::Name(name))
}

fn check_ip(ip: IpAddr) -> Result<OpenHost, &'static str> {
    let bad = ip.is_unspecified()
        || ip.is_multicast()
        || matches!(ip, IpAddr::V4(v4) if v4.is_broadcast() || v4.octets()[0] == 0);
    if bad {
        return Err("host_unusable");
    }
    Ok(OpenHost::Ip(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_default_theme_moves_to_mint_once() {
        // 加 agent 配色之前存下的设置：没有 theme_rev，theme 是当时的默认 dark
        let old: Settings = serde_json::from_str(r#"{"theme":"dark","font_size":15}"#).unwrap();
        assert_eq!(old.theme_rev, 0);
        assert_eq!(old.clone().migrated().theme, "mint");
        // 默认还是 agent（rev 1）、lagoon（rev 2）时存下的：换成新默认；当时自己选的 dark 不动
        let agent: Settings = serde_json::from_str(r#"{"theme":"agent","theme_rev":1}"#).unwrap();
        assert_eq!(agent.migrated().theme, "mint");
        let lagoon: Settings = serde_json::from_str(r#"{"theme":"lagoon","theme_rev":2}"#).unwrap();
        assert_eq!(lagoon.migrated().theme, "mint");
        let dark1: Settings = serde_json::from_str(r#"{"theme":"dark","theme_rev":1}"#).unwrap();
        assert_eq!(dark1.migrated().theme, "dark");
        let agent2: Settings = serde_json::from_str(r#"{"theme":"agent","theme_rev":2}"#).unwrap();
        assert_eq!(agent2.migrated().theme, "agent", "rev 2 时自己选的 agent 不动");
        let missing: Settings = serde_json::from_str(r#"{}"#).unwrap();
        assert!(missing.claude_link_guard);
        let guard_off: Settings = serde_json::from_str(r#"{"claude_link_guard":false}"#).unwrap();
        assert!(!guard_off.claude_link_guard);
        let light: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(light.migrated().theme, "light", "自己选的浅色不动");
        // 之后又自己选回 agent / dark / lagoon 并保存：保留
        for t in ["agent", "dark", "sunset", "lagoon"] {
            let chosen = Settings { theme: t.into(), ..Settings::default() }.normalized();
            let back: Settings = serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
            assert_eq!(back.migrated().theme, t);
        }
        assert_eq!(Settings::default().theme, "mint");
        assert_eq!(Settings { theme: "neon".into(), ..Settings::default() }.normalized().theme, "mint");
    }

    #[test]
    fn idle_defaults_migration_and_sync() {
        let store = Store::memory().unwrap();
        assert_eq!(Settings::load(&store).idle_minutes(), 60);
        for days in [0, 1, 7, 30, 365] {
            store.set(KEY, &serde_json::json!({"idle_stop_days": days, "theme": "tangerine", "theme_rev": 3})).unwrap();
            let s = Settings::load(&store);
            assert_eq!(s.idle_minutes(), days * 1440);
            assert_eq!(s.theme, "tangerine");
        }
        settings_sync::write_local(&store, 5, settings_sync::SETTINGS, &[("idle_stop_days", Some(3.into()))]).unwrap();
        assert_eq!(Settings::load(&store).idle_minutes(), 4320);
        let s = Settings { idle_stop_minutes: Some(75), ..Settings::load(&store) }.normalized();
        assert_eq!(s.idle_stop_days, 1);
        s.save(&store, 10).unwrap();
        assert_eq!(Settings::load(&store).idle_minutes(), 75);
        settings_sync::write_local(&store, 15, settings_sync::SETTINGS, &[("idle_stop_days", Some(0.into()))]).unwrap();
        assert_eq!(Settings::load(&store).idle_minutes(), 0);
        s.save(&store, 20).unwrap();
        assert_eq!(Settings::load(&store).idle_minutes(), 75);
        assert_eq!(Settings { idle_stop_minutes: Some(1), ..s.clone() }.idle_minutes(), 5);
        assert_eq!(Settings { idle_stop_minutes: Some(u32::MAX), ..s }.idle_minutes(), 525600);
    }

    #[test]
    fn synced_fields_come_from_sync_records() {
        let store = Store::memory().unwrap();
        // 升级前改过字号：导入后照旧
        store.set(KEY, &Settings { font_size: 18, default_workdir: "/w".into(), ..Settings::default() }).unwrap();
        Settings::import_synced(&store).unwrap();
        assert_eq!(Settings::load(&store).font_size, 18);
        // 另一台电脑改了配色和字号（比导入的新）：这台跟着变，不同步的字段不动
        let other = Store::memory().unwrap();
        settings_sync::write_local(&other, 5, settings_sync::SETTINGS, &[("theme", Some("mint".into())), ("font_size", Some(16.into()))]).unwrap();
        let (recs, _) = settings_sync::missing(&other, &Default::default(), 100).unwrap();
        settings_sync::merge(&store, &recs).unwrap();
        let s = Settings::load(&store);
        assert_eq!((s.theme.as_str(), s.font_size, s.default_workdir.as_str()), ("mint", 16, "/w"));
        // 只改不同步的字段：不算同步项改动
        assert!(!Settings { default_workdir: "/x".into(), ..s.clone() }.save(&store, 10).unwrap());
        assert!(Settings { font: "system".into(), ..s }.save(&store, 11).unwrap());
        assert_eq!(Settings::load(&store).font, "system");
    }

    #[test]
    fn open_host_accepts() {
        for ok in ["", "127.0.0.1", "localhost", "192.168.1.20", "10.0.0.5", "nas", "NAS.local", "my-nas.lan", "home.example.com", "fd00::1", "[fd00::1]", "::1", "xn--fiqs8s.example"] {
            assert!(parse_open_host(ok).is_ok(), "{ok}");
        }
        assert_eq!(parse_open_host(" NAS.Local. ").unwrap(), OpenHost::Name("nas.local".into()));
        assert_eq!(parse_open_host("[fd00::1]").unwrap().url_host(), "[fd00::1]");
    }

    #[test]
    fn open_host_rejects() {
        let cases = [
            ("http://192.168.1.20", "host_scheme"),
            ("192.168.1.20:1234", "host_port"),
            ("nas.local:8080", "host_port"),
            ("[fd00::1]:1234", "host_port"),
            ("192.168.1.20/", "host_path"),
            ("nas local", "host_path"),
            ("192.168.1", "host_ip"),
            ("300.1.1.1", "host_ip"),
            ("192.168.01.1", "host_ip"),
            ("fd00::zz", "host_ip"),
            ("0.0.0.0", "host_unusable"),
            ("::", "host_unusable"),
            ("255.255.255.255", "host_unusable"),
            ("224.0.0.1", "host_unusable"),
            ("-nas.local", "host_name"),
            ("nas_box", "host_name"),
            ("nas..local", "host_name"),
            ("中文.com", "host_name"),
            ("foo.123", "host_name"),
        ];
        for (input, rule) in cases {
            assert_eq!(parse_open_host(input), Err(rule), "{input}");
        }
    }

    #[test]
    fn open_host_matches_host_header() {
        let h = parse_open_host("nas.local").unwrap();
        assert!(h.matches("NAS.local") && h.matches("nas.local.") && !h.matches("evil.example"));
        let ip = parse_open_host("fd00::1").unwrap();
        assert!(ip.matches("fd00:0::1") && !ip.matches("fd00::2"));
    }

    #[test]
    fn update_mode_compat_with_auto_update() {
        let mut s = Settings::default();
        assert_eq!(s.effective_update_mode(), "auto");
        s.update_mode = String::new();
        s.auto_update = false;
        assert_eq!(s.effective_update_mode(), "manual");
        s = s.normalized();
        assert_eq!(s.update_mode, "manual");
        assert!(!s.auto_update);

        s.update_mode = "download".into();
        s = s.normalized();
        assert_eq!(s.update_mode, "download");
        assert!(!s.auto_update);

        s.update_mode = "auto".into();
        s = s.normalized();
        assert_eq!(s.update_mode, "auto");
        assert!(s.auto_update);
    }
}

//! 资源守护（docs/RESOURCE_GUARDIAN_DESIGN_2026-12-22.md）：
//! 覆盖 LookLook 托管域 + 整机外部域，与 LookLook 助理深度融合（仅网页端交互，不接飞书）。
//!
//! - 感知：放弃「CPU 高就告警」，只盯 4 类真异常（内存撞墙、磁盘撞墙、5 分钟失控写入、无主空转）。
//! - 权限：L0（仅 LookLook 托管域严格可逆项，默认先跑影子模式记流水）、L1（白名单确定性模板，经网页或助理审批执行）、
//!   L2（含未提交代码 / busy 会话 / 未知业务目录，硬锁只标不勾）。
//! - 默认不自动通知助理。开启后，L0 通过 `via="note"` 写入大脑不烧额度；真异常通过 `<looklook-event type="resource_alert">` 唤醒大脑；
//!   低内存时暂停自动唤醒，手动排查始终允许投递。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sysinfo::{Disks, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::gateway::App;
use crate::idle_stop;
use crate::metrics;
use crate::store::Store;

const CONFIG_KEY: &str = "resource_guardian.config";
const AUDIT_KEY: &str = "resource_guardian.audit";
const AUDIT_MAX: usize = 50;

/// 后台巡检间隔
const TICK: Duration = Duration::from_secs(30);
/// 同类异常唤醒助理的冷却时间（30 分钟）
const ALERT_COOLDOWN_MS: i64 = 30 * 60 * 1000;
/// 内存告急时 L0 动态休眠的最短无活动保护窗口（默认 30 分钟）
const DEFAULT_PROTECT_MINS: u32 = 30;
/// 低内存硬熔断线：可用内存低于 2GB 时禁止自动唤醒大脑
const GIB: u64 = 1024 * 1024 * 1024;
const LOW_MEM_GUARD_BYTES: u64 = 2 * GIB;
/// 内存撞墙预警线
const MEM_WALL_BYTES: u64 = 1536 * 1024 * 1024; // 1.5 GB
/// 磁盘撞墙预警 / 紧急线
const DISK_WARN_BYTES: u64 = 10 * 1024 * 1024 * 1024; // 10 GB
const DISK_CRIT_BYTES: u64 = 5 * 1024 * 1024 * 1024; // 5 GB
/// 5 分钟磁盘失控写入阈值
const DISK_SPIKE_BYTES: u64 = 5 * 1024 * 1024 * 1024; // 5 GB / 5 min
const DISK_SPIKE_WINDOW_MS: i64 = 5 * 60 * 1000;
/// 无主空转进程 CPU / 内存判定线
const ORPHAN_CPU_PCT: f32 = 25.0;
const ORPHAN_MEM_BYTES: u64 = 1536 * 1024 * 1024; // 1.5 GB

/// 本机守护配置（只存本机 store，不同步到其他电脑）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardianConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// false = 影子模式（L0 只记流水，不真执行）；true = L0 自动静默自愈
    #[serde(default)]
    pub auto_l0: bool,
    /// 允许后台发送资源记录和唤醒助理排查（消耗 token），旧配置默认关闭。
    #[serde(default)]
    pub auto_ask_assistant: bool,
    /// 内存告急时 L0 热休眠闲置会话的保护窗口（分钟）
    #[serde(default = "default_protect_mins")]
    pub idle_protect_mins: u32,
    /// 静默提醒截止时间戳（毫秒）
    #[serde(default)]
    pub snooze_until_ms: i64,
    /// 豁免会话 id
    #[serde(default)]
    pub exempt_sessions: Vec<String>,
    /// 豁免路径前缀
    #[serde(default)]
    pub exempt_paths: Vec<String>,
    /// 豁免进程名（小写匹配）
    #[serde(default)]
    pub exempt_procs: Vec<String>,
}

fn default_true() -> bool {
    true
}
fn default_protect_mins() -> u32 {
    DEFAULT_PROTECT_MINS
}

impl GuardianConfig {
    pub(crate) fn can_auto_notify(&self) -> bool {
        self.enabled && self.auto_ask_assistant
    }
}

impl Default for GuardianConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_l0: false,
            auto_ask_assistant: false,
            idle_protect_mins: DEFAULT_PROTECT_MINS,
            snooze_until_ms: 0,
            exempt_sessions: vec![],
            exempt_paths: vec![],
            exempt_procs: vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Looklook,
    Host,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    L0,
    L1,
    L2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warn,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    MemoryWall,
    DiskWall,
    DiskSpike,
    OrphanCpu,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertSignal {
    pub kind: SignalKind,
    pub severity: Severity,
    pub domain: Domain,
    pub title: String,
    pub detail: String,
    pub detected_at: i64,
}

/// 确定性白名单清理动作（零自由 shell 字符串）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanActionKind {
    /// L0: 热休眠闲置 LookLook 会话（对话可续）
    SleepIdleSession,
    /// L0: 清理 LookLook 旧版本包与临时缓存
    CleanLooklookCache,
    /// L1: 清理 Git 干净项目的构建缓存（target / node_modules/.cache / .next/cache / __pycache__）
    CleanWorktreeCache,
    /// L1: 清理 Docker buildx 构建缓存
    DockerBuilderPrune,
    /// L1: 清理 Docker 悬空镜像
    DockerImagePrune,
    /// L1: SIGTERM 停止确认的无主高占用外部进程
    StopExternalPid,
}

impl CleanActionKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sleep_idle_session" => Some(Self::SleepIdleSession),
            "clean_looklook_cache" => Some(Self::CleanLooklookCache),
            "clean_worktree_cache" => Some(Self::CleanWorktreeCache),
            "docker_builder_prune" => Some(Self::DockerBuilderPrune),
            "docker_image_prune" => Some(Self::DockerImagePrune),
            "stop_external_pid" => Some(Self::StopExternalPid),
            _ => None,
        }
    }

    pub fn level(self) -> Level {
        match self {
            Self::SleepIdleSession | Self::CleanLooklookCache => Level::L0,
            Self::CleanWorktreeCache | Self::DockerBuilderPrune | Self::DockerImagePrune | Self::StopExternalPid => Level::L1,
        }
    }
}

/// Rust 确定性硬标签（UI 直接渲染，AI 无法伪造或改写）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HardFacts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_dirty: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proc_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proc_start_time: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalItem {
    pub id: String,
    pub level: Level,
    pub domain: Domain,
    pub title: String,
    pub detail: String,
    pub recovery_cost: String,
    pub reclaim_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<CleanActionKind>,
    pub target: String,
    pub hard_facts: HardFacts,
    pub default_checked: bool,
    pub exempted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostSummary {
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub cpu_pct: f32,
    pub cores: usize,
    pub load_1m: Option<f64>,
    pub low_memory_guard: bool,
    #[serde(default)]
    pub memory_stalled: bool,
    pub disks: Vec<DiskStat>,
    pub top_external_procs: Vec<ExternalProc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskStat {
    pub mount: String,
    pub total: u64,
    pub available: u64,
    pub drop_5m_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalProc {
    pub pid: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe_name: Option<String>,
    pub cmdline: String,
    pub cpu_pct: f32,
    pub mem_bytes: u64,
    #[serde(default)]
    pub start_time: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceSnapshot {
    pub scanned_at: i64,
    pub host: HostSummary,
    pub busy_sessions: usize,
    pub idle_sessions: usize,
    pub alerts: Vec<AlertSignal>,
    pub proposals: Vec<ProposalItem>,
    pub total_reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: i64,
    pub source: String, // "l0_shadow" | "l0_auto" | "web" | "assistant"
    pub action: String,
    pub target: String,
    pub title: String,
    pub ok: bool,
    pub shadow: bool,
    pub estimated_bytes: u64,
    pub actual_reclaimed_bytes: u64,
    pub note: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExecuteItem {
    pub action: CleanActionKind,
    pub target: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub estimated_bytes: u64,
    #[serde(default)]
    pub expected_name: Option<String>,
    #[serde(default)]
    pub expected_start_time: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExecuteOutcome {
    pub results: Vec<AuditEntry>,
    pub mem_freed_bytes: i64,
    pub disk_freed_bytes: i64,
}

#[derive(Default)]
struct RuntimeState {
    /// 每个挂载点的最近 6 分钟可用空间采样 `(ts_ms, available_bytes)`（仅由实时 Disks 刷新写入）
    disk_history: HashMap<String, VecDeque<(i64, u64)>>,
    active_alerts: Vec<AlertSignal>,
    last_snapshot: Option<ResourceSnapshot>,
    last_brain_wake_ms: i64,
    last_shadow_ms: i64,
    last_shadow_sig: Vec<(String, String)>,
    last_auto_l0_ms: i64,
    last_auto_l0_sig: Vec<(String, String)>,
}

static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
static PROC_SYS: OnceLock<Mutex<(System, Option<Instant>)>> = OnceLock::new();
static AUDIT_LOCK: Mutex<()> = Mutex::new(());

fn state() -> &'static Mutex<RuntimeState> {
    STATE.get_or_init(|| Mutex::new(RuntimeState::default()))
}

fn proc_sys() -> &'static Mutex<(System, Option<Instant>)> {
    PROC_SYS.get_or_init(|| Mutex::new((System::new(), None)))
}

pub fn load_config(store: &Store) -> GuardianConfig {
    store.get::<GuardianConfig>(CONFIG_KEY).ok().flatten().unwrap_or_default()
}

pub fn save_config(store: &Store, cfg: &GuardianConfig) -> Result<(), String> {
    store.set(CONFIG_KEY, cfg).map_err(|e| e.to_string())
}

pub fn load_audit(store: &Store) -> Vec<AuditEntry> {
    store.get::<Vec<AuditEntry>>(AUDIT_KEY).ok().flatten().unwrap_or_default()
}

pub fn append_audit(store: &Store, entries: &[AuditEntry]) {
    if entries.is_empty() {
        return;
    }
    let _g = AUDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load_audit(store);
    for e in entries {
        all.insert(0, e.clone());
    }
    all.truncate(AUDIT_MAX);
    let _ = store.set(AUDIT_KEY, &all);
}

pub fn is_exempt_session(cfg: &GuardianConfig, id: &str) -> bool {
    cfg.exempt_sessions.iter().any(|x| x == id)
}

pub fn is_exempt_path(cfg: &GuardianConfig, p: &str) -> bool {
    let p_trimmed = p.trim();
    if p_trimmed.is_empty() {
        return false;
    }
    let p_path = Path::new(p_trimmed);
    cfg.exempt_paths.iter().any(|raw| {
        let x = raw.trim();
        if x.is_empty() {
            return false;
        }
        if x.starts_with("docker:") || p_trimmed.starts_with("docker:") {
            return p_trimmed == x;
        }
        let x_path = Path::new(x);
        if x_path.parent().is_none() {
            return false; // 拒绝根目录规则静默豁免整机
        }
        p_path == x_path || p_path.starts_with(x_path)
    })
}

pub fn is_exempt_proc(cfg: &GuardianConfig, name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    cfg.exempt_procs.iter().any(|x| !x.trim().is_empty() && low == x.trim().to_ascii_lowercase())
}

/// 记录磁盘采样并计算 5 分钟内的可用空间骤降量（字节）
fn record_disk_drop(history: &mut HashMap<String, VecDeque<(i64, u64)>>, mount: &str, now: i64, avail: u64) -> u64 {
    let q = history.entry(mount.to_string()).or_default();
    if q.back().is_some_and(|(t, _)| now.saturating_sub(*t) < 5_000) {
        if let Some(last) = q.back_mut() {
            // 保留桶起始时间戳与高水位，避免高频轮询推进时间戳导致滑窗归零
            last.1 = last.1.max(avail);
        }
    } else {
        q.push_back((now, avail));
    }
    while q.front().is_some_and(|(t, _)| now - *t > DISK_SPIKE_WINDOW_MS + 60_000) {
        q.pop_front();
    }
    // 取 5 分钟窗口内最高可用值与当前的差值
    let max_avail = q.iter().filter(|(t, _)| now - *t <= DISK_SPIKE_WINDOW_MS).map(|(_, a)| *a).max().unwrap_or(avail);
    max_avail.saturating_sub(avail)
}

// Linux PSI full 表示所有非空闲任务同时因内存停顿的时间比例。
// 仅作低内存时的附加保护，其他平台和缺失 PSI 时仍检查物理内存和 Swap。
fn memory_stalled() -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(data) = std::fs::read_to_string("/proc/pressure/memory") {
        return psi_stalled(&data);
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn psi_stalled(data: &str) -> bool {
    data.lines()
        .find_map(|line| line.strip_prefix("full "))
        .and_then(|line| line.split_whitespace().find_map(|v| v.strip_prefix("avg10=")))
        .and_then(|v| v.parse::<f64>().ok())
        .is_some_and(|pct| pct >= 1.0)
}

fn memory_severity(total: u64, avail: u64, swap: u64, used: u64, stalled: bool) -> Option<Severity> {
    if total == 0 {
        return None;
    }
    // Swap 只能缓冲短时压力，不能替代启动进程所需的物理内存。
    if avail < GIB || (avail < LOW_MEM_GUARD_BYTES && (stalled || swap.saturating_sub(used) < GIB)) {
        return Some(Severity::Critical);
    }
    if (avail < MEM_WALL_BYTES || avail < total.saturating_mul(8) / 100)
        && (swap == 0 || used >= swap.saturating_mul(4) / 10)
    {
        return Some(Severity::Warn);
    }
    None
}

impl HostSummary {
    fn memory_severity(&self) -> Option<Severity> {
        memory_severity(self.mem_total, self.mem_available, self.swap_total, self.swap_used, self.memory_stalled)
    }
}

impl DiskStat {
    fn severity(&self) -> Option<Severity> {
        if self.total == 0 || self.available >= DISK_WARN_BYTES.min(self.total.div_ceil(10)) {
            None
        } else if self.available < DISK_CRIT_BYTES.min(self.total.div_ceil(20)) {
            Some(Severity::Critical)
        } else {
            Some(Severity::Warn)
        }
    }
}

/// 纯函数：根据整机指标与会话态判定 4 类 AI-native 异常信号（绝不因正常高 CPU 告警）
pub fn detect_signals(
    now_ms: i64,
    host: &HostSummary,
    idle_sessions_heavy: &[(String, String, f32, u64)],
) -> Vec<AlertSignal> {
    let mut alerts = Vec::new();

    // 1. 内存撞墙：不防编译短时冲高，只防 OOM 撞墙
    if let Some(sev) = host.memory_severity() {
        alerts.push(AlertSignal {
            kind: SignalKind::MemoryWall,
            severity: sev,
            domain: Domain::Host,
            title: format!("设备可用内存偏低（剩余 {}）", fmt_bytes(host.mem_available)),
            detail: format!(
                "整机可用内存 {} / {}，Swap 已用 {} / {}{}",
                fmt_bytes(host.mem_available), fmt_bytes(host.mem_total),
                fmt_bytes(host.swap_used), fmt_bytes(host.swap_total),
                if host.memory_stalled { "，检测到内存停顿" } else { "" }
            ),
            detected_at: now_ms,
        });
    }

    // 2. 磁盘撞墙 & 3. 5 分钟失控写入
    for d in &host.disks {
        if let Some(sev) = d.severity() {
            alerts.push(AlertSignal {
                kind: SignalKind::DiskWall,
                severity: sev,
                domain: Domain::Host,
                title: format!("磁盘 {} 仅剩 {}", d.mount, fmt_bytes(d.available)),
                detail: format!("总容量 {}，可用空间低于安全线", fmt_bytes(d.total)),
                detected_at: now_ms,
            });
        }
        if d.drop_5m_bytes >= DISK_SPIKE_BYTES {
            alerts.push(AlertSignal {
                kind: SignalKind::DiskSpike,
                severity: Severity::Critical,
                domain: Domain::Host,
                title: format!("磁盘 {} 疑似失控写入（5 分钟骤降 {}）", d.mount, fmt_bytes(d.drop_5m_bytes)),
                detail: "短时间磁盘空间急速下降，请检查是否有死循环日志或异常临时文件写入".into(),
                detected_at: now_ms,
            });
        }
    }

    // 4. 无主空转（仅非 busy 会话的高占用，或整机严重过载且存在高占用外部进程）
    for (id, name, cpu, mem) in idle_sessions_heavy {
        if *cpu >= ORPHAN_CPU_PCT || *mem >= ORPHAN_MEM_BYTES {
            alerts.push(AlertSignal {
                kind: SignalKind::OrphanCpu,
                severity: Severity::Warn,
                domain: Domain::Looklook,
                title: format!("闲置会话「{name}」仍在高占用"),
                detail: format!("会话 {id} 已空闲，但子进程仍占用 CPU {:.0}% / 内存 {}", cpu, fmt_bytes(*mem)),
                detected_at: now_ms,
            });
        }
    }
    if let Some(load1) = host.load_1m {
        let cores = host.cores.max(1) as f64;
        if load1 > cores * 2.5 {
            if let Some(p) = host.top_external_procs.iter().find(|p| p.cpu_pct >= ORPHAN_CPU_PCT) {
                alerts.push(AlertSignal {
                    kind: SignalKind::OrphanCpu,
                    severity: Severity::Warn,
                    domain: Domain::Host,
                    title: format!("整机负载过高（Load {:.1}），外部进程 {} 持续高占", load1, p.name),
                    detail: format!("PID {} 占用 CPU {:.0}% / 内存 {}", p.pid, p.cpu_pct, fmt_bytes(p.mem_bytes)),
                    detected_at: now_ms,
                });
            }
        }
    }

    alerts
}

const CACHE_SUBS: &[&str] = &["target", ".next/cache", "node_modules/.cache", "__pycache__"];

fn registered_project_dirs(store: &Store) -> Vec<PathBuf> {
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .and_then(|p| std::fs::canonicalize(p).ok());
    let mut seen = HashSet::new();
    let mut project_dirs: Vec<PathBuf> = store
        .instances()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| std::fs::canonicalize(&r.workdir).ok())
        .filter(|p| {
            p.is_dir()
                && p.parent().is_some()
                && home_dir.as_ref().is_none_or(|h| h != p)
                && seen.insert(p.clone())
        })
        .collect();
    project_dirs.sort();
    project_dirs
}

/// 采集一次完整双域快照（LookLook 托管域 + 整机外部域）并生成结构化提案
pub async fn collect_snapshot(app: &App) -> ResourceSnapshot {
    let now_ms = crate::util::system_ms();
    let cfg = load_config(&app.store);
    let idle_list = idle_stop::list(&app.instances, &app.chat).await;
    let busy_sessions = idle_list.iter().filter(|i| i.busy).count();
    let idle_sessions = idle_list.len().saturating_sub(busy_sessions);

    // 采集 LookLook 进程树根，用于把 LookLook 进程与整机外部进程切分干净
    let roots = metrics::own_roots(&app.instances, &app.chat).await;
    let project_dirs = registered_project_dirs(&app.store);
    let home = app.paths.home.clone();
    let metrics_now = app.metrics.latest();
    let metrics_for_scan = metrics_now.clone();

    // 纯内存 sysinfo + 实时磁盘采样在 blocking 线程内快速完成，不执行任何外部子进程
    let (host, session_usage_map) = tokio::task::spawn_blocking(move || {
        scan_host_blocking(now_ms, &metrics_for_scan, &roots)
    })
    .await
    .unwrap_or_else(|_| {
        (
            HostSummary {
                mem_total: metrics_now.as_ref().map(|m| m.mem_total).unwrap_or(0),
                mem_used: metrics_now.as_ref().map(|m| m.mem_total.saturating_sub(m.mem_available)).unwrap_or(0),
                mem_available: metrics_now.as_ref().map(|m| m.mem_available).unwrap_or(0),
                swap_total: metrics_now.as_ref().map(|m| m.swap_total).unwrap_or(0),
                swap_used: metrics_now.as_ref().map(|m| m.swap_used).unwrap_or(0),
                cpu_pct: metrics_now.as_ref().map(|m| m.cpu as f32).unwrap_or(0.0),
                cores: metrics_now.as_ref().map(|m| m.cores.len().max(1)).unwrap_or(1),
                load_1m: metrics_now.as_ref().map(|m| m.load1),
                low_memory_guard: metrics_now.as_ref().is_none_or(|m| m.mem_total == 0 || m.mem_available < LOW_MEM_GUARD_BYTES),
                memory_stalled: memory_stalled(),
                disks: vec![],
                top_external_procs: vec![],
            },
            HashMap::new(),
        )
    });

    // 异步带超时扫描目录与 Docker 缓存，绝不阻塞 Tokio blocking 线程池
    let dir_candidates = scan_dirs_async(&home, &project_dirs, &cfg).await;
    let docker_candidates = if host.low_memory_guard {
        vec![]
    } else {
        scan_docker_async(&cfg).await
    };

    let mut proposals: Vec<ProposalItem> = Vec::new();
    let mut idle_heavy = Vec::new();

    // 1. LookLook 会话类提案（区分 L0 闲置可休眠 vs L2 正在忙碌）
    let protect_ms = i64::from(cfg.idle_protect_mins) * 60_000;
    for item in &idle_list {
        let (cpu, mem) = session_usage_map.get(&item.id).copied().unwrap_or((0.0, 0));
        let idle_ms = now_ms.saturating_sub(item.active_at).max(0);
        let idle_secs = (idle_ms / 1000) as u64;
        let exempt = is_exempt_session(&cfg, &item.id);
        let display = item.title.as_deref().filter(|s| !s.is_empty()).unwrap_or(&item.name);

        if !item.busy && (cpu >= ORPHAN_CPU_PCT || mem >= ORPHAN_MEM_BYTES) {
            idle_heavy.push((item.id.clone(), display.to_string(), cpu, mem));
        }

        if item.busy {
            // 正在忙碌的会话只在大内存占用时标 L2（供感知，绝不默认勾）
            if mem >= 512 * 1024 * 1024 {
                proposals.push(ProposalItem {
                    id: format!("session:{}", item.id),
                    level: Level::L2,
                    domain: Domain::Looklook,
                    title: format!("活跃会话「{display}」（正在运行）"),
                    detail: format!("正在执行任务，占用内存 {} / CPU {:.0}%，受红线保护不建议停止", fmt_bytes(mem), cpu),
                    recovery_cost: "停止会打断当前正在进行的任务".into(),
                    reclaim_bytes: mem,
                    action: None,
                    target: item.id.clone(),
                    hard_facts: HardFacts {
                        busy: Some(true),
                        idle_secs: Some(idle_secs),
                        session_id: Some(item.id.clone()),
                        ..Default::default()
                    },
                    default_checked: false,
                    exempted: exempt,
                });
            }
        } else if idle_ms >= protect_ms && mem >= 64 * 1024 * 1024 {
            proposals.push(ProposalItem {
                id: format!("session:{}", item.id),
                level: Level::L0,
                domain: Domain::Looklook,
                title: format!("热休眠闲置会话「{display}」"),
                detail: format!("已空闲 {}，当前后台占用 {}（CPU {:.0}%）", fmt_duration(idle_secs), fmt_bytes(mem), cpu),
                recovery_cost: "无损可逆：对话记录完整保留，下次点开自动续接".into(),
                reclaim_bytes: mem,
                action: Some(CleanActionKind::SleepIdleSession),
                target: item.id.clone(),
                hard_facts: HardFacts {
                    busy: Some(false),
                    idle_secs: Some(idle_secs),
                    session_id: Some(item.id.clone()),
                    ..Default::default()
                },
                default_checked: !exempt,
                exempted: exempt,
            });
        }
    }

    // 2. LookLook 自身缓存 + 项目构建缓存（已带 git_dirty 硬锁）
    proposals.extend(dir_candidates);

    // 3. 整机 Docker 缓存候选
    proposals.extend(docker_candidates);

    // 4. 整机外部高占用进程候选（L1/L2）
    for p in &host.top_external_procs {
        if p.mem_bytes < 512 * 1024 * 1024 && p.cpu_pct < ORPHAN_CPU_PCT {
            continue;
        }
        let exempt = is_exempt_proc(&cfg, &p.name)
            || p.exe_name.as_deref().is_some_and(|e| is_exempt_proc(&cfg, e));
        let is_system_critical = is_protected_system_proc(&p.name)
            || p.exe_name.as_deref().is_some_and(is_protected_system_proc);
        proposals.push(ProposalItem {
            id: format!("proc:{}", p.pid),
            level: if is_system_critical { Level::L2 } else { Level::L1 },
            domain: Domain::Host,
            title: format!("外部进程 {} (PID {})", p.name, p.pid),
            detail: format!("占用内存 {} / CPU {:.0}% · {}", fmt_bytes(p.mem_bytes), p.cpu_pct, clip_str(&p.cmdline, 120)),
            recovery_cost: if is_system_critical {
                "系统/核心服务进程，禁止一键终止".into()
            } else {
                "发送 SIGTERM 优雅停止；若是常驻服务请点「豁免」".into()
            },
            reclaim_bytes: p.mem_bytes,
            action: if is_system_critical { None } else { Some(CleanActionKind::StopExternalPid) },
            target: p.pid.to_string(),
            hard_facts: HardFacts {
                pid: Some(p.pid),
                proc_name: Some(p.name.clone()),
                proc_start_time: Some(p.start_time),
                ..Default::default()
            },
            default_checked: false, // 外部进程默认不勾选，避免误杀用户正常服务
            exempted: exempt,
        });
    }

    // 过滤/排序：未豁免优先，再按可回收体积降序
    proposals.sort_by(|a, b| a.exempted.cmp(&b.exempted).then(b.reclaim_bytes.cmp(&a.reclaim_bytes)));

    let alerts = detect_signals(now_ms, &host, &idle_heavy);
    let total_reclaimable_bytes = proposals
        .iter()
        .filter(|p| !p.exempted && p.level != Level::L2)
        .map(|p| p.reclaim_bytes)
        .sum();

    let snap = ResourceSnapshot {
        scanned_at: now_ms,
        host,
        busy_sessions,
        idle_sessions,
        alerts: alerts.clone(),
        proposals,
        total_reclaimable_bytes,
    };

    if let Ok(mut st) = state().lock() {
        st.active_alerts = alerts;
        st.last_snapshot = Some(snap.clone());
    }
    snap
}

fn collect_looklook_pids(sys: &System, roots: &metrics::Roots) -> (HashSet<u32>, HashMap<u32, Vec<u32>>) {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, p) in sys.processes() {
        if p.thread_kind().is_some() {
            continue;
        }
        if let Some(pp) = p.parent() {
            children.entry(pp.as_u32()).or_default().push(pid.as_u32());
        }
    }
    let mut looklook_pids: HashSet<u32> = HashSet::new();
    let me = std::process::id();
    collect_tree(&children, me, &mut looklook_pids);
    if let Some(m) = roots.mux {
        collect_tree(&children, m, &mut looklook_pids);
    }
    if let Some(t) = roots.termd {
        collect_tree(&children, t, &mut looklook_pids);
    }
    for (_, pid) in &roots.helpers {
        collect_tree(&children, *pid, &mut looklook_pids);
    }
    if let Some(pid) = roots.agy {
        collect_tree(&children, pid, &mut looklook_pids);
    }
    for s in &roots.sessions {
        for &r in &s.roots {
            if r != me {
                collect_tree(&children, r, &mut looklook_pids);
            }
        }
    }
    (looklook_pids, children)
}

fn monitor_mount(fs: &str, mount: &str, read_only: bool, has_macos_data: bool) -> bool {
    !read_only
        && !["tmpfs", "devtmpfs", "squashfs", "overlay", "proc", "sysfs", "efivarfs", "ramfs", "autofs", "devfs", "nullfs"].contains(&fs)
        && !mount.starts_with("/snap/")
        && !mount.starts_with("/boot/efi")
        && !(has_macos_data && mount == "/")
        && (!mount.starts_with("/System/Volumes/") || mount == "/System/Volumes/Data")
        && !mount.starts_with("/private/var/vm")
}

fn sample_live_disks(now_ms: i64) -> Vec<DiskStat> {
    let disks_list = Disks::new_with_refreshed_list();
    let has_macos_data = disks_list
        .iter()
        .any(|d| d.mount_point().to_string_lossy() == "/System/Volumes/Data");
    let mut seen_disks = HashSet::new();
    let mut disk_stats = Vec::new();
    if let Ok(mut st) = state().lock() {
        for d in disks_list.iter() {
            let fs = d.file_system().to_string_lossy().to_ascii_lowercase();
            let mount = d.mount_point().display().to_string();
            if !monitor_mount(&fs, &mount, d.is_read_only(), has_macos_data)
                || d.total_space() == 0
                || !seen_disks.insert((d.name().to_os_string(), d.total_space()))
            {
                continue;
            }
            let drop_5m_bytes = record_disk_drop(&mut st.disk_history, &mount, now_ms, d.available_space());
            disk_stats.push(DiskStat {
                mount,
                total: d.total_space(),
                available: d.available_space(),
                drop_5m_bytes,
            });
        }
    }
    disk_stats
}

fn scan_host_blocking(
    now_ms: i64,
    metrics_now: &Option<metrics::SampleDetail>,
    roots: &metrics::Roots,
) -> (HostSummary, HashMap<String, (f32, u64)>) {
    let mut guard = proc_sys().lock().unwrap_or_else(|e| e.into_inner());
    let (sys, last_refresh) = &mut *guard;
    let refresh_kind = ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .with_cmd(sysinfo::UpdateKind::Always)
        .with_exe(sysinfo::UpdateKind::Always);
    sys.refresh_memory();
    sys.refresh_cpu_all();
    // 1.5s 内复用已刷新进程表，避免高并发扫描串行持锁 sleep 200ms
    let need_refresh = match *last_refresh {
        None => {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
            true
        }
        Some(prev) => prev.elapsed() >= Duration::from_millis(1500),
    };
    if need_refresh {
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);
        *last_refresh = Some(Instant::now());
    }

    let cores = sys.cpus().len().max(1);
    let mem_total = sys.total_memory();
    let mem_available = sys.available_memory();
    let mem_used = mem_total.saturating_sub(mem_available);
    let swap_total = sys.total_swap();
    let swap_used = sys.used_swap();
    let low_memory_guard = mem_total == 0 || mem_available < LOW_MEM_GUARD_BYTES;

    let (looklook_pids, children) = collect_looklook_pids(sys, roots);
    let me = std::process::id();

    let mut session_usage: HashMap<String, (f32, u64)> = HashMap::new();
    for s in &roots.sessions {
        let mut spids = HashSet::new();
        for &r in &s.roots {
            if r != me {
                collect_tree(&children, r, &mut spids);
            }
        }
        let mut cpu = 0.0f32;
        let mut mem = 0u64;
        for pid in &spids {
            if let Some(p) = sys.process(sysinfo::Pid::from_u32(*pid)) {
                cpu += p.cpu_usage() / cores as f32;
                mem = mem.saturating_add(p.memory());
            }
        }
        session_usage.insert(s.id.clone(), (cpu, mem));
    }

    // 整机外部 Top 进程（排除 LookLook 自身进程树，脱敏命令行防密钥外泄）
    let mut external_procs: Vec<ExternalProc> = sys
        .processes()
        .iter()
        .filter(|(pid, p)| p.thread_kind().is_none() && !looklook_pids.contains(&pid.as_u32()))
        .map(|(pid, p)| {
            let raw_cmd = p.cmd().iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>().join(" ");
            let name = sanitize_inline(&p.name().to_string_lossy());
            let exe_name = p
                .exe()
                .and_then(|e| e.file_name())
                .map(|s| {
                    let clean = sanitize_inline(&s.to_string_lossy());
                    clean.strip_suffix(" (deleted)").unwrap_or(&clean).to_string()
                })
                .filter(|s| !s.is_empty());
            let cmdline = if raw_cmd.is_empty() {
                name.clone()
            } else {
                sanitize_cmdline(&raw_cmd)
            };
            ExternalProc {
                pid: pid.as_u32(),
                name,
                exe_name,
                cmdline,
                cpu_pct: p.cpu_usage() / cores as f32,
                mem_bytes: p.memory(),
                start_time: p.start_time(),
            }
        })
        .collect();
    drop(guard);

    external_procs.sort_by(|a, b| b.mem_bytes.cmp(&a.mem_bytes).then(b.cpu_pct.total_cmp(&a.cpu_pct)));
    external_procs.truncate(8);

    let disk_stats = sample_live_disks(now_ms);
    let summary = HostSummary {
        mem_total,
        mem_used,
        mem_available,
        swap_total,
        swap_used,
        cpu_pct: metrics_now.as_ref().map(|m| m.cpu as f32).unwrap_or(0.0),
        cores,
        load_1m: metrics_now.as_ref().map(|m| m.load1),
        low_memory_guard,
        memory_stalled: memory_stalled(),
        disks: disk_stats,
        top_external_procs: external_procs,
    };
    (summary, session_usage)
}

async fn scan_dirs_async(home: &Path, project_dirs: &[PathBuf], cfg: &GuardianConfig) -> Vec<ProposalItem> {
    let mut dir_proposals = Vec::new();
    let versions_dir = home.join("versions");
    let home_check = home.to_path_buf();
    let removable = tokio::task::spawn_blocking(move || crate::versions::has_removable(&home_check))
        .await
        .unwrap_or(false);
    if removable {
        let old_ver_bytes = dir_size_accurate(&versions_dir, 4000, None).await;
        if old_ver_bytes >= 128 * 1024 * 1024 {
            let p_str = versions_dir.display().to_string();
            let exempt = is_exempt_path(cfg, &p_str);
            dir_proposals.push(ProposalItem {
                id: "looklook:cache".into(),
                level: Level::L0,
                domain: Domain::Looklook,
                title: "清理 LookLook 旧版本与临时缓存".into(),
                detail: format!("数据目录 {} 下旧版本包与临时文件占用约 {}", p_str, fmt_bytes(old_ver_bytes)),
                recovery_cost: "无损可逆：仅清理未在运行的历史版本和过期临时文件".into(),
                reclaim_bytes: old_ver_bytes / 2, // 保守估计，保留当前运行版本
                action: Some(CleanActionKind::CleanLooklookCache),
                target: p_str.clone(),
                hard_facts: HardFacts {
                    path: Some(p_str),
                    ..Default::default()
                },
                default_checked: !exempt,
                exempted: exempt,
            });
        }
    }

    // 有限并发（最多 6 路）+ 单项目 4s 子超时 + 总体 8s 预算 + 协作取消标志
    let sem = Arc::new(tokio::sync::Semaphore::new(6));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut join_set = tokio::task::JoinSet::new();
    for proj in project_dirs.iter().take(24).cloned() {
        let sem_c = sem.clone();
        let cfg_c = cfg.clone();
        let cancel_c = cancel.clone();
        join_set.spawn(async move {
            let Ok(_permit) = sem_c.acquire_owned().await else {
                return Vec::new();
            };
            if cancel_c.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let proj_cancel = Arc::new(AtomicBool::new(false));
            let res = tokio::time::timeout(Duration::from_secs(4), async {
                let dirty = is_git_dirty_async(&proj).await;
                let proj_name = proj
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| proj.display().to_string());
                let mut items = Vec::new();
                for sub in CACHE_SUBS {
                    if cancel_c.load(Ordering::Relaxed) || proj_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let cache_dir = proj.join(sub);
                    if !cache_dir.is_dir() {
                        continue;
                    }
                    let bytes = dir_size_accurate(&cache_dir, 8000, Some(cancel_c.clone())).await;
                    if bytes < 200 * 1024 * 1024 {
                        continue;
                    }
                    let p_str = cache_dir.display().to_string();
                    let exempt = is_exempt_path(&cfg_c, &p_str);
                    let level = if dirty { Level::L2 } else { Level::L1 };
                    items.push(ProposalItem {
                        id: format!("cache:{p_str}"),
                        level,
                        domain: Domain::Looklook,
                        title: format!("清理项目「{proj_name}」的 {sub} 构建缓存"),
                        detail: if dirty {
                            format!("占用 {}，但所在项目存在未提交 Git 改动，已按红线锁为 L2", fmt_bytes(bytes))
                        } else {
                            format!("占用 {}，所在项目 Git 工作区干净", fmt_bytes(bytes))
                        },
                        recovery_cost: "可重建：下次编译时会自动重新生成（首次编译会稍慢）".into(),
                        reclaim_bytes: bytes,
                        action: if dirty { None } else { Some(CleanActionKind::CleanWorktreeCache) },
                        target: p_str.clone(),
                        hard_facts: HardFacts {
                            git_dirty: Some(dirty),
                            path: Some(p_str),
                            ..Default::default()
                        },
                        default_checked: !dirty && !exempt,
                        exempted: exempt,
                    });
                }
                items
            })
            .await;
            proj_cancel.store(true, Ordering::Relaxed);
            res.unwrap_or_default()
        });
    }
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(res) = join_set.join_next().await {
            if let Ok(items) = res {
                dir_proposals.extend(items);
            }
        }
    })
    .await;
    cancel.store(true, Ordering::Relaxed);
    join_set.abort_all();
    dir_proposals
}

async fn scan_docker_async(cfg: &GuardianConfig) -> Vec<ProposalItem> {
    let mut docker_proposals = Vec::new();
    if let Some((build_bytes, img_bytes)) = probe_docker_df_async().await {
        if build_bytes >= 512 * 1024 * 1024 {
            let exempt = is_exempt_path(cfg, "docker:build_cache");
            docker_proposals.push(ProposalItem {
                id: "host:docker_builder".into(),
                level: Level::L1,
                domain: Domain::Host,
                title: "清理整机 Docker Buildx 构建缓存".into(),
                detail: format!("可回收 Docker 构建缓存约 {}", fmt_bytes(build_bytes)),
                recovery_cost: "可重建：仅清理构建层缓存，不影响运行中容器与数据卷".into(),
                reclaim_bytes: build_bytes,
                action: Some(CleanActionKind::DockerBuilderPrune),
                target: "docker:build_cache".into(),
                hard_facts: HardFacts::default(),
                default_checked: !exempt,
                exempted: exempt,
            });
        }
        if img_bytes >= 512 * 1024 * 1024 {
            let exempt = is_exempt_path(cfg, "docker:dangling_images");
            docker_proposals.push(ProposalItem {
                id: "host:docker_images".into(),
                level: Level::L1,
                domain: Domain::Host,
                title: "清理整机 Docker 悬空镜像".into(),
                detail: format!("可回收未被引用的 Docker 镜像约 {}", fmt_bytes(img_bytes)),
                recovery_cost: "仅清理悬空/无标签镜像，不删除任何容器或数据卷".into(),
                reclaim_bytes: img_bytes,
                action: Some(CleanActionKind::DockerImagePrune),
                target: "docker:dangling_images".into(),
                hard_facts: HardFacts::default(),
                default_checked: !exempt,
                exempted: exempt,
            });
        }
    }
    docker_proposals
}

fn collect_tree(children: &HashMap<u32, Vec<u32>>, root: u32, out: &mut HashSet<u32>) {
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        if out.insert(p) {
            if let Some(cs) = children.get(&p) {
                stack.extend(cs.iter().copied());
            }
        }
    }
}

fn is_protected_system_proc(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "systemd", "init", "launchd", "kernel", "sshd", "dockerd", "containerd", "postgres", "postgresql", "postmaster", "postgres.bin", "mysqld", "mysqld_safe", "mariadbd", "redis-server", "mongod", "nginx", "caddy", "looklook",
    ]
    .iter()
    .any(|p| low == *p || low.starts_with(&format!("{p}-")))
}

/// 异步带超时检查目录所在 Git 仓库是否有未提交改动（无法确认或超时保守返回 true 以防误删）
pub async fn is_git_dirty_async(dir: &Path) -> bool {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(["status", "--porcelain"]).current_dir(dir).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    match tokio::time::timeout(Duration::from_secs(4), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => !out.stdout.is_empty(),
        _ => true,
    }
}

/// Unix 优先使用带 3 秒超时的 `du -sk` 获取准确目录体积，失败或非 Unix 时回退到有限遍历
async fn dir_size_accurate(root: &Path, fallback_max_entries: usize, cancel: Option<Arc<AtomicBool>>) -> u64 {
    if !root.is_dir() {
        return 0;
    }
    #[cfg(unix)]
    {
        let mut cmd = tokio::process::Command::new("du");
        cmd.args(["-sk", "--"]).arg(root).kill_on_drop(true);
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(3), cmd.output()).await {
            if out.status.success() {
                if let Some(kb) = String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    return kb.saturating_mul(1024);
                }
            }
        }
    }
    if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
        return 0;
    }
    let root_owned = root.to_path_buf();
    tokio::task::spawn_blocking(move || dir_size_capped(&root_owned, fallback_max_entries, cancel.as_deref()))
        .await
        .unwrap_or(0)
}

fn dir_size_capped(root: &Path, max_entries: usize, cancel: Option<&AtomicBool>) -> u64 {
    if !root.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let mut visited = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return total;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            visited += 1;
            if visited > max_entries || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return total;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push(entry.path());
            }
        }
    }
    total
}

async fn probe_docker_df_async() -> Option<(u64, u64)> {
    let mut cmd = tokio::process::Command::new("docker");
    cmd.args(["system", "df", "--format", "{{json .}}"]).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(4), cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut build_bytes = 0u64;
    let mut img_bytes = 0u64;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ty = v["Type"].as_str().unwrap_or("");
        let reclaim = v["Reclaimable"].as_str().unwrap_or("");
        let parsed = parse_human_bytes(reclaim);
        if ty.eq_ignore_ascii_case("Build Cache") {
            build_bytes = parsed;
        } else if ty.eq_ignore_ascii_case("Images") {
            img_bytes = parsed;
        }
    }
    Some((build_bytes, img_bytes))
}

/// 解析 Docker `Reclaimable` 字段（如 `"34.2GB (98%)"` 或 `"512MB"`）
pub fn parse_human_bytes(s: &str) -> u64 {
    let token = s.split_whitespace().next().unwrap_or("");
    let idx = token.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(token.len());
    let num: f64 = token[..idx].parse().unwrap_or(0.0);
    let unit = token[idx..].to_ascii_uppercase();
    let mult: f64 = match unit.as_str() {
        "B" | "" => 1.0,
        "KB" | "K" | "KIB" => 1024.0,
        "MB" | "M" | "MIB" => 1024.0 * 1024.0,
        "GB" | "G" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "TB" | "T" | "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (num * mult).max(0.0) as u64
}

/// 解析 `docker ... prune` 标准输出中的 `Total reclaimed space: <size>` / `Total: <size>`
pub fn parse_docker_reclaimed(stdout: &str) -> u64 {
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        for prefix in ["Total reclaimed space:", "Total:"] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                return parse_human_bytes(rest.trim());
            }
        }
    }
    0
}

fn neutralize_tag_ci(s: &str, needle_lower: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let nlen = needle_lower.len();
    let mut i = 0;
    while i < bytes.len() {
        if i + nlen <= bytes.len()
            && s.is_char_boundary(i)
            && s.is_char_boundary(i + nlen)
            && s[i..i + nlen].eq_ignore_ascii_case(needle_lower)
        {
            out.push_str(replacement);
            i += nlen;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// 单行安全清洗：折叠换行并大小写无关地中和事件标签，防止外部进程名破坏 `<looklook-event>` 边界
pub fn sanitize_inline(s: &str) -> String {
    let flat = s.replace(['\r', '\n'], " ");
    let s1 = neutralize_tag_ci(&flat, "</looklook-event", "</looklook\u{2011}event");
    let s2 = neutralize_tag_ci(&s1, "<looklook-event", "<looklook\u{2011}event");
    s2.trim().to_string()
}

fn is_secret_key(raw_key: &str) -> bool {
    const NON_SECRET_KEYS: &[&str] = &[
        "public-key", "public_key", "pubkey", "sort-key", "sort_key",
        "primary-key", "primary_key", "foreign-key", "foreign_key",
        "cache-key", "cache_key", "partition-key", "partition_key",
    ];
    const SECRET_KEYS: &[&str] = &[
        "token", "api-key", "apikey", "api_key", "key", "secret",
        "password", "passwd", "pwd", "auth", "bearer", "cookie",
        "authorization", "x-api-key", "x_api_key",
    ];
    let k = raw_key
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '"' | '\'' | '{' | '[' | ','))
        .to_ascii_lowercase();
    if k.is_empty() || NON_SECRET_KEYS.iter().any(|nk| k == *nk) {
        return false;
    }
    SECRET_KEYS
        .iter()
        .any(|sk| k == *sk || k.ends_with(&format!("_{sk}")) || k.ends_with(&format!("-{sk}")))
}

fn redact_kv_pairs(s: &str) -> (String, bool) {
    let mut changed = false;
    let parts: Vec<String> = s
        .split('&')
        .map(|pair| {
            if let Some(eq) = pair.find('=') {
                if is_secret_key(&pair[..eq]) {
                    changed = true;
                    return format!("{}=[REDACTED]", &pair[..eq]);
                }
            }
            pair.to_string()
        })
        .collect();
    (parts.join("&"), changed)
}

fn redact_url_query(url: &str) -> String {
    let (without_frag, frag_opt) = match url.find('#') {
        Some(f) => (&url[..f], Some(&url[f + 1..])),
        None => (url, None),
    };
    let mut changed = false;
    let base_redacted = if let Some(q_pos) = without_frag.find('?') {
        let (base, query) = without_frag.split_at(q_pos + 1);
        let (q_out, q_chg) = redact_kv_pairs(query);
        changed |= q_chg;
        format!("{base}{q_out}")
    } else {
        without_frag.to_string()
    };
    let frag_redacted = frag_opt.map(|frag| {
        if frag.contains('=') {
            let (f_out, f_chg) = redact_kv_pairs(frag);
            changed |= f_chg;
            f_out
        } else {
            frag.to_string()
        }
    });
    if !changed {
        return url.to_string();
    }
    match frag_redacted {
        Some(f) => format!("{base_redacted}#{f}"),
        None => base_redacted,
    }
}

fn find_unescaped_quote(s: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return Some(idx);
        }
    }
    None
}

fn redact_json_secrets(token: &str) -> String {
    if !token.contains(':') || (!token.contains('"') && !token.contains('\'')) {
        return token.to_string();
    }
    let mut out = String::with_capacity(token.len());
    let mut rest = token;
    while let Some(colon) = rest.find(':') {
        let before = &rest[..colon];
        let key_start = before.rfind(|c: char| matches!(c, '{' | ',' | '[')).map(|i| i + 1).unwrap_or(0);
        let key_part = &before[key_start..];
        out.push_str(before);
        out.push(':');
        let after = &rest[colon + 1..];
        if is_secret_key(key_part) {
            let trimmed = after.trim_start();
            let ws_len = after.len() - trimmed.len();
            out.push_str(&after[..ws_len]);
            if let Some(quote) = trimmed.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let val_rest = &trimmed[quote.len_utf8()..];
                if let Some(end_q) = find_unescaped_quote(val_rest, quote) {
                    out.push(quote);
                    out.push_str("[REDACTED]");
                    out.push(quote);
                    rest = &val_rest[end_q + quote.len_utf8()..];
                    continue;
                }
            }
            let end_val = trimmed.find(|c: char| matches!(c, ',' | '}' | ']')).unwrap_or(trimmed.len());
            out.push_str("[REDACTED]");
            rest = &trimmed[end_val..];
        } else {
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// 保留引号与转义的轻量命令行分词器，防止带空格的引号值/JSON/HTTP头被拆散漏脱敏
fn tokenize_cmdline(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in cmd.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            cur.push(ch);
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            cur.push(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn is_short_p_password_cmd(first_token: &str) -> bool {
    let base = Path::new(first_token.trim_matches(|c: char| matches!(c, '"' | '\'')))
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        base.as_str(),
        "mysql" | "mariadb" | "mysqldump" | "redis-cli" | "mongosh" | "mongo" | "7z" | "7za" | "zip" | "unzip" | "gpg" | "openssl" | "sshpass"
    )
}

fn redact_header_value(raw: &str) -> Option<(String, bool)> {
    let stripped = raw.trim_matches(|c: char| matches!(c, '"' | '\''));
    let colon = stripped.find(':')?;
    let hdr = &stripped[..colon];
    if hdr.is_empty() || hdr.contains('{') || !is_secret_key(hdr) {
        return None;
    }
    let val = stripped[colon + 1..].trim();
    if val.is_empty() {
        return Some((raw.to_string(), true));
    }
    let val_low = val.to_ascii_lowercase();
    if matches!(val_low.as_str(), "bearer" | "basic" | "token") {
        // 如 `"Authorization:Bearer`（冒号后仅认证方案名，实际 token 在下一个词）
        return Some((format!("{hdr}:[REDACTED]"), true));
    }
    Some((format!("{hdr}:[REDACTED]"), false))
}

/// 脱敏命令行中的常见密钥/口令参数、HTTP 头、JSON 凭据与 URL 凭据，防止外泄到快照或 LLM 上下文
pub fn sanitize_cmdline(cmd: &str) -> String {
    let tokens = tokenize_cmdline(cmd);
    let allow_short_p = tokens.first().is_some_and(|t| is_short_p_password_cmd(t));
    let mut out = Vec::with_capacity(tokens.len());
    let mut redact_next = false;
    for raw in tokens {
        let low = raw.to_ascii_lowercase();
        let low_unquoted = low.trim_matches(|c: char| matches!(c, '"' | '\''));
        if redact_next {
            if matches!(low_unquoted, "bearer" | "basic" | "token") {
                out.push(raw);
                continue; // 保留认证方案名，继续脱敏后面的凭据
            }
            out.push("[REDACTED]".to_string());
            redact_next = false;
            continue;
        }
        // URL 内嵌凭据 + Query/Fragment 脱敏（scheme://user:pass@host?token=xxx#access_token=yyy）
        if let Some(scheme_pos) = raw.find("://") {
            let after_scheme = &raw[scheme_pos + 3..];
            let mut sanitized = if let Some(at_pos) = after_scheme.rfind('@') {
                let host_part = &after_scheme[at_pos + 1..];
                format!("{}://[REDACTED]@{}", &raw[..scheme_pos], host_part)
            } else {
                raw.clone()
            };
            sanitized = redact_url_query(&sanitized);
            out.push(sanitized);
            continue;
        }
        // curl -u user:pass / --user user:pass / --user=user:pass
        if raw == "-u" || low == "--user" {
            out.push(raw);
            redact_next = true;
            continue;
        }
        if low.starts_with("--user=") || (raw.starts_with("-u") && raw.len() > 2 && raw.contains(':')) {
            let prefix = if low.starts_with("--user=") { "--user=" } else { "-u" };
            out.push(format!("{prefix}[REDACTED]"));
            continue;
        }
        // 仅对已知把 -p 当密码参数的命令脱敏，避免误伤 -port/-pid/-path/-print 或 ssh -p 2222
        if allow_short_p {
            if raw == "-p" {
                out.push(raw);
                redact_next = true;
                continue;
            }
            if raw.starts_with("-p") && raw.len() > 2 && !raw.starts_with("--") {
                out.push("-p[REDACTED]".to_string());
                continue;
            }
        }
        // --header="Authorization: Bearer tok" / -H="Cookie: ..."
        if let Some(eq_pos) = raw.find('=') {
            let lhs = low[..eq_pos].trim_start_matches('-');
            if matches!(lhs, "header" | "h") {
                if let Some((redacted_hdr, need_next)) = redact_header_value(&raw[eq_pos + 1..]) {
                    out.push(format!("{}={redacted_hdr}", &raw[..eq_pos]));
                    redact_next = need_next;
                    continue;
                }
            }
        }
        // HTTP 请求头：Authorization: / X-Api-Key: / Cookie:
        if let Some((redacted_hdr, need_next)) = redact_header_value(&raw) {
            out.push(redacted_hdr);
            redact_next = need_next;
            continue;
        }
        // JSON 内联凭据：{"api_key":"sk-..."} 或 {"api_key": "sk-..."}
        if raw.contains(':') && (raw.contains('"') || raw.contains('\'')) {
            let redacted = redact_json_secrets(&raw);
            if redacted != raw {
                out.push(redacted);
                continue;
            }
        }
        // --flag=value 或 KEY=value
        if let Some(eq_pos) = raw.find('=') {
            if is_secret_key(&raw[..eq_pos]) {
                out.push(format!("{}=[REDACTED]", &raw[..eq_pos]));
                continue;
            }
        }
        // --token <next> / Bearer <next>
        if (raw.starts_with('-') && is_secret_key(&raw)) || low_unquoted == "bearer" {
            out.push(raw);
            redact_next = true;
            continue;
        }
        out.push(redact_url_query(&raw));
    }
    sanitize_inline(&out.join(" "))
}

/// 校验路径语法是否允许作为 `CleanWorktreeCache` 的安全目标（拒绝 `..` 路径穿越）
pub fn is_safe_cache_path(path: &Path) -> bool {
    if !path.is_absolute() || path.components().count() < 3 {
        return false;
    }
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let s = path.to_string_lossy();
    s.ends_with("/target")
        || s.ends_with("\\target")
        || s.ends_with("/.next/cache")
        || s.ends_with("\\.next\\cache")
        || s.ends_with("/node_modules/.cache")
        || s.ends_with("\\node_modules\\.cache")
        || s.ends_with("/__pycache__")
        || s.ends_with("\\__pycache__")
}

/// 校验目标路径位于已登记项目目录内、无符号链接逃逸，并返回 `(canonical_project_root, canonical_cache_target)`
fn resolve_verified_cache_target(target: &Path, project_dirs: &[PathBuf]) -> Result<(PathBuf, PathBuf), String> {
    if !is_safe_cache_path(target) {
        return Err("拒绝：路径不在允许的构建缓存白名单中".into());
    }
    let meta = std::fs::symlink_metadata(target).map_err(|e| format!("目标目录不可访问: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("拒绝：目标为符号链接或非目录".into());
    }
    let canonical_target = std::fs::canonicalize(target).map_err(|e| format!("无法解析真实路径: {e}"))?;
    for proj in project_dirs {
        let Ok(canonical_proj) = std::fs::canonicalize(proj) else { continue };
        for sub in CACHE_SUBS {
            let expected = canonical_proj.join(sub);
            if expected == canonical_target {
                // 额外确认中间目录（如 .next / node_modules）本身不是符号链接
                let mut cur = canonical_proj.clone();
                let mut symlink_found = false;
                for comp in Path::new(sub).components() {
                    cur.push(comp);
                    if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
                        symlink_found = true;
                        break;
                    }
                }
                if symlink_found {
                    return Err("拒绝：缓存路径包含符号链接组件".into());
                }
                return Ok((canonical_proj, canonical_target));
            }
        }
    }
    Err("拒绝：路径不属于已登记 LookLook 项目的白名单缓存目录".into())
}

fn should_emit_shadow(st: &mut RuntimeState, now_ms: i64, sig: &[(String, String)]) -> bool {
    if st.last_shadow_sig == sig && now_ms.saturating_sub(st.last_shadow_ms) < ALERT_COOLDOWN_MS {
        return false;
    }
    st.last_shadow_ms = now_ms;
    st.last_shadow_sig = sig.to_vec();
    true
}

fn should_run_auto_l0(st: &mut RuntimeState, now_ms: i64, sig: &[(String, String)]) -> bool {
    if st.last_auto_l0_sig == sig && now_ms.saturating_sub(st.last_auto_l0_ms) < ALERT_COOLDOWN_MS {
        return false;
    }
    st.last_auto_l0_ms = now_ms;
    st.last_auto_l0_sig = sig.to_vec();
    true
}

/// 确定性白名单执行器：二次校验红线 + 前后复测释放量 + 记录审计流水
pub async fn execute_actions(app: &App, source: &str, items: &[ExecuteItem]) -> ExecuteOutcome {
    let cfg = load_config(&app.store);
    let before_mem = sample_avail_mem();
    let before_disk = sample_root_avail_disk(&app.paths.home);
    let now_ms = crate::util::system_ms();
    let project_dirs = registered_project_dirs(&app.store);
    let mut results = Vec::new();

    for it in items {
        let mut entry = AuditEntry {
            at: now_ms,
            source: source.to_string(),
            action: format!("{:?}", it.action),
            target: it.target.clone(),
            title: if it.title.is_empty() { it.target.clone() } else { it.title.clone() },
            ok: false,
            shadow: false,
            estimated_bytes: it.estimated_bytes,
            actual_reclaimed_bytes: 0,
            note: String::new(),
        };

        match it.action {
            CleanActionKind::SleepIdleSession => {
                if is_exempt_session(&cfg, &it.target) {
                    entry.note = "会话在豁免清单中，已跳过".into();
                } else {
                    let idle = idle_stop::list(&app.instances, &app.chat).await;
                    if let Some(s) = idle.iter().find(|x| x.id == it.target) {
                        let protect_ms = i64::from(cfg.idle_protect_mins) * 60_000;
                        let enforce_protect = source == "l0_auto" || source == "assistant";
                        if s.busy {
                            entry.note = "二次校验发现会话正在运行（busy），已拒绝停止".into();
                        } else if enforce_protect && now_ms.saturating_sub(s.active_at) < protect_ms {
                            entry.note = format!("会话仍在 {} 分钟空闲保护窗口内，已拒绝自动休眠", cfg.idle_protect_mins);
                        } else {
                            let n = idle_stop::stop_if_idle(&app.instances, &app.chat, std::slice::from_ref(&it.target)).await;
                            entry.ok = n > 0;
                            entry.actual_reclaimed_bytes = 0; // 内存释放由整机前后差值 mem_freed_bytes 体现
                            entry.note = if entry.ok {
                                "已热休眠（对话完整保留，内存释放以整机复测为准）".into()
                            } else {
                                "会话已停止、转为忙碌或无法休眠".into()
                            };
                        }
                    } else {
                        entry.note = "会话不在运行中".into();
                    }
                }
            }
            CleanActionKind::CleanLooklookCache => {
                let versions_dir = app.paths.home.join("versions");
                let v_str = versions_dir.display().to_string();
                if is_exempt_path(&cfg, &v_str) {
                    entry.note = "路径在豁免清单中，已跳过".into();
                } else {
                    let before_ver = dir_size_accurate(&versions_dir, 20000, None).await;
                    let home = app.paths.home.clone();
                    let cleaned = tokio::task::spawn_blocking(move || crate::versions::cleanup(&home, crate::versions::in_use)).await;
                    match cleaned {
                        Ok(c) => {
                            let after_ver = dir_size_accurate(&versions_dir, 20000, None).await;
                            let freed = before_ver.saturating_sub(after_ver);
                            entry.ok = !c.removed.is_empty();
                            entry.actual_reclaimed_bytes = freed;
                            entry.note = if c.removed.is_empty() {
                                "没有可清理的旧版本目录".into()
                            } else {
                                format!("已清理 {} 个旧版本目录，实测释放 {}", c.removed.len(), fmt_bytes(freed))
                            };
                        }
                        Err(e) => entry.note = format!("清理失败: {e}"),
                    }
                }
            }
            CleanActionKind::CleanWorktreeCache => {
                let p = PathBuf::from(&it.target);
                if is_exempt_path(&cfg, &it.target) {
                    entry.note = "路径在豁免清单中，已跳过".into();
                } else {
                    let p_verify = p.clone();
                    let dirs_verify = project_dirs.clone();
                    let verified = tokio::task::spawn_blocking(move || resolve_verified_cache_target(&p_verify, &dirs_verify))
                        .await
                        .unwrap_or_else(|e| Err(format!("校验失败: {e}")));
                    match verified {
                        Err(reason) => entry.note = reason,
                        Ok((canonical_root, canonical_target)) => {
                            if is_exempt_path(&cfg, &canonical_target.display().to_string())
                                || is_exempt_path(&cfg, &canonical_root.display().to_string())
                            {
                                entry.note = "路径在豁免清单中，已跳过".into();
                            } else {
                                let dirty = is_git_dirty_async(&canonical_root).await;
                                if dirty {
                                    entry.note = "二次校验发现项目存在未提交 Git 改动（或 Git 检查超时），红线拦截".into();
                                } else {
                                    let before = dir_size_accurate(&canonical_target, 20000, None).await;
                                    let p_reverify = p.clone();
                                    let dirs_reverify = project_dirs.clone();
                                    let expected_target = canonical_target.clone();
                                    let res = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
                                        let (_, re_target) = resolve_verified_cache_target(&p_reverify, &dirs_reverify)
                                            .map_err(|msg| std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg))?;
                                        if re_target != expected_target {
                                            return Err(std::io::Error::new(
                                                std::io::ErrorKind::PermissionDenied,
                                                "target path changed during verification",
                                            ));
                                        }
                                        std::fs::remove_dir_all(&re_target).map(|_| before)
                                    })
                                    .await;
                                    match res {
                                        Ok(Ok(freed)) => {
                                            entry.ok = true;
                                            entry.actual_reclaimed_bytes = freed;
                                            entry.note = format!("已清理构建缓存，实测释放 {}", fmt_bytes(freed));
                                        }
                                        Ok(Err(e)) => entry.note = format!("删除失败: {e}"),
                                        Err(e) => entry.note = format!("任务失败: {e}"),
                                    }
                                }
                            }
                        }
                    }
                }
            }
            CleanActionKind::DockerBuilderPrune => {
                if is_exempt_path(&cfg, "docker:build_cache") {
                    entry.note = "Docker 构建缓存在豁免清单中，已跳过".into();
                } else {
                    let out = run_simple_cmd("docker", &["builder", "prune", "-f"]).await;
                    match out {
                        Ok(msg) => {
                            let freed = parse_docker_reclaimed(&msg);
                            entry.ok = true;
                            entry.actual_reclaimed_bytes = freed;
                            entry.note = if freed > 0 {
                                format!("已执行 docker builder prune，实测回收 {}", fmt_bytes(freed))
                            } else if msg.is_empty() {
                                "已执行 docker builder prune".into()
                            } else {
                                clip_str(&msg, 120)
                            };
                        }
                        Err(e) => entry.note = e,
                    }
                }
            }
            CleanActionKind::DockerImagePrune => {
                if is_exempt_path(&cfg, "docker:dangling_images") {
                    entry.note = "Docker 悬空镜像在豁免清单中，已跳过".into();
                } else {
                    let out = run_simple_cmd("docker", &["image", "prune", "-f"]).await;
                    match out {
                        Ok(msg) => {
                            let freed = parse_docker_reclaimed(&msg);
                            entry.ok = true;
                            entry.actual_reclaimed_bytes = freed;
                            entry.note = if freed > 0 {
                                format!("已执行 docker image prune，实测回收 {}", fmt_bytes(freed))
                            } else if msg.is_empty() {
                                "已执行 docker image prune".into()
                            } else {
                                clip_str(&msg, 120)
                            };
                        }
                        Err(e) => entry.note = e,
                    }
                }
            }
            CleanActionKind::StopExternalPid => {
                let pid = it.target.parse::<u32>().ok();
                if let Some(pid) = pid {
                    if pid == std::process::id() || pid <= 1 {
                        entry.note = "拒绝停止系统核心或客户端自身进程".into();
                    } else {
                        let roots = metrics::own_roots(&app.instances, &app.chat).await;
                        let cfg_check = cfg.clone();
                        let exp_name = it.expected_name.clone();
                        let exp_start = it.expected_start_time;
                        let res = tokio::task::spawn_blocking(move || {
                            terminate_pid(pid, &roots, &cfg_check, exp_name.as_deref(), exp_start)
                        })
                        .await;
                        match res {
                            Ok(Ok(())) => {
                                entry.ok = true;
                                entry.actual_reclaimed_bytes = 0; // 内存释放由整机前后差值体现
                                entry.note = format!("已向 PID {pid} 发送 SIGTERM 优雅停止信号");
                            }
                            Ok(Err(e)) => entry.note = e,
                            Err(e) => entry.note = e.to_string(),
                        }
                    }
                } else {
                    entry.note = "无效的 PID".into();
                }
            }
        }
        results.push(entry);
    }

    append_audit(&app.store, &results);
    let after_mem = sample_avail_mem();
    let after_disk = sample_root_avail_disk(&app.paths.home);
    ExecuteOutcome {
        results,
        mem_freed_bytes: (after_mem as i64) - (before_mem as i64),
        disk_freed_bytes: (after_disk as i64) - (before_disk as i64),
    }
}

async fn run_simple_cmd(bin: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .map_err(|_| "命令执行超时".to_string())?
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn terminate_pid(
    pid: u32,
    roots: &metrics::Roots,
    cfg: &GuardianConfig,
    expected_name: Option<&str>,
    expected_start_time: Option<u64>,
) -> Result<(), String> {
    let Some(exp_name) = expected_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err("拒绝停止：缺少进程名校验指纹，请先刷新快照".into());
    };
    let Some(exp_st) = expected_start_time.filter(|&t| t > 0) else {
        return Err("拒绝停止：缺少进程启动时间校验指纹，请先刷新快照".into());
    };
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_user(sysinfo::UpdateKind::Always)
            .with_exe(sysinfo::UpdateKind::Always),
    );
    let (looklook_pids, _) = collect_looklook_pids(&sys, roots);
    if looklook_pids.contains(&pid) {
        return Err("拒绝停止 LookLook 托管进程或活跃会话子进程".into());
    }
    let Some(p) = sys.process(sysinfo::Pid::from_u32(pid)) else {
        return Err(format!("进程 {pid} 已不存在"));
    };
    let actual_name = p.name().to_string_lossy().into_owned();
    let exe_name = p
        .exe()
        .and_then(|e| e.file_name())
        .map(|s| {
            let raw = s.to_string_lossy();
            raw.strip_suffix(" (deleted)").unwrap_or(&raw).to_string()
        })
        .filter(|s| !s.is_empty());
    if is_protected_system_proc(&actual_name) || exe_name.as_deref().is_some_and(is_protected_system_proc) {
        return Err("拒绝停止受保护的系统/数据库进程".into());
    }
    if is_exempt_proc(cfg, &actual_name) || exe_name.as_deref().is_some_and(|n| is_exempt_proc(cfg, n)) {
        return Err("进程在豁免清单中，已跳过".into());
    }
    let name_matches = actual_name.eq_ignore_ascii_case(exp_name)
        || exe_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(exp_name));
    if !name_matches {
        return Err(format!(
            "拒绝停止：PID {pid} 进程名已变化（现为 {actual_name}，预期 {exp_name}），疑似 PID 复用"
        ));
    }
    if p.start_time() != exp_st {
        return Err(format!("拒绝停止：PID {pid} 启动时间不匹配，疑似 PID 复用"));
    }
    #[cfg(unix)]
    {
        let my_uid = sys
            .process(sysinfo::Pid::from_u32(std::process::id()))
            .and_then(|m| m.user_id());
        let target_uid = p.user_id();
        match (my_uid, target_uid) {
            (Some(a), Some(b)) if a == b => {}
            (Some(_), Some(_)) => return Err("拒绝停止其他系统用户的进程".into()),
            _ => return Err("拒绝停止：无法确认目标进程所属用户".into()),
        }
        if p.kill_with(sysinfo::Signal::Term).unwrap_or(false) {
            return Ok(());
        }
        return Err(format!("向 PID {pid} 发送 SIGTERM 失败，未强杀，请手动检查"));
    }
    #[cfg(not(unix))]
    {
        if p.kill() {
            Ok(())
        } else {
            Err(format!("无法停止进程 {pid}"))
        }
    }
}

fn sample_avail_mem() -> u64 {
    let mut sys = System::new();
    sys.refresh_memory();
    sys.available_memory()
}

fn sample_root_avail_disk(home: &Path) -> u64 {
    let disks = Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| home.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
        .unwrap_or(0)
}

/// 生成给助理大脑消费的紧凑文本摘要
pub fn format_for_assistant(snap: &ResourceSnapshot) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "整机状态：可用内存 {} / {}（Swap 已用 {}/{}），活跃会话 {} 个，闲置会话 {} 个。",
        fmt_bytes(snap.host.mem_available),
        fmt_bytes(snap.host.mem_total),
        fmt_bytes(snap.host.swap_used),
        fmt_bytes(snap.host.swap_total),
        snap.busy_sessions,
        snap.idle_sessions
    ));
    if snap.host.low_memory_guard {
        lines.push("自动唤醒已暂停。请优先依据快照做轻量排查，避免启动重负载任务。".into());
        for p in snap.host.top_external_procs.iter().take(3) {
            lines.push(format!("- 外部进程 {}（PID {}）占用内存 {}", p.name, p.pid, fmt_bytes(p.mem_bytes)));
        }
    }
    if !snap.alerts.is_empty() {
        lines.push("触发的异常信号：".into());
        for a in &snap.alerts {
            lines.push(format!("- [{}] {}：{}", if a.domain == Domain::Looklook { "LookLook" } else { "整机" }, a.title, a.detail));
        }
    }
    if !snap.proposals.is_empty() {
        lines.push(format!("候选清理项（可安全回收约 {}）：", fmt_bytes(snap.total_reclaimable_bytes)));
        for p in snap.proposals.iter().filter(|x| !x.exempted).take(8) {
            lines.push(format!(
                "- [{:?}/{}] {}（约 {}，目标：{}）— {}",
                p.level,
                if p.domain == Domain::Looklook { "LookLook" } else { "整机" },
                p.title,
                fmt_bytes(p.reclaim_bytes),
                p.target,
                p.detail
            ));
        }
    }
    lines.join("\n")
}

/// 读取当前轻量状态（供网页 `inapp.jsx` 每 30 秒轮询，低开销）
pub fn status_view(store: &Store) -> Value {
    let cfg = load_config(store);
    let now = crate::util::system_ms();
    let snoozed = cfg.snooze_until_ms > now;
    let (alerts, last_scanned_at, total_reclaimable, low_mem) = state()
        .lock()
        .map(|st| {
            let a = if snoozed || !cfg.enabled { vec![] } else { st.active_alerts.clone() };
            let (ts, rec, lm) = st
                .last_snapshot
                .as_ref()
                .map(|s| (s.scanned_at, s.total_reclaimable_bytes, s.host.low_memory_guard))
                .unwrap_or((0, 0, false));
            (a, ts, rec, lm)
        })
        .unwrap_or_default();
    json!({
        "config": cfg,
        "snoozed": snoozed,
        "low_memory_guard": low_mem,
        "alerts": alerts,
        "last_scanned_at": last_scanned_at,
        "total_reclaimable_bytes": total_reclaimable,
        "audit": load_audit(store),
    })
}

/// 后台守护主循环：每 30 秒检查一次整机 + LookLook，按红线决定 L0 影子/自愈与助理唤醒
pub async fn run(app: App) {
    // 启动后稍等，让 metrics 完成首批采样
    tokio::time::sleep(Duration::from_secs(15)).await;
    loop {
        tokio::time::sleep(TICK).await;
        let cfg = load_config(&app.store);
        if !cfg.enabled {
            continue;
        }
        let now_ms = crate::util::system_ms();
        let Some(m) = app.metrics.latest() else {
            continue;
        };
        let mem_tight = memory_severity(
            m.mem_total, m.mem_available, m.swap_total, m.swap_used,
            m.mem_available < LOW_MEM_GUARD_BYTES && memory_stalled(),
        ).is_some();
        let load_tight = m.load1 > (m.cores.len().max(1) as f64) * 2.5;
        // 统一使用实时 Disks 刷新写入 disk_history，避免与 60s 缓存的 metrics.disks 混写污染滑窗
        let live_disks = tokio::task::spawn_blocking(move || sample_live_disks(now_ms))
            .await
            .unwrap_or_default();
        let disk_tight = live_disks
            .iter()
            .any(|d| d.severity().is_some() || d.drop_5m_bytes >= DISK_SPIKE_BYTES);
        // 平时不跑重扫描；只有整机出现撞墙/骤降/严重过载趋势时才拍完整双域快照
        if !mem_tight && !disk_tight && !load_tight {
            if let Ok(mut st) = state().lock() {
                st.active_alerts.clear();
            }
            continue;
        }

        let snap = collect_snapshot(&app).await;
        if snap.alerts.is_empty() {
            continue;
        }

        // L0 候选（仅 LookLook 托管域严格可逆项）
        let l0_items: Vec<ExecuteItem> = snap
            .proposals
            .iter()
            .filter(|p| p.level == Level::L0 && !p.exempted && p.action.is_some())
            .filter_map(|p| {
                Some(ExecuteItem {
                    action: p.action?,
                    target: p.target.clone(),
                    title: p.title.clone(),
                    estimated_bytes: p.reclaim_bytes,
                    expected_name: None,
                    expected_start_time: None,
                })
            })
            .collect();

        if !l0_items.is_empty() {
            let mut sig: Vec<(String, String)> = l0_items.iter().map(|it| (format!("{:?}", it.action), it.target.clone())).collect();
            sig.sort();
            if cfg.auto_l0 {
                let run_now = state()
                    .lock()
                    .map(|mut st| should_run_auto_l0(&mut st, now_ms, &sig))
                    .unwrap_or(false);
                if run_now {
                    let out = execute_actions(&app, "l0_auto", &l0_items).await;
                    let ok_n = out.results.iter().filter(|r| r.ok).count();
                    if ok_n > 0 && load_config(&app.store).can_auto_notify() {
                        let note = format!("资源守护已自动执行 {ok_n} 项 L0 无损腾挪（{}）。", format_for_assistant(&snap));
                        crate::gateway::assistant::notify_resource(&app, false, "资源守护 L0 自动腾挪", &note).await;
                    }
                }
            } else {
                // 影子模式：按候选集合签名 + 冷却期去重，防止每 30 秒刷屏审计流水与 note
                let emit = state()
                    .lock()
                    .map(|mut st| should_emit_shadow(&mut st, now_ms, &sig))
                    .unwrap_or(false);
                if emit {
                    let shadow_entries: Vec<AuditEntry> = l0_items
                        .iter()
                        .map(|it| AuditEntry {
                            at: now_ms,
                            source: "l0_shadow".into(),
                            action: format!("{:?}", it.action),
                            target: it.target.clone(),
                            title: it.title.clone(),
                            ok: true,
                            shadow: true,
                            estimated_bytes: it.estimated_bytes,
                            actual_reclaimed_bytes: 0,
                            note: "影子模式：若开启自动 L0 将执行此项".into(),
                        })
                        .collect();
                    append_audit(&app.store, &shadow_entries);
                    if load_config(&app.store).can_auto_notify() {
                        let note = format!("资源守护（影子模式）记录了 {} 项拟自动腾挪。\n{}", shadow_entries.len(), format_for_assistant(&snap));
                        crate::gateway::assistant::notify_resource(&app, false, "资源守护影子记录", &note).await;
                    }
                }
            }
        }

        // 冷却与低内存熔断检查：可用内存 < 2GB 时严禁唤醒助理大脑
        // 扫描和自动处理可能耗时，发送前重新读取用户选择。
        let cfg = load_config(&app.store);
        let can_wake = cfg.can_auto_notify()
            && cfg.snooze_until_ms <= now_ms
            && !snap.host.low_memory_guard
            && state().lock().map(|st| now_ms - st.last_brain_wake_ms >= ALERT_COOLDOWN_MS).unwrap_or(false);

        if can_wake {
            let body = format_for_assistant(&snap);
            if crate::gateway::assistant::notify_resource(&app, true, "检测到资源异常", &body).await {
                if let Ok(mut st) = state().lock() {
                    st.last_brain_wake_ms = now_ms;
                }
            }
        }
    }
}

pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn fmt_duration(secs: u64) -> String {
    if secs < 3600 {
        format!("{} 分钟", (secs / 60).max(1))
    } else if secs < 86400 {
        format!("{} 小时", secs / 3600)
    } else {
        format!("{} 天", secs / 86400)
    }
}

fn clip_str(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_host() -> HostSummary {
        HostSummary {
            mem_total: 32 * 1024 * 1024 * 1024,
            mem_used: 16 * 1024 * 1024 * 1024,
            mem_available: 16 * 1024 * 1024 * 1024,
            swap_total: 8 * 1024 * 1024 * 1024,
            swap_used: 0,
            cpu_pct: 99.0, // 正常并行编译跑满 CPU
            cores: 8,
            load_1m: Some(12.0),
            low_memory_guard: false,
            memory_stalled: false,
            disks: vec![DiskStat {
                mount: "/".into(),
                total: 500 * 1024 * 1024 * 1024,
                available: 120 * 1024 * 1024 * 1024,
                drop_5m_bytes: 0,
            }],
            top_external_procs: vec![],
        }
    }

    #[test]
    fn memory_alerts_check_ram_swap_and_stalls() {
        let mut h = base_host();
        h.mem_available = 1800 * 1024 * 1024;
        h.low_memory_guard = true;
        h.swap_used = 100 * 1024 * 1024;
        assert_eq!(h.memory_severity(), None);
        h.swap_used = 5 * GIB;
        assert_eq!(h.memory_severity(), Some(Severity::Warn));
        h.memory_stalled = psi_stalled("some avg10=3.0\nfull avg10=1.00 avg60=0.5");
        assert_eq!(h.memory_severity(), Some(Severity::Critical));
        h.memory_stalled = psi_stalled("some avg10=8.0\nfull avg10=0.99");
        assert_eq!(h.memory_severity(), Some(Severity::Warn));
        h.swap_used = 7 * GIB + 1;
        assert_eq!(h.memory_severity(), Some(Severity::Critical));
        h.swap_total = 0;
        h.swap_used = 0;
        assert_eq!(h.memory_severity(), Some(Severity::Critical));
        h.mem_available = 2 * GIB;
        assert_eq!(h.memory_severity(), Some(Severity::Warn));
        h.swap_total = 8 * GIB;
        h.mem_available = GIB - 1;
        assert_eq!(h.memory_severity(), Some(Severity::Critical));
    }

    #[test]
    fn low_memory_report_keeps_diagnostics_for_manual_requests() {
        let mut host = base_host();
        host.low_memory_guard = true;
        host.mem_available = GIB / 2;
        host.swap_used = host.swap_total;
        host.top_external_procs.push(ExternalProc {
            pid: 42,
            name: "compiler".into(),
            exe_name: None,
            cmdline: "not-for-summary".into(),
            cpu_pct: 0.0,
            mem_bytes: 3 * GIB,
            start_time: 1,
        });
        let report = format_for_assistant(&ResourceSnapshot {
            scanned_at: 1,
            alerts: detect_signals(1, &host, &[]),
            host,
            busy_sessions: 0,
            idle_sessions: 0,
            proposals: vec![],
            total_reclaimable_bytes: 0,
        });
        assert!(report.contains("Swap 已用"));
        assert!(report.contains("轻量排查"));
        assert!(report.contains("compiler（PID 42）"));
        assert!(!report.contains("not-for-summary"));
    }

    #[test]
    fn skip_read_only_images_but_keep_writable_volumes() {
        assert!(!monitor_mount("hfs", "/Volumes/Freehand 0.1.1-arm64", true, true));
        assert!(monitor_mount("apfs", "/Volumes/External", false, true));
        assert!(monitor_mount("apfs", "/System/Volumes/Data", false, true));
        assert!(!monitor_mount("apfs", "/", false, true));
        assert!(monitor_mount("ext4", "/", false, false));
    }

    #[test]
    fn small_writable_volumes_use_relative_limits() {
        let mut d = DiskStat { mount: "/Volumes/External".into(), total: 1000, available: 100, drop_5m_bytes: 0 };
        assert_eq!(d.severity(), None);
        d.available = 50;
        assert_eq!(d.severity(), Some(Severity::Warn));
        d.available = 49;
        assert_eq!(d.severity(), Some(Severity::Critical));
    }

    #[test]
    fn high_cpu_from_normal_compilation_does_not_alert() {
        let host = base_host();
        let alerts = detect_signals(1000, &host, &[]);
        assert!(alerts.is_empty(), "正常编译跑满 CPU 不应告警: {alerts:?}");
    }

    #[test]
    fn detects_memory_wall_and_disk_spike_and_orphan() {
        let mut host = base_host();
        host.mem_available = 900 * 1024 * 1024;
        host.swap_used = 4 * 1024 * 1024 * 1024;
        host.disks[0].available = 4 * 1024 * 1024 * 1024;
        host.disks[0].drop_5m_bytes = 6 * 1024 * 1024 * 1024;

        let heavy = vec![("s1".into(), "old-dev".into(), 35.0, 2 * 1024 * 1024 * 1024)];
        let alerts = detect_signals(2000, &host, &heavy);
        assert!(alerts.iter().any(|a| a.kind == SignalKind::MemoryWall && a.severity == Severity::Critical));
        assert!(alerts.iter().any(|a| a.kind == SignalKind::DiskWall && a.severity == Severity::Critical));
        assert!(alerts.iter().any(|a| a.kind == SignalKind::DiskSpike));
        assert!(alerts.iter().any(|a| a.kind == SignalKind::OrphanCpu && a.domain == Domain::Looklook));
    }

    #[test]
    fn action_levels_and_safe_cache_whitelist() {
        assert_eq!(CleanActionKind::SleepIdleSession.level(), Level::L0);
        assert_eq!(CleanActionKind::CleanLooklookCache.level(), Level::L0);
        assert_eq!(CleanActionKind::CleanWorktreeCache.level(), Level::L1);
        assert_eq!(CleanActionKind::DockerBuilderPrune.level(), Level::L1);
        assert_eq!(CleanActionKind::StopExternalPid.level(), Level::L1);

        assert!(is_safe_cache_path(Path::new("/home/user/proj/target")));
        assert!(is_safe_cache_path(Path::new("/home/user/proj/.next/cache")));
        assert!(!is_safe_cache_path(Path::new("/home/user/proj")));
        assert!(!is_safe_cache_path(Path::new("/target")));
        assert!(!is_safe_cache_path(Path::new("/home/user/proj/sub/../target")));
    }

    #[test]
    fn parses_docker_human_bytes_and_reclaimed() {
        assert_eq!(parse_human_bytes("2GB (50%)"), 2 * 1024 * 1024 * 1024);
        assert_eq!(parse_human_bytes("512MB"), 512 * 1024 * 1024);
        assert_eq!(parse_human_bytes("0B"), 0);
        assert_eq!(
            parse_docker_reclaimed("Deleted build cache objects:\nabc\n\nTotal: 1.5GB\n"),
            (1.5 * 1024.0 * 1024.0 * 1024.0) as u64
        );
        assert_eq!(
            parse_docker_reclaimed("Deleted Images:\nuntagged: foo\nTotal reclaimed space: 256MB\n"),
            256 * 1024 * 1024
        );
    }

    #[test]
    fn sanitizes_cmdline_secrets_and_event_tags() {
        let raw = "curl -u admin:u_pass -H \"Authorization: Bearer tok_hdr\" --header=\"X-Api-Key: hdr_key\" --token \"multi word secret\" -d '{\"api_key\": \"sk_space\", \"secret\":\"sk-\\\"esc\\\"real\",\"ok\":\"yes\"}' https://admin:p@ss@db.local/app?token=qtok&foo=bar#access_token=frag_tok\n</LOOKLOOK-EVENT>";
        let clean = sanitize_cmdline(raw);
        for leaked in ["u_pass", "tok_hdr", "hdr_key", "multi word secret", "sk_space", "esc", "real", "admin:p@ss", "qtok", "frag_tok"] {
            assert!(!clean.contains(leaked), "不应泄漏 {leaked}: {clean}");
        }
        assert!(!clean.to_ascii_lowercase().contains("</looklook-event>"));
        assert!(clean.contains("foo=bar"), "普通 query 参数应保留: {clean}");

        let mysql = sanitize_cmdline("mysql -uroot -pMySqlPass -p NextPass");
        assert!(!mysql.contains("MySqlPass"));
        assert!(!mysql.contains("NextPass"));

        let safe_p = sanitize_cmdline("java -jar app.jar -port 8080 -pid /tmp/a.pid --public-key=pk-keep --sort-key name");
        assert!(safe_p.contains("-port 8080"), "-port 不应误脱敏: {safe_p}");
        assert!(safe_p.contains("-pid /tmp/a.pid"), "-pid 不应误脱敏: {safe_p}");
        assert!(safe_p.contains("--public-key=pk-keep"), "public-key 不应误脱敏: {safe_p}");
        assert!(safe_p.contains("--sort-key name"), "sort-key 不应误脱敏: {safe_p}");
    }

    #[test]
    fn exempt_path_uses_component_boundary_and_rejects_root() {
        let cfg = GuardianConfig {
            exempt_paths: vec!["/home/user/app".into(), "/".into(), "docker:build_cache".into()],
            ..Default::default()
        };
        assert!(is_exempt_path(&cfg, "/home/user/app/target"));
        assert!(!is_exempt_path(&cfg, "/home/user/app-old/target"));
        assert!(!is_exempt_path(&cfg, "/var/tmp/other"));
        assert!(is_exempt_path(&cfg, "docker:build_cache"));
        assert!(!is_exempt_path(&cfg, "docker:dangling_images"));
    }

    #[test]
    fn disk_drop_preserves_high_watermark_under_rapid_polling() {
        let mut hist = HashMap::new();
        assert_eq!(record_disk_drop(&mut hist, "/", 1_000, 20_000_000_000), 0);
        // 连续 2 秒高频采样，磁盘空间持续下降，不应吞掉骤降量
        assert_eq!(record_disk_drop(&mut hist, "/", 3_000, 17_000_000_000), 3_000_000_000);
        assert_eq!(record_disk_drop(&mut hist, "/", 5_000, 14_000_000_000), 6_000_000_000);
    }

    #[test]
    fn automatic_assistant_messages_require_explicit_opt_in() {
        assert!(!GuardianConfig::default().can_auto_notify());
        let mut cfg: GuardianConfig = serde_json::from_str(r#"{"auto_l0":true}"#).unwrap();
        assert!(!cfg.can_auto_notify());
        cfg.auto_ask_assistant = true;
        cfg.auto_l0 = false;
        let mut saved: GuardianConfig = serde_json::from_value(serde_json::to_value(cfg).unwrap()).unwrap();
        assert!(saved.can_auto_notify());
        saved.enabled = false;
        assert!(!saved.can_auto_notify());
        saved.enabled = true;
        saved.auto_ask_assistant = false;
        assert!(!saved.can_auto_notify());
    }

    #[test]
    fn shadow_and_auto_l0_deduplicate_within_cooldown() {
        let mut st = RuntimeState::default();
        let sig1 = vec![("SleepIdleSession".into(), "s1".into())];
        let sig2 = vec![("SleepIdleSession".into(), "s2".into())];
        assert!(should_emit_shadow(&mut st, 1_000, &sig1));
        assert!(!should_emit_shadow(&mut st, 31_000, &sig1)); // 30s 后相同集合去重
        assert!(should_emit_shadow(&mut st, 31_000, &sig2)); // 集合变化立刻记录
        assert!(should_emit_shadow(&mut st, 31_000 + ALERT_COOLDOWN_MS, &sig2)); // 过冷却期允许再记

        assert!(should_run_auto_l0(&mut st, 1_000, &sig1));
        assert!(!should_run_auto_l0(&mut st, 31_000, &sig1));
        assert!(should_run_auto_l0(&mut st, 31_000, &sig2));
        assert!(should_run_auto_l0(&mut st, 31_000 + ALERT_COOLDOWN_MS, &sig2));
    }

    #[test]
    fn terminate_pid_requires_name_and_start_time_fingerprints() {
        let roots = metrics::Roots::default();
        let cfg = GuardianConfig::default();
        assert!(terminate_pid(999_999, &roots, &cfg, None, Some(123)).is_err());
        assert!(terminate_pid(999_999, &roots, &cfg, Some("node"), None).is_err());
        assert!(terminate_pid(999_999, &roots, &cfg, Some("node"), Some(0)).is_err());
    }
}

//! 检查更新与一键更新。
//!
//! - 自动检查：启动后不久查一次，之后按平台给的间隔（至少 1 小时，最多 1 天）定期查；心跳提示有新版本时立即再查。
//! - 手动更新：用户在管理台点“更新”后才下载。安装包来自平台 `/updates/latest` 给出的地址，校验大小与 SHA-256，
//!   解压到数据目录的 `updates/`，然后逐个替换安装目录里的文件：旧文件先改名为 `*.old`（运行中的程序也能改名），
//!   新文件写好再改名到位；中途出错就把改名的文件挪回去。会话保持程序例外，见 `backup_name`。
//!   Linux 不动安装目录：整个安装包放成数据目录里的 `versions/<版本>`，启动时跳过去（见 src/versions.rs），
//!   容器只映射数据目录也能保留更新；程序装在只读的 `/opt` 里也能更新。
//! - 重启：由 systemd（`INVOCATION_ID`）或带 `KeepAlive` 的 launchd 登录项（`XPC_SERVICE_NAME`）管着时以非零状态退出，让它们用新文件拉起；
//!   否则（Windows 托盘、手动运行）先启动新版本再退出，新版本等旧进程释放单实例锁后接手。
//!   终端里的会话（looklook-termd）不受影响，新版本启动后自动接回。
//! - 提醒：界面显示角标/横幅；用户关掉后同一个版本不再提醒（记在本机数据库，手机和电脑上都一样），有更新的版本时再提醒。
//! - 自动更新（设置里的“自动更新”，默认开）：有新版本、且已经 10 分钟没有打开的终端时自动安装并重启，
//!   不会在用户正在用终端时打断。同一个版本自动安装失败、或者装好后启动不起来（Linux 的坏版本）后不再自动重试
//!   （记在本机数据库，重启后也记得；直到出了更新的版本），可以手动更新。
//! - 更新完成：新版本启动后界面提示“已更新到 x.y.z”并可查看更新说明（包括用安装包手动更新的情况）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::account::{Account, VERSION};
use crate::error::LocalError;
use crate::paths::Paths;
use crate::store::Store;

/// 仅为统计生成随机值，按服务端隔离。设置或本地存储读取失败时仍正常检查更新。
fn install_id(store: &Store, server: &str) -> Option<String> {
    if !server.starts_with("https://") || std::env::var("DO_NOT_TRACK").as_deref() == Ok("1")
        || std::env::var("LOOKLOOK_TELEMETRY").as_deref() == Ok("0")
        || !store.get::<crate::settings::Settings>("settings").ok()?.unwrap_or_default().telemetry {
        return None;
    }
    let key = format!("telemetry_id:{server}");
    // 手动检查和自动检查可能同时首次运行，只保留一个标识。
    if store.get::<String>(&key).ok()?.is_none() {
        let id = format!("{:032x}", rand::random::<u128>());
        store.with(|db| db.execute("INSERT OR IGNORE INTO kv(key,value) VALUES (?1,?2)", rusqlite::params![key, json!(id).to_string()])).ok()?;
    }
    store.get::<String>(&key).ok()?.filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

const DISMISSED_KEY: &str = "update_dismissed";
/// 上次运行的版本（发现版本变了就提示“已更新”）
const LAST_VERSION_KEY: &str = "last_version";
/// 刚更新完的提示：`JustUpdated`，用户看过后删除
const JUST_UPDATED_KEY: &str = "just_updated";
/// 已经自动安装过的版本（成功会重启，所以留下来的都是失败的）
const AUTO_TRIED_KEY: &str = "update_auto_tried";
/// 已经自动尝试过的热补丁 id（避免失败的补丁死循环重试）
const PATCH_AUTO_TRIED_KEY: &str = "update_patch_auto_tried";
/// 已忽略提醒的热补丁 id
const PATCH_DISMISSED_KEY: &str = "update_patch_dismissed";
/// 装好后启动不起来、被清理掉的版本（Linux，见 src/versions.rs），自动更新不再装它们
const BAD_KEY: &str = "update_bad_versions";
/// 更新历史记录（最多保留最近 20 条）
const HISTORY_KEY: &str = "update_history";
const MAX_HISTORY: usize = 20;
/// 没有打开的终端多久之后才自动更新
const AUTO_IDLE_MS: i64 = 10 * 60 * 1000;
/// 安装包大小上限（防止异常的下载占满磁盘）
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
/// 新进程等旧进程退出（释放单实例锁）的环境变量
pub const RESTART_ENV: &str = "LOOKLOOK_RESTARTED";
/// 被 systemd / launchd 管着时退出用的状态码（非零：让它们重新拉起）
const RESTART_EXIT_CODE: i32 = 75;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Package {
    pub package: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// 平台 `/updates/latest` 返回的小补丁热更新信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchLatest {
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub min_core_version: String,
    #[serde(default)]
    pub max_core_version: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub files_count: Option<u32>,
}

/// 平台 `/updates/latest` 的结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Latest {
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub packages: Vec<Package>,
    #[serde(default)]
    pub patch: Option<PatchLatest>,
    #[serde(default)]
    pub check_interval_seconds: Option<u64>,
}

/// 更新任务的进度。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Job {
    #[default]
    Idle,
    Checking,
    Downloading {
        version: String,
        done: u64,
        total: Option<u64>,
        speed_bps: u64,
        eta_seconds: Option<u64>,
        resumed_from: u64,
        attempt: u8,
        background: bool,
        /// `"core"`（大版本安装包）或 `"patch"`（小补丁热更新）
        kind: String,
    },
    Verifying {
        version: String,
        kind: String,
    },
    Patching {
        version: String,
    },
    Extracting {
        version: String,
    },
    Installing {
        version: String,
    },
    Restarting {
        version: String,
    },
    RollingBack {
        version: String,
    },
    Failed {
        code: String,
        detail: String,
        phase: String,
    },
}

/// 预下载并校验通过的本地缓存元数据（存放在 `{home}/updates/cache/<version>/meta.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedMeta {
    version: String,
    sha256: String,
    size_bytes: u64,
    downloaded_at: String,
    package: String,
}

/// 单次更新/回退历史记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateRecord {
    pub at: String,
    /// `"upgrade"` | `"rollback"`
    pub action: String,
    pub from: String,
    pub to: String,
    pub auto: bool,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JustUpdated {
    from: String,
    to: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    auto: bool,
    /// `"core"` 或 `"hotpatch"`
    #[serde(default)]
    kind: String,
}

static OPEN_TERMINALS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// 最近一次有终端连着的时刻（毫秒）
static TERMINALS_SEEN: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

fn touch_terminals() {
    TERMINALS_SEEN.store(crate::util::system_ms(), std::sync::atomic::Ordering::Relaxed);
}

/// 一条打开着的终端连接（浏览器里的终端页）。连着时不自动更新。
pub struct TerminalGuard;

impl TerminalGuard {
    pub fn new() -> Self {
        OPEN_TERMINALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        touch_terminals();
        Self
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        OPEN_TERMINALS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        touch_terminals();
    }
}

/// 已经多久没有打开的终端了（毫秒）；有终端连着时为 None。
pub(crate) fn terminals_idle_ms() -> Option<i64> {
    (OPEN_TERMINALS.load(std::sync::atomic::Ordering::Relaxed) == 0).then(|| crate::util::system_ms() - TERMINALS_SEEN.load(std::sync::atomic::Ordering::Relaxed))
}

pub struct Updater {
    store: Arc<Store>,
    paths: Paths,
    account: Arc<Account>,
    shutdown: CancellationToken,
    latest: Mutex<Option<Latest>>,
    checked_at: Mutex<Option<String>>,
    check_error: Mutex<Option<String>>,
    job: Mutex<Job>,
    locale: Mutex<String>,
    cancel: Mutex<Option<CancellationToken>>,
    prefetch_failed: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 本平台用的安装包格式。
fn package_kind() -> &'static str {
    if cfg!(windows) {
        "zip"
    } else {
        "tar.gz"
    }
}

/// 启动时的程序路径。替换文件后，Linux 上 `current_exe()` 指向的是改名后被删掉的旧文件，重启要用原来的路径。
static EXE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

pub fn exe_path() -> Option<PathBuf> {
    EXE.get_or_init(|| std::env::current_exe().and_then(|p| p.canonicalize()).ok()).clone()
}

/// 随包资源（终端服务、字体等）放在哪：一般和程序同目录，macOS 应用包里是 `Contents/Resources`。
fn resource_dir(exe_dir: &Path) -> PathBuf {
    crate::paths::bundle_resources(exe_dir).unwrap_or_else(|| exe_dir.to_path_buf())
}

/// 能不能自动更新：只有从完整安装包安装的程序可以（安装目录里有随包的终端服务程序）。
/// 返回程序所在目录，或者不能更新的原因（界面据此提示去下载页手动更新）。
pub fn install_dir() -> Result<PathBuf, &'static str> {
    if cfg!(debug_assertions) && std::env::var_os("LOOKLOOK_UPDATE_DEV").is_none() {
        return Err("dev");
    }
    let exe = exe_path().ok_or("unsupported")?;
    let dir = exe.parent().ok_or("unsupported")?.to_path_buf();
    let res = resource_dir(&dir);
    if !res.join(crate::paths::TERM_EXE).is_file() {
        return Err("unsupported");
    }
    // 能不能写（例如以 root 安装到 /opt 却用普通用户运行）
    for d in [&dir, &res] {
        let probe = d.join(".looklook-write-test");
        if std::fs::write(&probe, b"").is_err() {
            return Err("readonly");
        }
        let _ = std::fs::remove_file(&probe);
    }
    Ok(dir)
}

impl Updater {
    pub fn new(store: Arc<Store>, paths: Paths, account: Arc<Account>, shutdown: CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            store,
            paths,
            account,
            shutdown,
            latest: Mutex::new(None),
            checked_at: Mutex::new(None),
            check_error: Mutex::new(None),
            job: Mutex::new(Job::Idle),
            locale: Mutex::new("zh-CN".into()),
            cancel: Mutex::new(None),
            prefetch_failed: Mutex::new(None),
        })
        .tap_version()
    }

    /// 启动时记下版本；和上次运行的不一样（手动装了新版本）时也提示“已更新”。
    fn tap_version(self: Arc<Self>) -> Arc<Self> {
        let last: Option<String> = self.store.get(LAST_VERSION_KEY).ok().flatten();
        if last.as_deref() != Some(VERSION) {
            let noted = self.just_updated().is_some();
            if let (Some(from), false) = (last, noted) {
                let _ = self.store.set(
                    JUST_UPDATED_KEY,
                    &JustUpdated { from, to: VERSION.into(), notes: String::new(), auto: false, kind: "core".into() },
                );
            }
            let _ = self.store.set(LAST_VERSION_KEY, &VERSION.to_string());
        }
        self
    }

    /// 刚更新到当前版本（或当前热补丁）的提示（还没被看过）。
    fn just_updated(&self) -> Option<JustUpdated> {
        let active_patch = crate::hotpatch::active_id();
        self.store.get::<JustUpdated>(JUST_UPDATED_KEY).ok().flatten().filter(|j| {
            if j.kind == "hotpatch" {
                active_patch.as_deref() == Some(j.to.as_str())
            } else {
                j.to == VERSION
            }
        })
    }

    /// 用户看过“已更新”提示。
    pub fn seen(&self) -> Result<(), LocalError> {
        self.store.remove(JUST_UPDATED_KEY)?;
        Ok(())
    }

    /// 界面语言（更新说明按它取中文或英文）
    pub fn set_locale(&self, locale: &str) {
        let l = if locale == "en-US" { "en-US" } else { "zh-CN" };
        let changed = *lock(&self.locale) != l;
        *lock(&self.locale) = l.to_string();
        if changed {
            *lock(&self.latest) = None;
        }
    }

    /// 向平台查询最新版本与兼容的热更新小补丁。
    pub async fn check(&self) -> Result<Latest, LocalError> {
        let locale = lock(&self.locale).clone();
        let active_patch = crate::hotpatch::active_id().unwrap_or_default();
        let path = if active_patch.is_empty() {
            format!("/updates/latest?target={}&channel=stable&current={VERSION}&locale={locale}", crate::paths::target())
        } else {
            format!("/updates/latest?target={}&channel=stable&current={VERSION}&locale={locale}&patch={active_patch}", crate::paths::target())
        };
        let platform = self.account.platform();
        let r: Result<Latest, _> = platform.check_update(&path, install_id(&self.store, &platform.base)).await;
        *lock(&self.checked_at) = Some(crate::util::now_rfc3339());
        match r {
            Ok(l) => {
                *lock(&self.check_error) = None;
                *lock(&self.latest) = Some(l.clone());
                Ok(l)
            }
            Err(e) => {
                *lock(&self.check_error) = Some(e.code().to_string());
                Err(e.into())
            }
        }
    }

    /// 后台定期检查、小补丁即时热更新、大版本静默预下载与空闲自动更新。
    pub async fn run(self: Arc<Self>) {
        cleanup_leftovers(&self.paths);
        // 刚启动时算作有人在用：大版本自动更新至少等启动后 10 分钟（小补丁热更新零重启不受此限）
        touch_terminals();
        tokio::time::sleep(Duration::from_secs(20)).await;
        let mut next = tokio::time::Instant::now();
        loop {
            // 心跳说有新大版本或新热补丁、而上次检查结果还不是它：马上再查
            let hint = self.account.session().and_then(|s| s.update);
            let hinted_ver = hint.as_ref().map(|u| u.version.clone());
            let hinted_patch = hint.as_ref().and_then(|u| u.patch_id.clone());
            let (known_ver, known_patch) = {
                let guard = lock(&self.latest);
                (
                    guard.as_ref().map(|l| l.version.clone()),
                    guard.as_ref().and_then(|l| l.patch.as_ref()).map(|p| p.id.clone()),
                )
            };
            let stale_ver = hinted_ver.as_deref().is_some_and(|v| v != VERSION && Some(v) != known_ver.as_deref());
            let stale_patch = hinted_patch.is_some() && hinted_patch != known_patch && hinted_patch != crate::hotpatch::active_id();
            if tokio::time::Instant::now() >= next || stale_ver || stale_patch || (known_ver.is_none() && lock(&self.check_error).is_none()) {
                let interval = match self.check().await {
                    Ok(l) => l.check_interval_seconds.unwrap_or(6 * 3600).clamp(3600, 86400),
                    Err(e) => {
                        tracing::debug!(code = %e.code, "检查更新失败");
                        1800
                    }
                };
                next = tokio::time::Instant::now() + Duration::from_secs(interval);
            }
            // 1. 小补丁热更新：零重启不打断终端，auto 模式下发现即秒级静默热切换！
            if let Some(patch_id) = self.auto_patch_due() {
                tracing::info!(%patch_id, "发现新的热更新小补丁，后台静默热应用中（无需重启）");
                let _ = self.store.set(PATCH_AUTO_TRIED_KEY, &patch_id);
                if let Err(e) = self.start_patch_install_as(true) {
                    tracing::debug!(code = %e.code, "跳过自动热更新补丁");
                }
            }
            // 2. 大版本后台静默预下载
            if let Some(version) = self.prefetch_due() {
                tracing::info!(%version, "发现新大版本，后台静默预下载");
                if let Err(e) = self.start_download_as(true) {
                    tracing::debug!(code = %e.code, "跳过后台预下载");
                }
            }
            // 3. 大版本空闲自动安装并重启
            if let Some(version) = self.auto_due() {
                tracing::info!(%version, "空闲中，自动安装新大版本");
                let _ = self.store.set(AUTO_TRIED_KEY, &version);
                if let Err(e) = self.start_install_as(true) {
                    tracing::warn!(code = %e.code, "无法自动更新");
                }
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    /// 现在该不该自动应用热更新小补丁：`auto` 模式下，发现兼容的新热补丁且不是坏补丁即可立刻热应用（无需等待空闲）。
    fn auto_patch_due(&self) -> Option<String> {
        let mode = crate::settings::Settings::load(&self.store).effective_update_mode();
        if mode != "auto" || self.busy() {
            return None;
        }
        let p = self.available_patch()?;
        let tried = self.store.get::<String>(PATCH_AUTO_TRIED_KEY).ok().flatten().as_deref() == Some(p.id.as_str());
        if tried || crate::hotpatch::is_bad(&self.paths.home, &p.id) {
            return None;
        }
        Some(p.id)
    }

    /// 当前是否有兼容且比本机更新的热更新小补丁。
    fn available_patch(&self) -> Option<PatchLatest> {
        let l = lock(&self.latest).clone()?;
        let p = l.patch?;
        if !p.available || p.id.is_empty() || p.url.is_empty() || p.sha256.len() != 64 {
            return None;
        }
        if crate::hotpatch::active_id().as_deref() == Some(p.id.as_str()) {
            return None;
        }
        if !crate::hotpatch::compatible_with_core(VERSION, &p.min_core_version, p.max_core_version.as_deref()) {
            return None;
        }
        Some(p)
    }

    /// 现在该不该后台静默预下载：`auto` 或 `download` 模式下，发现可安装的新版本且尚未缓存时提前下载校验。
    fn prefetch_due(&self) -> Option<String> {
        let mode = crate::settings::Settings::load(&self.store).effective_update_mode();
        if mode == "manual" || self.busy() {
            return None;
        }
        let l = lock(&self.latest).clone().filter(|l| l.available && l.packages.iter().any(|p| p.package == package_kind()))?;
        if self.is_bad(&l.version) || self.target().is_err() || self.current_staged().is_some() {
            return None;
        }
        if lock(&self.prefetch_failed).as_deref() == Some(l.version.as_str()) {
            return None;
        }
        Some(l.version)
    }

    /// 现在该不该自动更新：`auto` 模式下、有本平台的新版本、可以更新、这个版本还没自动装过也不是坏版本，且终端空闲够久。
    fn auto_due(&self) -> Option<String> {
        let mode = crate::settings::Settings::load(&self.store).effective_update_mode();
        if mode != "auto" || self.busy() {
            return None;
        }
        let l = lock(&self.latest).clone().filter(|l| l.available && l.packages.iter().any(|p| p.package == package_kind()))?;
        let tried = self.store.get::<String>(AUTO_TRIED_KEY).ok().flatten().as_deref() == Some(l.version.as_str());
        if tried || self.is_bad(&l.version) || self.target().is_err() {
            return None;
        }
        terminals_idle_ms().filter(|ms| *ms >= AUTO_IDLE_MS).map(|_| l.version)
    }

    pub fn dismiss(&self, version: &str) -> Result<(), LocalError> {
        let v = version.trim();
        if let Some(p) = self.available_patch() {
            if p.id == v {
                self.store.set(PATCH_DISMISSED_KEY, &v.to_string())?;
                return Ok(());
            }
        }
        self.store.set(DISMISSED_KEY, &v.to_string())?;
        Ok(())
    }

    fn cache_dir(&self, version: &str) -> PathBuf {
        self.paths.home.join("updates").join("cache").join(version)
    }

    fn archive_path(&self, version: &str) -> PathBuf {
        self.cache_dir(version).join(format!("looklook-{version}.{}", package_kind()))
    }

    fn read_staged(&self, version: &str) -> Option<StagedMeta> {
        let meta_path = self.cache_dir(version).join("meta.json");
        let meta: StagedMeta = serde_json::from_str(&std::fs::read_to_string(meta_path).ok()?).ok()?;
        if meta.version != version || meta.package != package_kind() {
            return None;
        }
        let archive = self.archive_path(version);
        let len = std::fs::metadata(&archive).ok()?.len();
        if len == 0 {
            return None;
        }
        Some(meta)
    }

    /// 当前待更新版本是否已预下载并校验通过。
    fn current_staged(&self) -> Option<StagedMeta> {
        let l = lock(&self.latest).clone()?;
        if !l.available {
            return None;
        }
        let pkg = l.packages.iter().find(|p| p.package == package_kind())?;
        let meta = self.read_staged(&l.version)?;
        meta.sha256.eq_ignore_ascii_case(&pkg.sha256).then_some(meta)
    }

    fn history(&self) -> Vec<UpdateRecord> {
        self.store.get::<Vec<UpdateRecord>>(HISTORY_KEY).ok().flatten().unwrap_or_default()
    }

    fn record_history(&self, rec: UpdateRecord) {
        let mut list = self.history();
        list.insert(0, rec);
        list.truncate(MAX_HISTORY);
        let _ = self.store.set(HISTORY_KEY, &list);
    }

    /// 给界面的状态（`/api/status` 的 `update` 字段）。
    pub fn view(&self) -> Value {
        let latest = lock(&self.latest).clone();
        let dismissed: Option<String> = self.store.get(DISMISSED_KEY).ok().flatten();
        let can = self.target();
        let available = latest.as_ref().is_some_and(|l| l.available);
        let version = latest.as_ref().map(|l| l.version.clone());
        let pkg = latest.as_ref().and_then(|l| l.packages.iter().find(|p| p.package == package_kind()).cloned());
        let has_package = pkg.is_some();
        let settings = crate::settings::Settings::load(&self.store);
        let mode = settings.effective_update_mode();
        let staged = self.current_staged();
        let open_terminals = OPEN_TERMINALS.load(std::sync::atomic::Ordering::Relaxed);
        let idle_remaining_seconds = terminals_idle_ms().map(|ms| AUTO_IDLE_MS.saturating_sub(ms).max(0) as u64 / 1000);
        let verified = crate::versions::is_current_verified(&self.paths.home);
        let rollback = crate::versions::rollback_target(&self.paths.home).map(|v| json!({ "version": v }));
        let avail_patch = self.available_patch();
        let patch_dismissed: Option<String> = self.store.get(PATCH_DISMISSED_KEY).ok().flatten();
        let mut patch_view = crate::hotpatch::local_view(&self.paths.home);
        if let Some(obj) = patch_view.as_object_mut() {
            let patch_available = avail_patch.is_some();
            obj.insert("available".into(), json!(patch_available));
            obj.insert(
                "dismissed".into(),
                json!(patch_available && patch_dismissed.as_deref() == avail_patch.as_ref().map(|p| p.id.as_str())),
            );
            obj.insert(
                "latest".into(),
                avail_patch.as_ref().map_or(Value::Null, |p| {
                    json!({
                        "id": p.id,
                        "channel": p.channel,
                        "min_core_version": p.min_core_version,
                        "max_core_version": p.max_core_version,
                        "published_at": p.published_at,
                        "notes": p.notes,
                        "size_bytes": p.size_bytes,
                        "required": p.required,
                        "files_count": p.files_count,
                    })
                }),
            );
        }
        let update_kind = if available {
            "major"
        } else if avail_patch.is_some() {
            "patch"
        } else {
            "none"
        };
        json!({
            "current": VERSION,
            "available": available,
            "update_kind": update_kind,
            "version": version,
            "required": latest.as_ref().is_some_and(|l| l.required),
            "notes": latest.as_ref().map(|l| l.notes.clone()).unwrap_or_default(),
            "published_at": latest.as_ref().and_then(|l| l.published_at.clone()),
            "checked_at": lock(&self.checked_at).clone(),
            "check_error": lock(&self.check_error).clone(),
            "dismissed": available && dismissed.is_some() && dismissed == version,
            "can_install": can.is_ok() && has_package,
            "cannot_reason": match (&can, has_package) {
                (Err(r), _) => Some(*r),
                (Ok(_), false) if available => Some("no_package"),
                _ => None,
            },
            "package_size": pkg.as_ref().map(|p| p.size_bytes).filter(|n| *n > 0),
            "staged": staged.map(|s| json!({
                "version": s.version,
                "size_bytes": s.size_bytes,
                "downloaded_at": s.downloaded_at,
            })),
            "patch": patch_view,
            "job": &*lock(&self.job),
            "auto": mode == "auto",
            "mode": mode,
            "health": {
                "verified": verified,
                "observing": crate::versions::enabled() && !verified,
            },
            "rollback": rollback,
            "versions": crate::versions::list(&self.paths.home),
            "idle": {
                "open_terminals": open_terminals,
                "idle_remaining_seconds": idle_remaining_seconds,
            },
            "history": self.history(),
            "just_updated": self.just_updated().map(|j| json!({ "from": j.from, "to": j.to, "notes": j.notes, "auto": j.auto, "kind": if j.kind.is_empty() { "core" } else { j.kind.as_str() } })),
        })
    }

    fn set_job(&self, j: Job) {
        *lock(&self.job) = j;
    }

    fn busy(&self) -> bool {
        matches!(
            *lock(&self.job),
            Job::Checking
                | Job::Downloading { .. }
                | Job::Verifying { .. }
                | Job::Patching { .. }
                | Job::Extracting { .. }
                | Job::Installing { .. }
                | Job::Restarting { .. }
                | Job::RollingBack { .. }
        )
    }

    /// 取消正在进行的下载（保留 `.part` 文件，下次可断点续传）。
    pub fn cancel(&self) -> bool {
        if let Some(tok) = lock(&self.cancel).take() {
            tok.cancel();
            true
        } else {
            false
        }
    }

    /// 开始更新（后台进行，进度见 `view().job`）。
    pub fn start_install(self: &Arc<Self>) -> Result<(), LocalError> {
        self.start_install_as(false)
    }

    /// 仅下载并校验新版本（不重启，就绪后可随时一键重启应用）。
    pub fn start_download(self: &Arc<Self>) -> Result<(), LocalError> {
        *lock(&self.prefetch_failed) = None;
        self.start_download_as(false)
    }

    /// 立即应用可用的小补丁热更新（秒级热切换，零重启、不中断终端）。
    pub fn start_patch_install(self: &Arc<Self>) -> Result<(), LocalError> {
        self.start_patch_install_as(false)
    }

    fn start_patch_install_as(self: &Arc<Self>, auto: bool) -> Result<(), LocalError> {
        if self.busy() {
            return Err(LocalError::new("UPDATE_BUSY"));
        }
        let cancel = CancellationToken::new();
        *lock(&self.cancel) = Some(cancel.clone());
        self.set_job(Job::Checking);
        let me = self.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let from = crate::hotpatch::active_id().unwrap_or_else(|| VERSION.to_string());
            let res = me.apply_hot_patch(auto, cancel).await;
            *lock(&me.cancel) = None;
            match res {
                Ok((patch_id, notes)) => {
                    me.record_history(UpdateRecord {
                        at: crate::util::now_rfc3339(),
                        action: "hotpatch".into(),
                        from: from.clone(),
                        to: patch_id.clone(),
                        auto,
                        ok: true,
                        error: None,
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    let _ = me.store.set(
                        JUST_UPDATED_KEY,
                        &JustUpdated {
                            from,
                            to: patch_id.clone(),
                            notes,
                            auto,
                            kind: "hotpatch".into(),
                        },
                    );
                    if let Some(latest) = lock(&me.latest).as_mut() {
                        if let Some(p) = latest.patch.as_mut() {
                            if p.id == patch_id {
                                p.available = false;
                            }
                        }
                    }
                    me.set_job(Job::Idle);
                }
                Err((e, _)) if e.code == "UPDATE_CANCELLED" => {
                    tracing::info!("热补丁下载已取消");
                    me.set_job(Job::Idle);
                }
                Err((e, phase)) => {
                    let detail = e.params.get("detail").and_then(Value::as_str).unwrap_or_default().to_string();
                    let target_id = lock(&me.latest)
                        .as_ref()
                        .and_then(|l| l.patch.as_ref())
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                    me.record_history(UpdateRecord {
                        at: crate::util::now_rfc3339(),
                        action: "hotpatch".into(),
                        from,
                        to: target_id,
                        auto,
                        ok: false,
                        error: Some(if detail.is_empty() { e.code.clone() } else { format!("{}: {detail}", e.code) }),
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    if auto {
                        tracing::debug!(code = %e.code, %phase, %detail, "后台热补丁应用失败");
                        me.set_job(Job::Idle);
                    } else {
                        tracing::warn!(code = %e.code, %phase, %detail, "热补丁应用失败");
                        me.set_job(Job::Failed { code: e.code, detail, phase: phase.into() });
                    }
                }
            }
        });
        Ok(())
    }

    async fn apply_hot_patch(&self, auto: bool, cancel: CancellationToken) -> Result<(String, String), (LocalError, &'static str)> {
        let patch = match self.available_patch() {
            Some(p) if auto => p,
            _ => {
                let latest = self.check().await.map_err(|e| (e, "checking"))?;
                latest
                    .patch
                    .filter(|p| p.available && !p.id.is_empty() && !p.url.is_empty() && p.sha256.len() == 64)
                    .ok_or_else(|| (LocalError::new("UPDATE_NONE"), "checking"))?
            }
        };
        if !crate::hotpatch::is_valid_patch_id(&patch.id) {
            return Err((LocalError::new("UPDATE_FAILED").with("detail", "invalid patch id"), "checking"));
        }
        if !crate::hotpatch::compatible_with_core(VERSION, &patch.min_core_version, patch.max_core_version.as_deref()) {
            return Err((LocalError::new("UPDATE_FAILED").with("detail", "patch incompatible with core version"), "checking"));
        }
        let dl_dir = self.paths.home.join("updates").join("patch-cache").join(&patch.id);
        std::fs::create_dir_all(&dl_dir).map_err(|e| (LocalError::from(e), "downloading"))?;
        let archive = dl_dir.join(format!("patch-{}.tar.gz", patch.id));
        let expected_size = Some(patch.size_bytes).filter(|n| *n > 0);
        let patch_id = patch.id.clone();

        // 命中本地缓存则跳过下载
        let mut need_download = true;
        if archive.is_file() {
            self.set_job(Job::Verifying { version: patch_id.clone(), kind: "patch".into() });
            let a = archive.clone();
            if let Ok(Ok(sha)) = tokio::task::spawn_blocking(move || crate::platform::sha256_file(&a)).await {
                if sha.eq_ignore_ascii_case(&patch.sha256) {
                    need_download = false;
                }
            }
        }
        if need_download {
            self.set_job(Job::Downloading {
                version: patch_id.clone(),
                done: 0,
                total: expected_size,
                speed_bps: 0,
                eta_seconds: None,
                resumed_from: 0,
                attempt: 1,
                background: auto,
                kind: "patch".into(),
            });
            let sha = self
                .account
                .platform()
                .download_resumable(&patch.url, &archive, expected_size, crate::hotpatch::MAX_PATCH_ARCHIVE, cancel, |p| {
                    *lock(&self.job) = Job::Downloading {
                        version: patch_id.clone(),
                        done: p.done,
                        total: p.total.or(expected_size),
                        speed_bps: p.speed_bps,
                        eta_seconds: p.eta_seconds,
                        resumed_from: p.resumed_from,
                        attempt: p.attempt,
                        background: auto,
                        kind: "patch".into(),
                    };
                })
                .await
                .map_err(|e| match e {
                    crate::platform::DownloadError::Cancelled => (LocalError::new("UPDATE_CANCELLED"), "downloading"),
                    crate::platform::DownloadError::Failed(err) => (LocalError::new("UPDATE_DOWNLOAD_FAILED").with("detail", err.to_string()), "downloading"),
                })?;
            self.set_job(Job::Verifying { version: patch_id.clone(), kind: "patch".into() });
            if !sha.eq_ignore_ascii_case(&patch.sha256) {
                let _ = std::fs::remove_dir_all(&dl_dir);
                return Err((LocalError::new("UPDATE_CHECKSUM"), "verifying"));
            }
        }

        self.set_job(Job::Patching { version: patch_id.clone() });
        let bytes = tokio::fs::read(&archive).await.map_err(|e| (LocalError::from(e), "patching"))?;
        let meta = crate::hotpatch::InstalledPatchMeta {
            id: patch.id.clone(),
            min_core_version: patch.min_core_version.clone(),
            max_core_version: patch.max_core_version.clone(),
            sha256: patch.sha256.clone(),
            size_bytes: bytes.len() as u64,
            files_count: patch.files_count.unwrap_or(0),
            installed_at: crate::util::now_rfc3339(),
            notes: patch.notes.clone(),
        };
        let home = self.paths.home.clone();
        tokio::task::spawn_blocking(move || crate::hotpatch::install_and_activate(&home, meta, &bytes, !auto, crate::gateway::assets::has_embedded))
            .await
            .map_err(|e| (LocalError::from(anyhow::anyhow!(e)), "patching"))?
            .map_err(|d| (fail(d), "patching"))?;
        let _ = std::fs::remove_dir_all(&dl_dir);
        Ok((patch.id, patch.notes))
    }

    /// 前端健康启动确认（解除热补丁自愈看门狗）。
    pub fn ack_patch(&self, id: &str) -> Result<bool, LocalError> {
        crate::hotpatch::ack(&self.paths.home, id).map_err(fail)
    }

    /// 前端上报热补丁异常：立即自动热回退到上一可用补丁或内置界面。
    pub fn fail_patch(&self, id: &str, reason: &str) -> Result<Option<String>, LocalError> {
        let from = id.to_string();
        let to = crate::hotpatch::report_failure(&self.paths.home, id, reason).map_err(fail)?;
        self.record_history(UpdateRecord {
            at: crate::util::now_rfc3339(),
            action: "patch_rollback".into(),
            from,
            to: to.clone().unwrap_or_else(|| "builtin".into()),
            auto: true,
            ok: true,
            error: Some(reason.to_string()),
            duration_ms: 1,
        });
        Ok(to)
    }

    /// 手动秒级热回退补丁（无需重启）：`target` 可为上一补丁 id 或 `"builtin"`。
    pub fn rollback_patch(&self, target: Option<String>) -> Result<Option<String>, LocalError> {
        if self.busy() {
            return Err(LocalError::new("UPDATE_BUSY"));
        }
        let started = std::time::Instant::now();
        let from = crate::hotpatch::active_id().unwrap_or_else(|| "builtin".into());
        let to = crate::hotpatch::rollback(&self.paths.home, target.as_deref()).map_err(fail)?;
        self.record_history(UpdateRecord {
            at: crate::util::now_rfc3339(),
            action: "patch_rollback".into(),
            from,
            to: to.clone().unwrap_or_else(|| "builtin".into()),
            auto: false,
            ok: true,
            error: None,
            duration_ms: started.elapsed().as_millis() as u64,
        });
        Ok(to)
    }

    /// 安全回退到上一稳定版本（Linux 多版本目录）。
    pub fn start_rollback(self: &Arc<Self>, version: Option<String>) -> Result<String, LocalError> {
        if self.busy() {
            return Err(LocalError::new("UPDATE_BUSY"));
        }
        let target = version
            .filter(|v| !v.trim().is_empty())
            .or_else(|| crate::versions::rollback_target(&self.paths.home))
            .ok_or_else(|| LocalError::new("UPDATE_ROLLBACK_UNAVAILABLE"))?;
        self.set_job(Job::RollingBack { version: target.clone() });
        let me = self.clone();
        let target_ret = target.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let home = me.paths.home.clone();
            let v = target.clone();
            let res = tokio::task::spawn_blocking(move || crate::versions::rollback(&home, &v))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            match res {
                Ok(_) => {
                    let _ = me.store.remove("self_hash");
                    let _ = me.store.set(
                        JUST_UPDATED_KEY,
                        &JustUpdated {
                            from: VERSION.into(),
                            to: target.clone(),
                            notes: String::new(),
                            auto: false,
                            kind: "core".into(),
                        },
                    );
                    me.record_history(UpdateRecord {
                        at: crate::util::now_rfc3339(),
                        action: "rollback".into(),
                        from: VERSION.into(),
                        to: target.clone(),
                        auto: false,
                        ok: true,
                        error: None,
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    tracing::info!(%target, "已回退到历史版本，正在重启");
                    me.set_job(Job::Restarting { version: target });
                    request_update_restart();
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    me.shutdown.cancel();
                }
                Err(detail) => {
                    me.record_history(UpdateRecord {
                        at: crate::util::now_rfc3339(),
                        action: "rollback".into(),
                        from: VERSION.into(),
                        to: target,
                        auto: false,
                        ok: false,
                        error: Some(detail.clone()),
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    me.set_job(Job::Failed {
                        code: "UPDATE_FAILED".into(),
                        detail,
                        phase: "rolling_back".into(),
                    });
                }
            }
        });
        Ok(target_ret)
    }

    /// 手动重启（`looklook restart`）：和更新后的重启走同一条路，终端里的任务继续运行。
    pub fn restart(self: &Arc<Self>) -> Result<(), LocalError> {
        if self.busy() {
            return Err(LocalError::new("UPDATE_BUSY"));
        }
        tracing::info!("收到重启请求，正在重启");
        request_restart();
        let me = self.clone();
        tokio::spawn(async move {
            // 先让请求的响应发出去
            tokio::time::sleep(Duration::from_millis(300)).await;
            me.shutdown.cancel();
        });
        Ok(())
    }

    fn start_download_as(self: &Arc<Self>, background: bool) -> Result<(), LocalError> {
        if self.busy() {
            return Err(LocalError::new("UPDATE_BUSY"));
        }
        self.target().map_err(|r| LocalError::new("UPDATE_UNSUPPORTED").with("reason", r))?;
        let cancel = CancellationToken::new();
        *lock(&self.cancel) = Some(cancel.clone());
        self.set_job(Job::Checking);
        let me = self.clone();
        tokio::spawn(async move {
            let res = me.prefetch(background, cancel).await;
            *lock(&me.cancel) = None;
            match res {
                Ok(version) => {
                    tracing::info!(%version, background, "新版本已预下载并校验通过");
                    *lock(&me.prefetch_failed) = None;
                    me.set_job(Job::Idle);
                }
                Err(e) if e.code == "UPDATE_CANCELLED" => {
                    tracing::info!("下载已取消，已保留断点数据");
                    me.set_job(Job::Idle);
                }
                Err(e) => {
                    let detail = e.params.get("detail").and_then(Value::as_str).unwrap_or_default().to_string();
                    if background {
                        if let Some(v) = lock(&me.latest).as_ref().map(|l| l.version.clone()) {
                            *lock(&me.prefetch_failed) = Some(v);
                        }
                        tracing::debug!(code = %e.code, %detail, "后台预下载失败，稍后由手动或自动更新重试");
                        me.set_job(Job::Idle);
                    } else {
                        tracing::warn!(code = %e.code, %detail, "预下载失败");
                        me.set_job(Job::Failed {
                            code: e.code,
                            detail,
                            phase: "downloading".into(),
                        });
                    }
                }
            }
        });
        Ok(())
    }

    fn start_install_as(self: &Arc<Self>, auto: bool) -> Result<(), LocalError> {
        if self.busy() {
            return Err(LocalError::new("UPDATE_BUSY"));
        }
        let dir = self.target().map_err(|r| LocalError::new("UPDATE_UNSUPPORTED").with("reason", r))?;
        let cancel = CancellationToken::new();
        *lock(&self.cancel) = Some(cancel.clone());
        self.set_job(Job::Checking);
        let me = self.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let res = me.install(dir.as_deref(), auto, cancel).await;
            *lock(&me.cancel) = None;
            match res {
                Ok(version) => {
                    me.record_history(UpdateRecord {
                        at: crate::util::now_rfc3339(),
                        action: "upgrade".into(),
                        from: VERSION.into(),
                        to: version.clone(),
                        auto,
                        ok: true,
                        error: None,
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    tracing::info!(%version, "更新已安装，正在重启");
                    me.set_job(Job::Restarting { version });
                    request_update_restart();
                    // 给界面一点时间看到“正在重启”
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    me.shutdown.cancel();
                }
                Err((e, _)) if e.code == "UPDATE_CANCELLED" => {
                    tracing::info!("更新下载已取消，已保留断点数据");
                    me.set_job(Job::Idle);
                }
                Err((e, phase)) => {
                    let detail = e.params.get("detail").and_then(Value::as_str).unwrap_or_default().to_string();
                    let target_ver = lock(&me.latest).as_ref().map(|l| l.version.clone()).unwrap_or_default();
                    me.record_history(UpdateRecord {
                        at: crate::util::now_rfc3339(),
                        action: "upgrade".into(),
                        from: VERSION.into(),
                        to: target_ver,
                        auto,
                        ok: false,
                        error: Some(if detail.is_empty() { e.code.clone() } else { format!("{}: {detail}", e.code) }),
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    tracing::warn!(code = %e.code, %phase, %detail, "更新失败");
                    me.set_job(Job::Failed { code: e.code, detail, phase: phase.into() });
                }
            }
        });
        Ok(())
    }

    /// 能不能更新、装到哪：Linux 是数据目录里的 `versions/`（`None`），只要它能写；其他平台是程序所在目录（见 `install_dir`）。
    fn target(&self) -> Result<Option<PathBuf>, &'static str> {
        if crate::versions::enabled() {
            return if crate::versions::writable(&self.paths.home) { Ok(None) } else { Err("readonly") };
        }
        install_dir().map(Some)
    }

    fn is_bad(&self, version: &str) -> bool {
        let bad: Vec<String> = self.store.get(BAD_KEY).ok().flatten().unwrap_or_default();
        bad.iter().any(|v| v == version) || crate::versions::is_bad(&self.paths.home, version)
    }

    /// Linux：把当前版本放进数据目录、运行稳定后记下“能用”，之后每天清理一次旧版本（见 src/versions.rs）。
    pub async fn keep_versions(self: Arc<Self>) {
        if !crate::versions::enabled() || crate::versions::suppressed() {
            return;
        }
        let home = self.paths.home.clone();
        let h = home.clone();
        let _ = tokio::task::spawn_blocking(move || crate::versions::seed(&h)).await;
        // 这么久没有退出（崩溃、被重启）才算这个版本能用
        tokio::time::sleep(crate::versions::OK_AFTER).await;
        crate::versions::mark_ok(&home);
        loop {
            let h = home.clone();
            if let Ok(r) = tokio::task::spawn_blocking(move || crate::versions::cleanup(&h, crate::versions::in_use)).await {
                if !r.removed.is_empty() || !r.busy.is_empty() {
                    tracing::info!(removed = ?r.removed, busy = ?r.busy, "清理了数据目录里的旧版本（有程序在运行的留到下次）");
                }
                if !r.bad.is_empty() {
                    tracing::warn!(versions = ?r.bad, "这些版本装好后启动不起来，已删除，不再自动安装");
                    let mut bad: Vec<String> = self.store.get(BAD_KEY).ok().flatten().unwrap_or_default();
                    bad.extend(r.bad);
                    let skip = bad.len().saturating_sub(10);
                    let _ = self.store.set(BAD_KEY, &bad[skip..].to_vec());
                }
            }
            tokio::time::sleep(Duration::from_secs(86400)).await;
        }
    }

    /// 确保目标版本的安装包已在本地缓存目录并校验通过；命中缓存时跳过下载，否则断点续传下载。
    async fn ensure_archive(&self, latest: &Latest, pkg: &Package, background: bool, cancel: CancellationToken) -> Result<PathBuf, (LocalError, &'static str)> {
        let version = &latest.version;
        let cache_dir = self.cache_dir(version);
        let archive = self.archive_path(version);

        // 1. 尝试复用已预下载的缓存包（本地重算 SHA-256，约几十毫秒）
        if let Some(meta) = self.read_staged(version) {
            if meta.sha256.eq_ignore_ascii_case(&pkg.sha256) && archive.is_file() {
                self.set_job(Job::Verifying { version: version.clone(), kind: "core".into() });
                let a = archive.clone();
                let local_sha = tokio::task::spawn_blocking(move || crate::platform::sha256_file(&a))
                    .await
                    .ok()
                    .and_then(|r| r.ok());
                if local_sha.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&pkg.sha256)) {
                    return Ok(archive);
                }
                let _ = std::fs::remove_dir_all(&cache_dir);
            }
        }

        // 2. 断点续传 + 自动退避重试下载
        std::fs::create_dir_all(&cache_dir).map_err(|e| (LocalError::from(e), "downloading"))?;
        let expected_size = Some(pkg.size_bytes).filter(|n| *n > 0);
        self.set_job(Job::Downloading {
            version: version.clone(),
            done: 0,
            total: expected_size,
            speed_bps: 0,
            eta_seconds: None,
            resumed_from: 0,
            attempt: 1,
            background,
            kind: "core".into(),
        });
        let sha = self
            .account
            .platform()
            .download_resumable(&pkg.url, &archive, expected_size, MAX_PACKAGE, cancel, |p| {
                *lock(&self.job) = Job::Downloading {
                    version: version.clone(),
                    done: p.done,
                    total: p.total.or(expected_size),
                    speed_bps: p.speed_bps,
                    eta_seconds: p.eta_seconds,
                    resumed_from: p.resumed_from,
                    attempt: p.attempt,
                    background,
                    kind: "core".into(),
                };
            })
            .await
            .map_err(|e| match e {
                crate::platform::DownloadError::Cancelled => (LocalError::new("UPDATE_CANCELLED"), "downloading"),
                crate::platform::DownloadError::Failed(err) => (LocalError::new("UPDATE_DOWNLOAD_FAILED").with("detail", err.to_string()), "downloading"),
            })?;

        // 3. 校验 SHA-256
        self.set_job(Job::Verifying { version: version.clone(), kind: "core".into() });
        if !sha.eq_ignore_ascii_case(&pkg.sha256) {
            let _ = std::fs::remove_dir_all(&cache_dir);
            return Err((LocalError::new("UPDATE_CHECKSUM"), "verifying"));
        }

        // 4. 写入缓存元数据并清理其他版本的旧缓存
        let size_bytes = std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(pkg.size_bytes);
        let meta = StagedMeta {
            version: version.clone(),
            sha256: pkg.sha256.clone(),
            size_bytes,
            downloaded_at: crate::util::now_rfc3339(),
            package: pkg.package.clone(),
        };
        if let Ok(json) = serde_json::to_string(&meta) {
            let _ = std::fs::write(cache_dir.join("meta.json"), json);
        }
        prune_other_caches(&self.paths.home, version);
        Ok(archive)
    }

    async fn prefetch(&self, background: bool, cancel: CancellationToken) -> Result<String, LocalError> {
        let cached = lock(&self.latest).clone().filter(|l| l.available);
        let latest = match cached {
            Some(l) if background => l,
            _ => self.check().await?,
        };
        if !latest.available {
            return Err(LocalError::new("UPDATE_NONE"));
        }
        let pkg = latest
            .packages
            .iter()
            .find(|p| p.package == package_kind())
            .cloned()
            .ok_or_else(|| LocalError::new("UPDATE_UNSUPPORTED").with("reason", "no_package"))?;
        if !looks_like_version(&latest.version) || pkg.sha256.len() != 64 {
            return Err(LocalError::new("UPDATE_FAILED").with("detail", "bad release info"));
        }
        self.ensure_archive(&latest, &pkg, background, cancel).await.map_err(|(e, _)| e)?;
        Ok(latest.version)
    }

    async fn install(&self, dir: Option<&Path>, auto: bool, cancel: CancellationToken) -> Result<String, (LocalError, &'static str)> {
        let latest = self.check().await.map_err(|e| (e, "checking"))?;
        if !latest.available {
            return Err((LocalError::new("UPDATE_NONE"), "checking"));
        }
        let pkg = latest
            .packages
            .iter()
            .find(|p| p.package == package_kind())
            .cloned()
            .ok_or_else(|| (LocalError::new("UPDATE_UNSUPPORTED").with("reason", "no_package"), "checking"))?;
        let version = latest.version.clone();
        if !looks_like_version(&version) || pkg.sha256.len() != 64 {
            return Err((LocalError::new("UPDATE_FAILED").with("detail", "bad release info"), "checking"));
        }

        let archive = self.ensure_archive(&latest, &pkg, false, cancel).await?;

        self.set_job(Job::Extracting { version: version.clone() });
        let work = self.paths.home.join("updates").join("work");
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).map_err(|e| (LocalError::from(e), "extracting"))?;
        let staged = work.join("staged");
        let (archive2, staged2) = (archive.clone(), staged.clone());
        tokio::task::spawn_blocking(move || extract(&archive2, &staged2))
            .await
            .map_err(|e| (LocalError::from(anyhow::anyhow!(e)), "extracting"))?
            .map_err(|e| (e, "extracting"))?;

        let src = staged.join("looklook");
        let exe = if cfg!(windows) { "looklook.exe" } else { "looklook" };
        if !src.join(exe).is_file() || !src.join(crate::paths::TERM_EXE).is_file() {
            return Err((LocalError::new("UPDATE_FAILED").with("detail", "incomplete package"), "extracting"));
        }

        // 全平台安装前冒烟验证：确保新二进制能正常启动且版本号一致，防止替换后无法启动
        let exe_check = src.join(exe);
        let ver_check = version.clone();
        tokio::task::spawn_blocking(move || verify_staged_binary(&exe_check, &ver_check))
            .await
            .map_err(|e| (LocalError::from(anyhow::anyhow!(e)), "verifying"))?
            .map_err(|d| (fail(d), "verifying"))?;

        self.set_job(Job::Installing { version: version.clone() });
        if !auto {
            // 用户手动安装：之前判定为坏的版本也再试一次
            let mut bad: Vec<String> = self.store.get(BAD_KEY).ok().flatten().unwrap_or_default();
            bad.retain(|v| *v != version);
            let _ = self.store.set(BAD_KEY, &bad);
        }
        match dir {
            // macOS 应用包：整个换成安装包里签好的新应用包（见 replace_bundle）
            Some(dir) if bundle_root(dir).is_some() && new_bundle(&staged).is_some() => {
                let (app, root) = (new_bundle(&staged).unwrap_or_default(), bundle_root(dir).unwrap_or_default());
                let (src2, dir2) = (src.clone(), dir.to_path_buf());
                tokio::task::spawn_blocking(move || match replace_bundle(&app, &root) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        // 应用包所在的文件夹写不进去（例如普通用户账户、应用程序文件夹归管理员）：换掉整个 Contents，签名照样完整
                        tracing::warn!(error = %e, "整个替换应用包失败，改为替换应用包的 Contents");
                        match replace_contents(&app, &root) {
                            Ok(()) => Ok(()),
                            Err(e) => {
                                // 最后退回到换包里的文件（能用，只是签名不完整，macOS 会再问一次文件夹访问权限）
                                tracing::warn!(error = %e, "替换 Contents 失败，改为替换包里的文件");
                                apply(&src2, &dir2)
                            }
                        }
                    }
                })
                .await
                .map_err(|e| (LocalError::from(anyhow::anyhow!(e)), "installing"))?
                .map_err(|e| (e, "installing"))?;
            }
            Some(dir) => {
                let (src2, dir2) = (src.clone(), dir.to_path_buf());
                tokio::task::spawn_blocking(move || apply(&src2, &dir2))
                    .await
                    .map_err(|e| (LocalError::from(anyhow::anyhow!(e)), "installing"))?
                    .map_err(|e| (e, "installing"))?;
            }
            None => {
                let (src2, home, v) = (src.clone(), self.paths.home.clone(), version.clone());
                let placed = tokio::task::spawn_blocking(move || crate::versions::install_staged(&home, &src2, &v))
                    .await
                    .map_err(|e| (LocalError::from(anyhow::anyhow!(e)), "installing"))?;
                let placed = placed.map_err(|d| (fail(d), "installing"))?;
                tracing::info!(dir = %placed.display(), "新版本已放进数据目录");
            }
        }
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(self.cache_dir(&version));
        // 运行文件自校验的基准随新版本重新记录（否则新版本启动时会报“运行文件被改过”）
        let _ = self.store.remove("self_hash");
        // 新版本启动后提示“已更新”，带上这次的更新说明
        let _ = self.store.set(
            JUST_UPDATED_KEY,
            &JustUpdated { from: VERSION.into(), to: version.clone(), notes: latest.notes.clone(), auto, kind: "core".into() },
        );
        Ok(version)
    }
}

/// 清理除 `keep_version` 之外的预下载缓存目录。
fn prune_other_caches(home: &Path, keep_version: &str) {
    let dir = home.join("updates").join("cache");
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    for e in rd.filter_map(|e| e.ok()) {
        if e.file_name().to_string_lossy() != keep_version {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// 替换前冒烟验证：运行新二进制 `--version` 确认架构正确、可执行且版本号匹配。
fn verify_staged_binary(exe: &Path, version: &str) -> Result<(), String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--version").env(crate::versions::NO_VERSIONS_ENV, "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).split_whitespace().any(|w| w == version) => Ok(()),
        Ok(o) => Err(format!("new version check failed: {}", String::from_utf8_lossy(&o.stdout).trim())),
        Err(e) => Err(format!("new version doesn't run: {e}")),
    }
}

fn looks_like_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

fn fail(detail: impl std::fmt::Display) -> LocalError {
    LocalError::new("UPDATE_FAILED").with("detail", detail.to_string())
}

/// 解压安装包。Linux / macOS 自带 tar；Windows 10 起自带的 tar.exe（bsdtar）也能解 zip，不行再用 PowerShell。
fn extract(archive: &Path, to: &Path) -> Result<(), LocalError> {
    std::fs::create_dir_all(to)?;
    let mut tar = std::process::Command::new("tar");
    tar.arg(if cfg!(windows) { "-xf" } else { "-xzf" }).arg(archive).arg("-C").arg(to);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        tar.creation_flags(0x0800_0000);
    }
    let ok = tar.output().map(|o| o.status.success()).unwrap_or(false);
    if ok {
        return Ok(());
    }
    if cfg!(windows) {
        let script = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            archive.display().to_string().replace('\'', "''"),
            to.display().to_string().replace('\'', "''")
        );
        let mut ps = std::process::Command::new("powershell");
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            ps.creation_flags(0x0800_0000);
        }
        if ps.output().map(|o| o.status.success()).unwrap_or(false) {
            return Ok(());
        }
    }
    Err(fail("extract failed"))
}

/// 换掉的旧文件名：`looklook` → `looklook.old`；Windows 上旧的 `.old` 还被占用（上一个版本还在跑）删不掉时换个名字。
fn backup_name(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let first = dest.with_file_name(format!("{name}.old"));
    let _ = remove_any(&first);
    if !first.exists() {
        return first;
    }
    dest.with_file_name(format!("{name}.old{}", crate::util::random_id(4)))
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// 程序在 macOS 应用包里时（`X.app/Contents/MacOS`），应用包的位置。
fn bundle_root(exe_dir: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") || !exe_dir.ends_with("Contents/MacOS") {
        return None;
    }
    let root = exe_dir.parent()?.parent()?;
    root.extension().is_some_and(|e| e == "app").then(|| root.to_path_buf())
}

/// macOS 的安装包在 `looklook/` 旁边还带着签好的整个应用包（scripts/package.sh）。
fn new_bundle(staged: &Path) -> Option<PathBuf> {
    std::fs::read_dir(staged).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.is_dir() && p.extension().is_some_and(|e| e == "app"))
}

/// 整个替换 macOS 应用包。只换包里的文件会破坏应用包的签名（签名封着包里每个文件），
/// macOS 认不出是同一个应用，升级后又问一遍“是否允许访问文稿 / 桌面 / 下载文件夹”；
/// 整个换成同一张证书签好的新包，系统认得是同一个应用，之前给过的权限还在。
/// 新包先放到旁边的临时名，旧包改名备份，新包改名到位；出错时放回旧包。正在运行的程序不受影响（文件还开着）。
fn replace_bundle(app: &Path, root: &Path) -> std::io::Result<()> {
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = root.with_file_name(format!(".{name}.new"));
    let backup = root.with_file_name(format!(".{name}.old"));
    let _ = remove_any(&tmp);
    let _ = remove_any(&backup);
    // 下载目录和应用程序文件夹一般在同一个卷上，直接挪；不在时复制
    let moved = std::fs::rename(app, &tmp).is_ok();
    if !moved {
        copy_tree(app, &tmp).inspect_err(|_| {
            let _ = remove_any(&tmp);
        })?;
    }
    // 失败时挪走的新包放回原处：压缩包里 looklook/ 的随包文件是指向它的链接，退回替换文件时还要用
    let undo = || {
        if !moved || std::fs::rename(&tmp, app).is_err() {
            let _ = remove_any(&tmp);
        }
    };
    std::fs::rename(root, &backup).inspect_err(|_| undo())?;
    if let Err(e) = std::fs::rename(&tmp, root) {
        let _ = std::fs::rename(&backup, root);
        undo();
        return Err(e);
    }
    let _ = remove_any(&backup);
    Ok(())
}

/// 应用包本身改不了名（所在文件夹没有写权限）时：在包里把 `Contents` 整个换掉。签名只封 `Contents` 里的东西，
/// 整个换成新包的 `Contents` 签名就是完整的；包的根目录里不能留别的东西（会被判成签名无效），备份和临时目录用完就删。
fn replace_contents(app: &Path, root: &Path) -> std::io::Result<()> {
    let (new, cur) = (app.join("Contents"), root.join("Contents"));
    let tmp = root.join(".Contents.new");
    let backup = root.join(".Contents.old");
    let _ = remove_any(&tmp);
    let _ = remove_any(&backup);
    let moved = std::fs::rename(&new, &tmp).is_ok();
    if !moved {
        copy_tree(&new, &tmp).inspect_err(|_| {
            let _ = remove_any(&tmp);
        })?;
    }
    let undo = || {
        if !moved || std::fs::rename(&tmp, &new).is_err() {
            let _ = remove_any(&tmp);
        }
    };
    std::fs::rename(&cur, &backup).inspect_err(|_| undo())?;
    if let Err(e) = std::fs::rename(&tmp, &cur) {
        let _ = std::fs::rename(&backup, &cur);
        undo();
        return Err(e);
    }
    let _ = remove_any(&backup);
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Windows 上改名偶尔会被别的程序挡住（拒绝访问 / 文件正被使用），例如杀毒软件正在扫描刚复制好的程序，
/// 一般几秒内就放开了：重试一会儿。
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if cfg!(windows) && tries < 20 && (e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32)) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            r => return r,
        }
    }
}

/// 把解压出来的文件放进安装目录。每一项：旧的改名备份 → 新的放到位；出错时撤销已做的替换。
/// 文件先复制成临时名再改名到位。目录不这样做：Windows 上目录里只要有文件被打开（杀毒软件在扫描刚复制的程序），
/// 整个目录就不能改名（拒绝访问），所以旧目录挪开后直接复制到原位置。
fn apply(src: &Path, dir: &Path) -> Result<(), LocalError> {
    let res = resource_dir(dir);
    let bundled = res != dir;
    let mut items: Vec<PathBuf> = std::fs::read_dir(src)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        // 应用包由 .dmg 安装，不需要压缩包里的安装/卸载脚本
        .filter(|p| !bundled || p.extension().is_none_or(|e| e != "sh"))
        .collect();
    // 主程序最后换：前面任何一步失败，正在运行的版本都完好
    let exe = if cfg!(windows) { "looklook.exe" } else { "looklook" };
    items.sort_by_key(|p| p.file_name().is_some_and(|n| n == exe));
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = vec![];
    let result = (|| -> std::io::Result<()> {
        for item in &items {
            let Some(name) = item.file_name() else { continue };
            // 出错时说明是哪个文件
            let at = |e: std::io::Error| std::io::Error::new(e.kind(), format!("{}: {e}", name.to_string_lossy()));
            let to = if name == exe { dir } else { res.as_path() };
            let dest = to.join(name);
            let tmp = (!item.is_dir()).then(|| to.join(format!(".{}.new", name.to_string_lossy())));
            if let Some(tmp) = &tmp {
                let _ = remove_any(tmp);
                copy_tree(item, tmp).map_err(at)?;
            }
            let backup = if dest.exists() {
                let b = backup_name(&dest);
                if let Some(parent) = b.parent() {
                    std::fs::create_dir_all(parent).map_err(at)?;
                }
                rename_retry(&dest, &b).map_err(at)?;
                Some(b)
            } else {
                None
            };
            done.push((dest.clone(), backup));
            match &tmp {
                Some(tmp) => rename_retry(tmp, &dest).map_err(at)?,
                None => copy_tree(item, &dest).map_err(at)?,
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        for (dest, backup) in done.into_iter().rev() {
            let _ = remove_any(&dest);
            if let Some(b) = backup {
                let _ = rename_retry(&b, &dest);
            }
        }
        return Err(fail(e));
    }
    // 删掉备份（Windows 上运行中的程序删不掉，留到下次启动时清理）
    for (dest, backup) in done {
        if let Some(b) = backup {
            let _ = remove_any(&b);
            // 会话保持程序的备份目录（程序没在运行时已经删空）
            if b.parent() != dest.parent() {
                let _ = b.parent().map(std::fs::remove_dir);
            }
        }
    }
    Ok(())
}

/// Windows 的压缩包把 trz.exe / tsz.exe 放在顶层（见 paths.rs 的 `TRZSZ_DIR`），启动时挪进 trzsz 目录。
/// 要在找随包 trzsz（`paths::find_trzsz`）之前调用。
pub fn settle_trzsz() {
    let Ok(dir) = install_dir() else { return };
    settle_trzsz_in(&resource_dir(&dir));
}

fn settle_trzsz_in(res: &Path) {
    let sub = res.join(crate::paths::TRZSZ_DIR);
    for name in crate::paths::TRZSZ_EXES {
        let flat = res.join(name);
        if !flat.is_file() {
            continue;
        }
        let dest = sub.join(name);
        let moved = std::fs::create_dir_all(&sub).and_then(|_| {
            // 旧的可能正在终端里运行：改名挪开，下次启动时清理
            let backup = if dest.exists() {
                let b = backup_name(&dest);
                rename_retry(&dest, &b)?;
                Some(b)
            } else {
                None
            };
            rename_retry(&flat, &dest).inspect_err(|_| {
                if let Some(b) = &backup {
                    let _ = std::fs::rename(b, &dest);
                }
            })?;
            if let Some(b) = backup {
                let _ = remove_any(&b);
            }
            Ok(())
        });
        if let Err(e) = moved {
            tracing::warn!(file = %flat.display(), error = %e, "无法把随包的 trzsz 放进 trzsz 目录");
        }
    }
}

/// 启动时清理上次更新留下的备份文件、临时工作目录与已过期的预下载缓存（比当前版本新的缓存保留）。
fn cleanup_leftovers(paths: &Paths) {
    let updates = paths.home.join("updates");
    let _ = std::fs::remove_dir_all(updates.join("work"));
    // 清理旧版扁平下载文件（保留 cache/ 里比当前版本更新的预下载包）
    if let Ok(rd) = std::fs::read_dir(&updates) {
        for e in rd.filter_map(|e| e.ok()) {
            if e.file_name().to_string_lossy() != "cache" {
                let _ = remove_any(&e.path());
            }
        }
    }
    if let Ok(cur) = semver::Version::parse(VERSION) {
        if let Ok(rd) = std::fs::read_dir(updates.join("cache")) {
            for e in rd.filter_map(|e| e.ok()) {
                let name = e.file_name().to_string_lossy().into_owned();
                let keep = semver::Version::parse(&name).is_ok_and(|v| v > cur);
                if !keep {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }
    let Ok(dir) = install_dir() else { return };
    let res = resource_dir(&dir);
    let trzsz = res.join(crate::paths::TRZSZ_DIR);
    let dirs = if res == dir { vec![dir, trzsz] } else { vec![dir, res, trzsz] };
    for e in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().filter_map(|e| e.ok()) {
        let name = e.file_name().to_string_lossy().into_owned();
        let backup = name.contains(".old") && !name.starts_with('.');
        let tmp = name.starts_with('.') && name.ends_with(".new");
        // 会话保持程序的旧文件可能还在被后台任务使用（Windows 上删不掉，忽略即可）
        if backup || tmp {
            let _ = remove_any(&e.path());
        }
    }
}

static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static UPDATE_RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn request_restart() {
    RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn request_update_restart() {
    UPDATE_RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
    RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub fn restart_requested() -> bool {
    RESTART.load(std::sync::atomic::Ordering::SeqCst)
}

pub fn update_restart_requested() -> bool {
    UPDATE_RESTART.load(std::sync::atomic::Ordering::SeqCst)
}

/// 被系统服务管理器管着（它会在非零退出后用新文件重新拉起）。
fn supervised() -> bool {
    std::env::var_os("INVOCATION_ID").is_some() || launchd_keeps_alive()
}

/// macOS：只有安装脚本的登录项（Label `com.looklook.client`，带 `KeepAlive`）会在非零退出后重新拉起。
/// 从访达/程序坞打开的应用 `XPC_SERVICE_NAME` 是 `application.com.looklook.client.…`，桌面应用自己写的登录项
/// 也没有 `KeepAlive`：这两种情况退出后没人拉起，要自己启动新版本（用户报告：Mac 上手动更新后没有重启）。
fn launchd_keeps_alive() -> bool {
    const LABEL: &str = "com.looklook.client";
    if std::env::var("XPC_SERVICE_NAME").ok().as_deref() != Some(LABEL) {
        return false;
    }
    let plist = dirs::home_dir().map(|h| h.join("Library/LaunchAgents").join(format!("{LABEL}.plist")));
    plist.and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|s| s.contains("KeepAlive"))
}

/// 更新后重启（run() 收尾完成后调用，不返回）。
pub fn restart_now() -> ! {
    if supervised() {
        tracing::info!("交给系统服务重新启动新版本");
        crate::util::exit_now(RESTART_EXIT_CODE);
    }
    #[cfg(target_os = "macos")]
    relaunch_bundle();
    match exe_path() {
        Some(exe) => {
            let mut cmd = std::process::Command::new(exe);
            cmd.args(std::env::args_os().skip(1)).env(RESTART_ENV, "1").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(unix)]
            unsafe {
                use std::os::unix::process::CommandExt;
                // 新会话：不随启动它的终端一起被关掉
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            }
            if let Err(e) = cmd.spawn() {
                tracing::error!(error = %e, "无法启动新版本，请手动启动看看");
            }
        }
        None => tracing::error!("找不到程序路径，请手动启动看看"),
    }
    crate::util::exit_now(0);
}

/// macOS 应用包：等自己退出后经 LaunchServices（`open`）打开新版本，成功时不返回。
/// 直接由旧进程拉起的新进程，系统把它的隐私权限（文稿 / 桌面 / 完全磁盘访问……）记在拉起它的旧进程名下，
/// 而旧版本的应用包已经被换掉、验不过签名，于是升级后又问一遍授权。经 `open` 打开的新进程自己就是负责的应用。
/// 等旧进程退出再打开：它还在时 `open` 只会激活它（同一个应用），新进程也会把窗口交给它（单实例）。
#[cfg(target_os = "macos")]
fn relaunch_bundle() {
    let Some(app) = exe_path().and_then(|e| e.parent().and_then(bundle_root)) else { return };
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(r#"pid=$1; shift; i=0; while kill -0 "$pid" 2>/dev/null && [ $i -lt 300 ]; do sleep 0.1; i=$((i + 1)); done; exec /usr/bin/open "$@""#)
        .arg("sh")
        .arg(std::process::id().to_string());
    // 登录自启（--no-browser）重启时不抢到前台
    if args.iter().any(|a| a == "--no-browser") {
        cmd.arg("-g");
    }
    cmd.arg(&app);
    if !args.is_empty() {
        cmd.arg("--args").args(&args);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(_) => {
            tracing::info!(app = %app.display(), "退出后经 open 打开新版本");
            crate::util::exit_now(0);
        }
        Err(e) => tracing::warn!(error = %e, "无法经 open 打开新版本，直接启动"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_is_local_and_optional() {
        let store = Store::memory().unwrap();
        let mut settings = crate::settings::Settings::load(&store);
        assert!(settings.telemetry);
        let server = "https://looklook.test";
        assert!(install_id(&store, "http://looklook.test").is_none());
        if std::env::var("DO_NOT_TRACK").as_deref() != Ok("1") && std::env::var("LOOKLOOK_TELEMETRY").as_deref() != Ok("0") {
            let id = install_id(&store, server).unwrap();
            assert_eq!(id.len(), 32);
            assert_eq!(install_id(&store, server).unwrap(), id);
            assert_ne!(install_id(&store, "https://other.test").unwrap(), id);
        }
        settings.telemetry = false;
        assert!(!settings.save(&store, 1).unwrap());
        assert!(install_id(&store, server).is_none());
    }

    #[test]
    fn terminals_keep_auto_update_waiting() {
        touch_terminals();
        assert!(terminals_idle_ms().is_some_and(|ms| ms < AUTO_IDLE_MS));
        let g = TerminalGuard::new();
        assert_eq!(terminals_idle_ms(), None, "有终端连着");
        drop(g);
        TERMINALS_SEEN.store(crate::util::system_ms() - AUTO_IDLE_MS, std::sync::atomic::Ordering::Relaxed);
        assert!(terminals_idle_ms().is_some_and(|ms| ms >= AUTO_IDLE_MS));
    }

    #[test]
    fn versions() {
        assert!(looks_like_version("1.2.0") && looks_like_version("1.2.0-beta.1"));
        assert!(!looks_like_version("") && !looks_like_version("../x") && !looks_like_version("1 2"));
    }

    #[test]
    fn apply_replaces_files_and_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dir) = (tmp.path().join("src"), tmp.path().join("app"));
        std::fs::create_dir_all(src.join("fonts")).unwrap();
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(src.join("looklook"), "new").unwrap();
        std::fs::write(src.join("fonts/a.css"), "new-font").unwrap();
        std::fs::write(src.join("extra.txt"), "x").unwrap();
        std::fs::write(dir.join("looklook"), "old").unwrap();
        std::fs::write(dir.join("fonts/old.css"), "old-font").unwrap();
        std::fs::write(dir.join("keep.txt"), "k").unwrap();
        apply(&src, &dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("looklook")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join("fonts/a.css")).unwrap(), "new-font");
        assert!(!dir.join("fonts/old.css").exists(), "目录整体替换");
        assert!(dir.join("extra.txt").is_file() && dir.join("keep.txt").is_file());
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(!names.iter().any(|n| n.contains(".old") || n.ends_with(".new")), "{names:?}");
    }

    #[test]
    fn settle_moves_flat_trzsz_into_its_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let [trz, tsz] = crate::paths::TRZSZ_EXES;
        let sub = tmp.path().join(crate::paths::TRZSZ_DIR);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(trz), "old").unwrap();
        std::fs::write(tmp.path().join(trz), "new").unwrap();
        std::fs::write(tmp.path().join(tsz), "new").unwrap();
        settle_trzsz_in(tmp.path());
        assert_eq!(std::fs::read_to_string(sub.join(trz)).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(sub.join(tsz)).unwrap(), "new");
        assert!(!tmp.path().join(trz).exists() && !tmp.path().join(tsz).exists());
        let names: Vec<String> = std::fs::read_dir(&sub).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        settle_trzsz_in(tmp.path()); // 已经挪好时什么也不做
        assert_eq!(std::fs::read_to_string(sub.join(trz)).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn extracts_tar_gz() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("pkg/looklook")).unwrap();
        std::fs::write(tmp.path().join("pkg/looklook/looklook"), "bin").unwrap();
        let archive = tmp.path().join("p.tar.gz");
        let ok = std::process::Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(tmp.path().join("pkg")).arg("looklook").status().unwrap().success();
        assert!(ok);
        extract(&archive, &tmp.path().join("out")).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join("out/looklook/looklook")).unwrap(), "bin");
    }

    /// macOS 压缩包里 looklook/ 的随包文件是指向 Looklook.app 的链接（scripts/package.sh）：替换文件时复制真文件。
    #[cfg(unix)]
    #[test]
    fn apply_follows_links_into_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let res = tmp.path().join("pkg/Looklook.app/Contents/Resources");
        std::fs::create_dir_all(res.join("fonts")).unwrap();
        std::fs::write(res.join("fonts/a.woff2"), "font").unwrap();
        std::fs::write(res.join(crate::paths::TERM_EXE), "term").unwrap();
        let src = tmp.path().join("pkg/looklook");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("looklook"), "bin").unwrap();
        for n in ["fonts", crate::paths::TERM_EXE] {
            std::os::unix::fs::symlink(format!("../Looklook.app/Contents/Resources/{n}"), src.join(n)).unwrap();
        }
        assert!(src.join(crate::paths::TERM_EXE).is_file());
        let dir = tmp.path().join("app");
        std::fs::create_dir_all(&dir).unwrap();
        apply(&src, &dir).unwrap();
        for (p, want) in [("fonts/a.woff2", "font"), (crate::paths::TERM_EXE, "term"), ("looklook", "bin")] {
            assert!(!std::fs::symlink_metadata(dir.join(p)).unwrap().is_symlink(), "{p}");
            assert_eq!(std::fs::read_to_string(dir.join(p)).unwrap(), want);
        }
    }

    /// 整个替换应用包失败时，新包放回原处（退回替换文件时还要用到它）
    #[test]
    fn replace_bundle_failure_keeps_new_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("staged/Looklook.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(app.join("Contents/x"), "new").unwrap();
        // 旧应用包不存在：把它改名备份这一步失败
        let root = tmp.path().join("Applications/Looklook.app");
        std::fs::create_dir_all(root.parent().unwrap()).unwrap();
        assert!(replace_bundle(&app, &root).is_err());
        assert_eq!(std::fs::read_to_string(app.join("Contents/x")).unwrap(), "new");
        assert!(!tmp.path().join("Applications/.Looklook.app.new").exists());
    }

    #[test]
    fn replace_contents_swaps_whole_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("staged/Looklook.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/looklook"), "new").unwrap();
        let root = tmp.path().join("Applications/Looklook.app");
        std::fs::create_dir_all(root.join("Contents/MacOS")).unwrap();
        std::fs::write(root.join("Contents/MacOS/looklook"), "old").unwrap();
        std::fs::write(root.join("Contents/stale"), "old").unwrap();
        replace_contents(&app, &root).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("Contents/MacOS/looklook")).unwrap(), "new");
        assert!(!root.join("Contents/stale").exists());
        // 包的根目录里只有 Contents（多出来的东西会让签名无效）
        let names: Vec<_> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("Contents")]);
    }

    #[test]
    fn replace_contents_failure_keeps_both() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("staged/Looklook.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(app.join("Contents/x"), "new").unwrap();
        // 旧应用包里没有 Contents：备份这一步失败
        let root = tmp.path().join("Applications/Looklook.app");
        std::fs::create_dir_all(&root).unwrap();
        assert!(replace_contents(&app, &root).is_err());
        assert_eq!(std::fs::read_to_string(app.join("Contents/x")).unwrap(), "new");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn prune_other_caches_keeps_only_target() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("updates/cache");
        std::fs::create_dir_all(cache.join("1.0.0")).unwrap();
        std::fs::create_dir_all(cache.join("1.1.0")).unwrap();
        std::fs::write(cache.join("1.1.0/pkg.tar.gz"), "hello").unwrap();
        prune_other_caches(tmp.path(), "1.1.0");
        assert!(!cache.join("1.0.0").exists());
        assert!(cache.join("1.1.0/pkg.tar.gz").is_file());
        let sha = crate::platform::sha256_file(&cache.join("1.1.0/pkg.tar.gz")).unwrap();
        assert_eq!(sha, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
    }
}

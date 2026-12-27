//! AI 编程工具（Claude Code、Codex、Antigravity）的新版本检查和更新：AI 助手页“AI 工具版本”卡片（Ai.jsx）。
//!
//! - **查新版本**：后台每 [`CHECK_EVERY`] 查一次 npm 官方源上的最新版（`latest` 标签），
//!   界面上也能点“检查更新”立刻查。Claude Code、Codex 都发在 npm 上，别的安装方式（安装脚本、Homebrew）也拿它当新版本号。
//!   Antigravity（agy）不在 npm 上：问它自己的更新服务（[`AGY_UPDATER`] 首页写着 `Stable Version: x.y.z`），
//!   更新用 `agy update`（agy 自己下载、换掉）。
//! - **按用户实际的安装方式更新**（[`locate`] 看程序装在哪）：
//!   - npm / pnpm / bun 全局装的：同一个包管理器装到查到的那个版本，用查到版本的那个源（国内连得上）；
//!   - Claude Code 官方安装脚本装的（`~/.local/share/claude/versions/<版本>`）、认不出来的 Claude Code：`claude update`；
//!   - Homebrew：`brew upgrade [--cask] <名字>`；
//!   - Claude 桌面版自带的 Claude Code：桌面版自己更新，这里不动；认不出的 Codex：提示用户按自己的方式更新。
//! - **自动更新**：每个工具一个开关（默认关，存在本机，不同步——各台电脑装法不一样）。开着的、有新版本时，
//!   等到没有会话正在用它（AI 在回复、等你确认、后台有任务；Windows 上只要有它的进程在运行就等，文件被占用换不掉）再装，
//!   不打断在跑的会话。已经打开、停着的会话不受影响，下次启动才用新版本（Codex 对话模式的 app-server 空闲时自己换）。
//!   同一个版本更新失败的，[`RETRY_MS`] 后再试；装完版本没变的（渠道还没有这个版本）不再试。
//! - 安装任务和“一键安装”共用 tools.rs 的后台任务（同一个工具同时只跑一个），进度看 `GET /tools/install/{tool}`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::chat::Chat;
use crate::error::LocalError;
use crate::instances::Instances;
use crate::store::Store;

pub const AGENTS: [&str; 3] = ["claude", "codex", "agy"];
/// agy 自己的更新服务（agy 程序里写的地址）：首页是 `Antigravity CLI auto updater is running! Stable Version: 1.5.13. Rolled out to 100%`
const AGY_UPDATER: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/";
/// 多久查一次新版本
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// 自动更新多久看一次（有没有新版本、工具空不空闲）
const TICK: Duration = Duration::from_secs(5 * 60);
/// 启动后多久开始第一次（别和启动时的其他事挤在一起）
const FIRST: Duration = Duration::from_secs(90);
/// 同一个版本自动更新失败后，隔多久再试
const RETRY_MS: i64 = 24 * 3600 * 1000;
const KEY: &str = "agent_update";

/// 存在本机数据库里的（kv：[`KEY`]）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Saved {
    /// 开了自动更新的工具
    #[serde(default)]
    auto: BTreeMap<String, bool>,
    /// 查到的最新版本
    #[serde(default)]
    latest: BTreeMap<String, Latest>,
    /// 上次查新版本的时间（毫秒）
    #[serde(default)]
    checked_at: Option<i64>,
    /// 每个工具最近一次更新的结果
    #[serde(default)]
    last: BTreeMap<String, Outcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Latest {
    version: String,
    /// 查到它的源（tools.rs 的镜像名）：装的时候用同一个
    mirror: String,
}

/// 一次更新的结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    /// 要装的版本
    pub target: String,
    pub from: Option<String>,
    /// 装完后的版本
    pub to: Option<String>,
    pub ok: bool,
    /// 失败的原因（界面翻译）：`perm` | `busy` | `network` | `disk` | `node` | `unchanged` | `failed`
    pub error: Option<String>,
    pub auto: bool,
    /// 毫秒
    pub at: i64,
}

static LOCK: Mutex<()> = Mutex::new(());

fn load(store: &Store) -> Saved {
    store.get(KEY).ok().flatten().unwrap_or_default()
}

/// 读改写一次（同一时间只有一个在改）
fn edit<R>(store: &Store, f: impl FnOnce(&mut Saved) -> R) -> Result<R, LocalError> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load(store);
    let r = f(&mut s);
    store.set(KEY, &s)?;
    Ok(r)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---------------- 装在哪、怎么装的 ----------------

/// 一个工具在这台电脑上的样子
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Installed {
    pub path: String,
    pub version: Option<String>,
    /// `npm` | `pnpm` | `bun` | `brew` | `native`（Claude Code 官方安装脚本）| `desktop`（Claude 桌面版自带）| `unknown`
    pub method: &'static str,
    /// 可执行文件虽在 PATH 里但实际损坏/不可运行（例如 npm 更新中途断网导致包或原生二进制缺失）
    #[serde(default)]
    pub broken: bool,
    /// Homebrew 的包名、是不是 cask
    #[serde(skip)]
    brew: Option<(String, bool)>,
}

/// 路径统一成小写、正斜杠，方便找特征目录
fn norm(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// 从找到的程序（PATH 里的，可能是链接或 Windows 的 `.cmd` 包装）认出安装方式；版本号能从文件读出来的顺便读出来
pub(crate) fn locate(tool: &str, program: &Path) -> Installed {
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let s = norm(&real);
    let mut out = Installed { path: program.display().to_string(), version: None, method: "unknown", broken: false, brew: None };
    // agy 只有官方安装器一种装法，自己能更新（`agy update`）
    if tool == "agy" {
        out.method = "native";
        return out;
    }
    if tool == "claude" && crate::agents::claude_desktop_bundled().is_some_and(|d| norm(&d) == s || norm(&d) == norm(program)) {
        out.method = "desktop";
        return out;
    }
    // Homebrew：…/Caskroom/<名字>/<版本>/… 或 …/Cellar/<名字>/<版本>/…
    for (dir, cask) in [("/caskroom/", true), ("/cellar/", false)] {
        if let Some(i) = s.find(dir) {
            let mut rest = s[i + dir.len()..].split('/');
            if let Some(name) = rest.next().filter(|n| !n.is_empty()) {
                out.method = "brew";
                out.brew = Some((name.to_string(), cask));
                out.version = rest.next().filter(|v| looks_like_version(v)).map(String::from);
                return out;
            }
        }
    }
    // Claude Code 官方安装脚本：~/.local/bin/claude → ~/.local/share/claude/versions/<版本>
    if tool == "claude" {
        if let Some(i) = s.find("/claude/versions/") {
            out.method = "native";
            out.version = s[i + "/claude/versions/".len()..].split('/').next().filter(|v| looks_like_version(v)).map(String::from);
            return out;
        }
        // Windows 上安装脚本直接放 ~/.local/bin/claude.exe（不是链接）
        if s.ends_with("/.local/bin/claude.exe") && dirs::home_dir().is_some_and(|h| h.join(".local/share/claude").is_dir()) {
            out.method = "native";
            return out;
        }
    }
    let Some(pkg) = crate::tools::package(tool) else { return out };
    if let Some(dir) = package_dir(&real, program, pkg) {
        let s = norm(&dir);
        out.method = if s.contains("/.bun/") {
            "bun"
        } else if s.contains("/pnpm/") || s.contains("/.pnpm/") {
            "pnpm"
        } else {
            "npm"
        };
        out.version = std::fs::read_to_string(dir.join("package.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|j| j["version"].as_str().map(String::from));
        return out;
    }
    // pnpm 的全局命令是脚本，不是链接，找不到包目录
    if s.contains("/pnpm/") {
        out.method = "pnpm";
    }
    out
}

/// 程序所在的 npm 包目录（`…/node_modules/<包名>`）：程序在包里面（链接解开以后），
/// 或者旁边就是 `node_modules`（Windows 上 npm 放在全局目录的 `.cmd` 包装）
fn package_dir(real: &Path, program: &Path, pkg: &str) -> Option<PathBuf> {
    let tail = format!("node_modules/{pkg}");
    if let Some(d) = real.ancestors().find(|d| norm(d).ends_with(&tail) && d.join("package.json").is_file()) {
        return Some(d.to_path_buf());
    }
    [program.parent(), real.parent()].into_iter().flatten().map(|d| d.join("node_modules").join(pkg)).find(|d| d.join("package.json").is_file())
}

/// 从真实包目录确定要写入的 npm 全局目录。入口可能是跨目录软链；
/// 当前 npm 的默认 prefix 和入口所在 bin 都不能证明包归它们管理。
pub(crate) fn npm_install_prefix(tool: &str, program: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(program).ok()?;
    let pkg = crate::tools::package(tool)?;
    let dir = package_dir(&real, program, pkg)?;
    #[cfg(unix)]
    if !real.starts_with(&dir) { return None; }
    let tail = if cfg!(windows) { format!("node_modules/{pkg}") } else { format!("lib/node_modules/{pkg}") };
    if !dir.ends_with(&tail) { return None; }
    let root = dir.ancestors().nth(Path::new(&tail).components().count())?;
    let value = root.to_str()?;
    if !root.is_absolute() || value.contains(['\n', '\r']) || (cfg!(windows) && value.contains(['%', '!', '"'])) {
        return None;
    }
    Some(root.to_path_buf())
}

fn looks_like_version(v: &str) -> bool {
    let s = v.trim();
    if s != v { return false; }
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    let body = s.strip_prefix('v').unwrap_or(s);
    if !body.contains('.') {
        return false;
    }
    // 严格只允许 ASCII 字母、数字、点与连字符（拒绝空格、+ 与任何 shell 元字符），且首段必须为纯数字
    body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && body.split(['.', '-']).next().is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

const INSTALLED_TTL: Duration = Duration::from_secs(60);
static INSTALLED_CACHE: Mutex<Option<(Instant, BTreeMap<&'static str, Option<Installed>>)>> = Mutex::new(None);
static INSTALLED_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static INSTALLED_REFRESHING: AtomicBool = AtomicBool::new(false);

/// 安装/更新或用户手动点击“检查更新”时清掉本机版本缓存
pub fn invalidate_installed_cache() {
    *INSTALLED_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 读不出来时问程序自己：`claude --version` → `2.1.3 (Claude Code)`，`codex --version` → `codex-cli 0.164.0`
pub(crate) async fn ask_version(shell: &str, program: &str) -> Option<String> {
    fn parse(stdout: &[u8]) -> Option<String> {
        let text = String::from_utf8_lossy(stdout);
        text.split_whitespace().map(|w| w.trim_start_matches('v')).find(|w| looks_like_version(w)).map(String::from)
    }
    #[cfg(unix)]
    {
        // 直接起程序（带上已缓存的 user_path），省掉再起一遍登录 shell 的开销
        let mut cmd = tokio::process::Command::new(program);
        cmd.arg("--version").stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        if let Some(path) = crate::chat::codex_app::launch_path(shell, Path::new(program)).await {
            cmd.env("PATH", path);
        }
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
            if let Some(v) = parse(&out.stdout).filter(|_| out.status.success()) {
                return Some(v);
            }
        }
    }
    let out = crate::agents::cli_output(shell, program, &["--version"], &[], Duration::from_secs(15)).await.ok()?;
    if out.status.success() { parse(&out.stdout) } else { None }
}

/// 三个工具现在装没装、装在哪、什么版本（实时探测，并刷新缓存）
pub async fn installed(shell: &str) -> BTreeMap<&'static str, Option<Installed>> {
    let _g = INSTALLED_LOCK.lock().await;
    let mut d = crate::tools::detect(shell).await;
    if d.claude.is_none() {
        d.claude = crate::agents::claude_fallback();
    }
    if d.agy.is_none() {
        d.agy = crate::agents::agy_fallback();
    }
    let probe = |tool: &'static str, path: Option<String>| async move {
        let found = match path {
            Some(p) => {
                let mut i = locate(tool, Path::new(&p));
                // Codex 的 npm 更新中途断网常留下半残包（package.json 还在但原生 vendor 二进制缺失，或仅剩断链/cmd 包装）；
                // 始终跑一次 `--version` 验证它真的能执行，跑不起来标为 broken，避免误报“已是最新”或无法恢复
                if tool == "codex" {
                    match ask_version(shell, &p).await {
                        Some(v) => {
                            i.version = Some(v);
                            i.broken = false;
                        }
                        None => {
                            i.version = None;
                            i.broken = true;
                        }
                    }
                } else if i.version.is_none() {
                    i.version = ask_version(shell, &p).await;
                    if i.version.is_none() {
                        i.broken = true;
                    }
                }
                Some(i)
            }
            None => None,
        };
        (tool, found)
    };
    let (c, x, a) = tokio::join!(probe("claude", d.claude), probe("codex", d.codex), probe("agy", d.agy));
    let out = BTreeMap::from([c, x, a]);
    *INSTALLED_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), out.clone()));
    out
}

/// 读取三个工具的安装状态：有缓存立即返回（过期时后台静默刷新，不阻塞 UI）
async fn installed_cached(shell: &str) -> BTreeMap<&'static str, Option<Installed>> {
    let cached = INSTALLED_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((at, map)) = cached {
        if at.elapsed() >= INSTALLED_TTL && !INSTALLED_REFRESHING.swap(true, Ordering::SeqCst) {
            let sh = shell.to_string();
            tokio::spawn(async move {
                let _ = installed(&sh).await;
                INSTALLED_REFRESHING.store(false, Ordering::SeqCst);
            });
        }
        return map;
    }
    installed(shell).await
}

/// 仅探测安装方式，目标版本必须通过包管理器的格式校验。不会执行生成的命令。
fn can_update(tool: &str, installed: &Installed) -> bool {
    update_command(tool, installed, "0.0.0").is_some()
}

/// 更新用的命令：`(界面上显示的, 交给 shell 跑的)`；这种装法不能由看看更新时 None
fn update_command(tool: &str, i: &Installed, target: &str) -> Option<(String, String)> {
    let quoted = if cfg!(windows) { format!("\"{}\"", i.path) } else { format!("'{}'", i.path.replace('\'', r"'\''")) };
    if tool == "agy" {
        return Some(("agy update".to_string(), format!("{quoted} update")));
    }
    let pkg = crate::tools::package(tool)?;
    let reg = crate::tools::OFFICIAL_REGISTRY;
    if matches!(i.method, "npm" | "pnpm" | "bun") && !looks_like_version(target) {
        return None;
    }
    let shown = match i.method {
        "npm" => {
            let prefix = npm_install_prefix(tool, Path::new(&i.path))?;
            let prefix = crate::tools::shell_quote(prefix.to_str()?);
            format!("npm install -g {pkg}@{target} --registry={reg} --prefix {prefix}")
        }
        "pnpm" => format!("pnpm add -g {pkg}@{target} --registry={reg}"),
        "bun" => format!("bun add -g {pkg}@{target} --registry={reg}"),
        "brew" => {
            let (name, cask) = i.brew.as_ref()?;
            format!("brew upgrade {}{name}", if *cask { "--cask " } else { "" })
        }
        "native" => "claude update".to_string(),
        "unknown" if tool == "claude" => "claude update".to_string(),
        _ => return None,
    };
    let line = match i.method {
        "npm" => format!("{shown} --loglevel=http --no-fund --no-audit"),
        "native" | "unknown" => format!("{quoted} update"),
        "brew" => format!("HOMEBREW_NO_INSTALL_CLEANUP=1 {shown}"),
        _ => shown.clone(),
    };
    Some((shown, line))
}

// ---------------- 新版本 ----------------

/// `a` 比 `b` 新：按 semver 比（`1.2.3` > `1.2.3-rc.1` > `1.2.3-alpha.3`）
pub fn newer(a: &str, b: &str) -> bool {
    cmp_version(a, b) == Some(std::cmp::Ordering::Greater)
}

fn cmp_version(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    fn parse(v: &str) -> Option<(Vec<u64>, Option<Vec<String>>)> {
        let v = v.trim().trim_start_matches('v');
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').map(String::from).collect())),
            None => (v, None),
        };
        let core: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
        Some((core?, pre))
    }
    let (ca, pa) = parse(a)?;
    let (cb, pb) = parse(b)?;
    let len = ca.len().max(cb.len());
    let pad = |c: &[u64]| (0..len).map(|i| c.get(i).copied().unwrap_or(0)).collect::<Vec<_>>();
    match pad(&ca).cmp(&pad(&cb)) {
        Ordering::Equal => {}
        o => return Some(o),
    }
    Some(match (pa, pb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            for (p, q) in x.iter().zip(&y) {
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return Some(o);
                }
            }
            x.len().cmp(&y.len())
        }
    })
}

/// agy 更新服务首页上的稳定版本号
fn agy_stable(page: &str) -> Option<String> {
    let rest = &page[page.find("Stable Version:")? + "Stable Version:".len()..];
    let v = rest.split_whitespace().next()?.trim_end_matches(['.', ',']);
    looks_like_version(v).then(|| v.to_string())
}

/// npm 官方源上的最新版（`latest` 标签）；agy 问它自己的更新服务
async fn fetch_latest(tool: &str) -> Option<Latest> {
    let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(15)).build().ok()?;
    if tool == "agy" {
        let r = client.get(AGY_UPDATER).send().await.and_then(reqwest::Response::error_for_status).ok()?;
        let v = agy_stable(&r.text().await.ok()?)?;
        return Some(Latest { version: v, mirror: "official".into() });
    }
    let pkg = crate::tools::package(tool)?;
    let url = format!("{}{}/latest", crate::tools::OFFICIAL_REGISTRY, pkg.replace('/', "%2f"));
    let r = client.get(&url).send().await.and_then(reqwest::Response::error_for_status).ok()?;
    let v = r.json::<Value>().await.ok().and_then(|j| j["version"].as_str().map(String::from))?;
    if !looks_like_version(&v) {
        return None;
    }
    Some(Latest { version: v, mirror: "official".to_string() })
}

/// 查一遍三个工具的最新版（查不到的保留上次的）
pub async fn check(store: &Store) -> Result<(), LocalError> {
    let mut found = BTreeMap::new();
    for tool in AGENTS {
        if let Some(l) = fetch_latest(tool).await {
            found.insert(tool.to_string(), l);
        }
    }
    let ok = !found.is_empty();
    edit(store, |s| {
        s.latest.extend(found);
        if ok {
            s.checked_at = Some(now_ms());
        }
    })?;
    if !ok {
        return Err(LocalError::new("AGENT_UPDATE_CHECK_FAILED"));
    }
    Ok(())
}

// ---------------- 在不在用 ----------------

/// 每个工具：正在用它的会话数（在忙的）、打开着的会话数、整台电脑上它的进程数（只在 Windows 上数）
#[derive(Debug, Default, Clone, Copy)]
struct Usage {
    busy: usize,
    open: usize,
    procs: usize,
}

impl Usage {
    /// 现在更新会打断正在用它的
    fn blocks(&self) -> bool {
        self.busy > 0 || self.procs > 0
    }
}

async fn usage(instances: &Instances, chat: &Chat) -> BTreeMap<&'static str, Usage> {
    let mut out: BTreeMap<&'static str, Usage> = AGENTS.iter().map(|t| (*t, Usage::default())).collect();
    for s in crate::idle_stop::list(instances, chat).await {
        let tool = s.tool.or_else(|| AGENTS.iter().copied().find(|t| *t == s.launch));
        if let Some(u) = tool.and_then(|t| out.get_mut(t)) {
            u.open += 1;
            u.busy += s.busy as usize;
        }
    }
    if cfg!(windows) {
        let counts = tokio::task::spawn_blocking(|| {
            let snap = crate::session_probe::Snapshot::take();
            AGENTS.map(|t| crate::session_probe::running_count(&snap, t))
        })
        .await
        .unwrap_or_default();
        for (t, n) in AGENTS.iter().zip(counts) {
            if let Some(u) = out.get_mut(t) {
                u.procs = n;
            }
        }
    }
    out
}

// ---------------- 更新 ----------------

/// npm 更新前备份现有包目录（含同作用域的平台原生依赖如 `@openai/codex-*`），
/// 更新中途断网弄坏原安装时自动回滚，保证工具仍可继续使用
struct NpmBackup {
    scope_dir: PathBuf,
    backup_dir: PathBuf,
    entries: Vec<String>,
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_symlink() {
            #[cfg(unix)]
            if let Ok(target) = std::fs::read_link(&from) {
                let _ = std::os::unix::fs::symlink(target, &to);
            }
        } else if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if ty.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn backup_npm_package(tool: &str, found: &Installed) -> Option<NpmBackup> {
    if found.method != "npm" || found.broken {
        return None;
    }
    let pkg = crate::tools::package(tool)?;
    let program = Path::new(&found.path);
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let pkg_dir = package_dir(&real, program, pkg)?;
    let scope_dir = pkg_dir.parent()?.to_path_buf();
    let pkg_short = pkg.rsplit('/').next()?;
    let backup_dir = scope_dir.join(format!(".looklook-backup-{tool}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&backup_dir);
    let mut entries = Vec::new();
    let prefix = format!("{pkg_short}-");
    let rd = std::fs::read_dir(&scope_dir).ok()?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == pkg_short || name.starts_with(&prefix) {
            if entry.path().is_dir() {
                if copy_dir_recursive(&entry.path(), &backup_dir.join(&name)).is_ok() {
                    entries.push(name);
                }
            }
        }
    }
    if entries.is_empty() {
        let _ = std::fs::remove_dir_all(&backup_dir);
        return None;
    }
    Some(NpmBackup { scope_dir, backup_dir, entries })
}

impl NpmBackup {
    fn restore(self) -> bool {
        let mut restored = false;
        for name in &self.entries {
            let src = self.backup_dir.join(name);
            let dst = self.scope_dir.join(name);
            if !src.is_dir() {
                continue;
            }
            let _ = std::fs::remove_dir_all(&dst);
            if std::fs::rename(&src, &dst).is_ok() || copy_dir_recursive(&src, &dst).is_ok() {
                restored = true;
            }
        }
        let _ = std::fs::remove_dir_all(&self.backup_dir);
        restored
    }

    fn cleanup(self) {
        let _ = std::fs::remove_dir_all(&self.backup_dir);
    }
}

/// pnpm 和 bun 的全局位置由它们自己的配置决定。写入前只读核对，避免
/// 切换环境后在另一份安装上运行全局更新。
async fn check_manager_bin(shell: &str, found: &Installed) -> Result<(), LocalError> {
    let args = match found.method {
        "pnpm" => "pnpm bin -g",
        "bun" => "bun pm bin -g",
        _ => return Ok(()),
    };
    let bin = crate::tools::global_bin(shell, args).await;
    let existing = Path::new(&found.path).parent().and_then(|d| d.canonicalize().ok());
    if existing.is_none() || existing != bin.and_then(|d| d.canonicalize().ok()) {
        return Err(LocalError::new("AGENT_UPDATE_MANUAL"));
    }
    Ok(())
}

fn verified_version<'a>(original: &Installed, current: Option<&'a Installed>, target: &str) -> Option<&'a str> {
    let now = current.filter(|i| !i.broken && i.path == original.path)?;
    let version = now.version.as_deref()?;
    if version == target || (!matches!(original.method, "npm" | "pnpm" | "bun") && newer(version, target)) {
        Some(version)
    } else {
        None
    }
}

// 在界面读取和执行之间安装可能改变。客户端只带回标识，不接受客户端提供的写路径。
pub(crate) fn source_id(i: &Installed) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (&i.path, i.method, &i.version, Path::new(&i.path).canonicalize().ok()).hash(&mut hash);
    format!("{:016x}", hash.finish())
}

pub(crate) enum Update<'a> {
    Auto,
    Manual(Option<&'a str>),
    Chat { target: &'a str, source: &'a str },
    Repair(&'a str),
}

pub(crate) async fn start(store: Arc<Store>, instances: Arc<Instances>, chat: Arc<Chat>, tool: &str, request: Update<'_>) -> Result<crate::tools::Job, LocalError> {
    let tool: &'static str = AGENTS.iter().copied().find(|t| *t == tool).ok_or_else(|| LocalError::invalid("tool", "enum"))?;
    if crate::tools::job(tool).is_some_and(|j| j.state == "running") {
        return Err(LocalError::new("AGENT_UPDATE_RUNNING"));
    }
    crate::tools::invalidate_detect_cache();
    let found = installed(instances.shell()).await.remove(tool).flatten().ok_or_else(|| LocalError::new("AGENT_NOT_INSTALLED"))?;
    let expected = match request {
        Update::Manual(source) => source,
        Update::Chat { source, .. } | Update::Repair(source) => Some(source),
        Update::Auto => None,
    };
    if expected.is_some_and(|id| id != source_id(&found)) {
        return Err(LocalError::new("AGENT_INSTALL_CHANGED"));
    }
    let auto = matches!(request, Update::Auto);
    let repair = matches!(request, Update::Repair(_));
    let target = match request {
        Update::Chat { target, .. } => target.to_owned(),
        Update::Repair(_) => match found.version.as_ref().filter(|v| looks_like_version(v)) {
            Some(version) => version.clone(),
            None => fetch_latest(tool).await.ok_or_else(|| LocalError::new("AGENT_UPDATE_CHECK_FAILED"))?.version,
        },
        _ => load(&store).latest.get(tool).map(|l| l.version.clone()).ok_or_else(|| LocalError::new("AGENT_UPDATE_CHECK_FAILED"))?,
    };
    if !repair && !found.broken && found.version.as_deref().is_some_and(|v| !newer(&target, v)) {
        return Err(LocalError::new("AGENT_UP_TO_DATE"));
    }
    let Some((shown, line)) = update_command(tool, &found, &target) else {
        return Err(LocalError::new(if found.method == "desktop" { "AGENT_UPDATE_DESKTOP" } else { "AGENT_UPDATE_MANUAL" }));
    };
    check_manager_bin(instances.shell(), &found).await?;
    let task = crate::tools::begin_update(tool, &shown).ok_or_else(|| LocalError::new("AGENT_UPDATE_RUNNING"))?;
    let job = crate::tools::job_view(&task);
    let from = found.version.clone();
    tokio::spawn(async move {
        let original = found.clone();
        let backup = tokio::task::spawn_blocking(move || backup_npm_package(tool, &original)).await.unwrap_or_default();
        tracing::info!(tool, from = ?from, to = %target, method = found.method, auto, repair, has_backup = backup.is_some(), "更新 AI 工具");
        let (success, code) = crate::tools::run_update(&task, instances.shell(), &line).await;
        crate::tools::invalidate_detect_cache();
        invalidate_installed_cache();
        let mut probed = installed(instances.shell()).await.remove(tool).flatten();
        let mut now = probed.as_ref().filter(|i| !i.broken).and_then(|i| i.version.clone());
        let verified = verified_version(&found, probed.as_ref(), &target).is_some()
            && (tool == "codex" || ask_version(instances.shell(), &found.path).await == now);
        let ok = success && verified;
        let error = if ok {
            None
        } else if !success {
            Some(classify(&crate::tools::job_view(&task).output).to_owned())
        } else if now == from && probed.as_ref().is_some_and(|i| i.path == found.path) {
            Some("unchanged".to_string())
        } else {
            Some("mismatch".to_string())
        };
        if let Some(bk) = backup {
            if !ok && (!Path::new(&found.path).is_file() || probed.as_ref().is_some_and(|i| i.path == found.path && i.broken)) {
                let restored = tokio::task::spawn_blocking(move || bk.restore()).await.unwrap_or(false);
                if restored {
                    tracing::warn!(tool, "更新失败且原工具受损，已从备份自动回滚");
                    crate::tools::invalidate_detect_cache();
                    invalidate_installed_cache();
                    probed = installed(instances.shell()).await.remove(tool).flatten();
                    now = probed.as_ref().filter(|i| !i.broken).and_then(|i| i.version.clone());
                }
            } else {
                let _ = tokio::task::spawn_blocking(move || bk.cleanup()).await;
            }
        }
        tracing::info!(tool, ok, error = ?error, version = ?now, "AI 工具更新结束");
        let outcome = Outcome { target, from, to: now.clone(), ok, error, auto, at: now_ms() };
        if let Err(e) = edit(&store, |s| s.last.insert(tool.to_string(), outcome)) {
            tracing::warn!(error = ?e, "记不下 AI 工具的更新结果");
        }
        crate::tools::finish(&task, ok, code);
        if ok {
            after_update(tool, now.as_deref(), &chat).await;
        }
    });
    Ok(job)
}

/// 修复 / 重新安装 AI 工具（用于更新中途断网导致包损坏、method 变 unknown 或版本损坏时恢复）
pub async fn repair(store: Arc<Store>, instances: Arc<Instances>, chat: Arc<Chat>, tool: &str, source: Option<&str>) -> Result<crate::tools::Job, LocalError> {
    let tool: &'static str = AGENTS.iter().copied().find(|t| *t == tool).ok_or_else(|| LocalError::invalid("tool", "enum"))?;
    if crate::tools::job(tool).is_some_and(|j| j.state == "running") {
        return Err(LocalError::new("AGENT_UPDATE_RUNNING"));
    }
    crate::tools::invalidate_detect_cache();
    if let Some(found) = installed(instances.shell()).await.remove(tool).flatten() {
        let id = source_id(&found);
        return start(store, instances, chat, tool, Update::Repair(source.unwrap_or(&id))).await;
    }
    if source.is_some() { return Err(LocalError::new("AGENT_INSTALL_CHANGED")); }
    let from = None;
    let target = "latest".to_owned();
    let job = crate::tools::start_install(instances.shell(), tool, "auto").ok_or_else(|| LocalError::invalid("tool", "enum"))?;
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if crate::tools::job(tool).is_none_or(|j| j.state != "running") {
                break;
            }
        }
        let job = crate::tools::job(tool);
        crate::tools::invalidate_detect_cache();
        invalidate_installed_cache();
        let now = installed(instances.shell()).await.remove(tool).flatten().filter(|i| !i.broken).and_then(|i| i.version);
        let (ok, error) = match job.as_ref().map(|j| j.state) {
            Some("ok") if now.is_some() => (true, None),
            _ => (false, Some(classify(job.as_ref().map(|j| j.output.as_str()).unwrap_or_default()).to_string())),
        };
        tracing::info!(tool, ok, error = ?error, version = ?now, "AI 工具修复/重装结束");
        let outcome = Outcome { target: now.clone().unwrap_or(target), from, to: now.clone(), ok, error, auto: false, at: now_ms() };
        if let Err(e) = edit(&store, |s| s.last.insert(tool.to_string(), outcome)) {
            tracing::warn!(error = ?e, "记不下 AI 工具的修复结果");
        }
        if ok {
            after_update(tool, now.as_deref(), &chat).await;
        }
    });
    Ok(job)
}

/// 装好以后：Claude Code 对话模式的进程、Codex 对话模式的 app-server 空闲时换成新的
async fn after_update(tool: &str, version: Option<&str>, chat: &Chat) {
    match tool {
        "claude" => {
            if let Some(v) = version {
                chat.claude_installed(v);
            }
        }
        "codex" => chat.codex_installed(),
        "agy" => chat.agy_installed(),
        _ => {}
    }
}

/// 失败的输出 → 原因（界面上给出能照着做的提示）
fn classify(output: &str) -> &'static str {
    let o = output.to_lowercase();
    let has = |ws: &[&str]| ws.iter().any(|w| o.contains(w));
    if has(&["enospc", "no space left"]) {
        "disk"
    } else if has(&["ebusy", "resource busy", "being used by another process", "text file busy"]) || (cfg!(windows) && has(&["eperm"])) {
        "busy"
    } else if has(&["eacces", "permission denied", "access is denied", "eperm", "operation not permitted"]) {
        "perm"
    } else if has(&["etimedout", "enotfound", "econnreset", "econnrefused", "eai_again", "socket hang up", "fetch failed", "network", "could not resolve", "timed out", "getaddrinfo"]) {
        "network"
    } else if has(&["unsupported engine", "ebadengine", "requires node", "node.js version"]) {
        "node"
    } else {
        "failed"
    }
}

// ---------------- 界面 ----------------

/// 只读 PATH 和 Node 软链实际指向的 bin，后者可能不在 PATH 中。
/// 不执行其他副本；只展示包元数据能证明的版本。
fn alternatives(tool: &str, active: &Path, dirs: &[PathBuf]) -> Vec<Installed> {
    let mut seen = std::collections::HashSet::new();
    seen.insert(active.canonicalize().unwrap_or_else(|_| active.to_owned()));
    let mut other = Vec::new();
    for dir in crate::tools::with_node_bins(dirs) {
        #[cfg(unix)]
        let candidate = crate::tools::find_unix_tool([dir], tool);
        #[cfg(windows)]
        let candidate = ["exe", "cmd", "bat"].iter().map(|ext| dir.join(tool).with_extension(ext)).find(|p| p.is_file());
        if let Some(path) = candidate {
            let Ok(real) = path.canonicalize() else { continue };
            if seen.insert(real) {
                other.push(locate(tool, &path));
            }
        }
    }
    other
}

pub async fn view(store: &Store, instances: &Instances, chat: &Chat) -> Value {
    let (found, usage, login) = tokio::join!(installed_cached(instances.shell()), usage(instances, chat), crate::chat::codex_app::user_path(instances.shell()));
    let dirs = crate::tools::search_dirs(login.as_deref());
    let running = chat.codex_running_versions();
    let copies = found.clone();
    let other = tokio::task::spawn_blocking(move || copies.into_iter().filter_map(|(tool, i)|
        Some((tool, alternatives(tool, Path::new(&i?.path), &dirs)))).collect::<BTreeMap<_, _>>()).await.unwrap_or_default();
    let saved = load(store);
    let items: Vec<Value> = AGENTS
        .iter()
        .map(|tool| {
            let i = found.get(tool).cloned().flatten();
            let latest = saved.latest.get(*tool);
            let u = usage.get(tool).copied().unwrap_or_default();
            let update = match (&i, latest) {
                (Some(i), Some(l)) => i.version.as_deref().is_none_or(|v| newer(&l.version, v)),
                _ => false,
            };
            let command = match (&i, latest) {
                (Some(i), Some(l)) => update_command(tool, i, &l.version).map(|c| c.0),
                _ => None,
            };
            // 这种装法看看能不能更新（和查没查到新版本无关）
            let can = i.as_ref().is_some_and(|i| can_update(tool, i));
            let job = crate::tools::job(tool);
            json!({
                "tool": tool,
                "installed": i.is_some(),
                "broken": i.as_ref().is_some_and(|i| i.broken),
                "path": i.as_ref().map(|i| &i.path),
                "source_id": i.as_ref().map(source_id),
                "alternatives": other.get(tool),
                "running_versions": (*tool == "codex").then_some(&running),
                "version": i.as_ref().and_then(|i| i.version.as_ref()),
                "method": i.as_ref().map(|i| i.method),
                "latest": latest.map(|l| &l.version),
                "update": update,
                "can_update": can,
                "command": command,
                "auto": saved.auto.get(*tool).copied().unwrap_or(false),
                "busy": u.busy,
                "open": u.open,
                "procs": u.procs,
                "waiting": u.blocks(),
                "running": job.as_ref().is_some_and(|j| j.state == "running"),
                "last": saved.last.get(*tool),
            })
        })
        .collect();
    json!({ "items": items, "checked_at": saved.checked_at, "os": std::env::consts::OS })
}

pub fn set_auto(store: &Store, tool: &str, on: bool) -> Result<(), LocalError> {
    if !AGENTS.contains(&tool) {
        return Err(LocalError::invalid("tool", "enum"));
    }
    edit(store, |s| {
        s.auto.insert(tool.to_string(), on);
    })
}

// ---------------- 后台 ----------------

/// 定时查新版本；开了自动更新的、有新版本、没在用时更新
pub async fn run(store: Arc<Store>, instances: Arc<Instances>, chat: Arc<Chat>) {
    // 启动后先预热本机工具路径与版本缓存（纯本地，不发网络），打开“AI 助手”页时立即命中缓存
    tokio::time::sleep(Duration::from_secs(3)).await;
    follow_installed(&instances, &chat).await;
    tokio::time::sleep(FIRST.saturating_sub(Duration::from_secs(3))).await;
    loop {
        let saved = load(&store);
        let due = saved.checked_at.is_none_or(|t| now_ms() - t >= CHECK_EVERY.as_millis() as i64);
        if due {
            if let Err(e) = check(&store).await {
                tracing::debug!(error = ?e, "查 AI 工具的新版本失败");
            }
        }
        if let Err(e) = auto_tick(&store, &instances, &chat).await {
            tracing::warn!(error = ?e, "自动更新 AI 工具失败");
        }
        follow_installed(&instances, &chat).await;
        tokio::time::sleep(TICK).await;
    }
}

/// 每个工具上次看到装着的版本（用量页显示“已装 x”，比对话进程新的就提示 / 空闲时换上）
static SEEN: Mutex<BTreeMap<&'static str, String>> = Mutex::new(BTreeMap::new());

/// 现在装着的版本（后台每 [`TICK`] 看一次；还没看过时 None）
pub fn installed_version(tool: &str) -> Option<String> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get(tool).cloned()
}

/// 不管是谁更新的（看看、用户自己、Claude Code 自己后台更新）：装着的版本变了，开着的对话空闲时换上新版本。
/// Claude Code 对话模式按每个进程自己报的版本比；Codex 的 app-server 是共用的，看到版本变了就让它空闲时换
async fn follow_installed(instances: &Instances, chat: &Chat) {
    let found = installed(instances.shell()).await;
    for (tool, i) in found {
        let Some(v) = i.and_then(|i| i.version) else { continue };
        let before = SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(tool, v.clone());
        match tool {
            "claude" => chat.claude_installed(&v),
            "codex" if before.as_ref().is_some_and(|b| *b != v) => chat.codex_installed(),
            "agy" if before.as_ref().is_some_and(|b| *b != v) => chat.agy_installed(),
            _ => {}
        }
    }
}

async fn auto_tick(store: &Arc<Store>, instances: &Arc<Instances>, chat: &Arc<Chat>) -> Result<(), LocalError> {
    let saved = load(store);
    // 开着自动更新、查到过新版本、这个版本没失败过（或者失败够久了）、装完版本没变过的不再试
    let wanted: Vec<&str> = AGENTS
        .iter()
        .copied()
        .filter(|t| saved.auto.get(*t).copied().unwrap_or(false))
        .filter(|t| {
            let Some(l) = saved.latest.get(*t) else { return false };
            match saved.last.get(*t).filter(|o| o.target == l.version) {
                Some(o) if o.ok => false,
                Some(o) if o.error.as_deref() == Some("unchanged") => false,
                Some(o) => now_ms() - o.at >= RETRY_MS,
                None => true,
            }
        })
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let found = installed(instances.shell()).await;
    let pending: Vec<&str> = wanted
        .into_iter()
        .filter(|t| {
            let (Some(Some(i)), Some(l)) = (found.get(t), saved.latest.get(*t)) else { return false };
            i.version.as_deref().is_some_and(|v| newer(&l.version, v)) && update_command(t, i, &l.version).is_some()
        })
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let usage = usage(instances, chat).await;
    for tool in pending {
        if usage.get(tool).is_some_and(Usage::blocks) {
            tracing::debug!(tool, "有新版本，等没有会话在用时再自动更新");
            continue;
        }
        if crate::tools::job(tool).is_some_and(|j| j.state == "running") {
            continue;
        }
        start(store.clone(), instances.clone(), chat.clone(), tool, Update::Auto).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn agy_updater_page() {
        assert_eq!(agy_stable("Antigravity CLI auto updater is running! Stable Version: 1.5.13. Rolled out to 100%").as_deref(), Some("1.5.13"));
        assert_eq!(agy_stable("Stable Version: 2.0.0-rc.1, rolling").as_deref(), Some("2.0.0-rc.1"));
        assert_eq!(agy_stable("<html>404</html>"), None);
        let i = locate("agy", Path::new("/home/u/.local/bin/agy"));
        assert_eq!(i.method, "native");
        assert!(can_update("agy", &i));
        assert_eq!(update_command("agy", &i, "1.6.0").unwrap().0, "agy update");
    }

    use super::*;

    #[test]
    fn versions() {
        assert!(newer("2.1.10", "2.1.9"));
        assert!(!newer("2.1.9", "2.1.9"));
        assert!(newer("0.2.2-rc.1", "0.2.1"));
        assert!(newer("0.2.2", "0.2.2-rc.1"));
        assert!(newer("0.2.2-rc.1", "0.2.2-alpha.3"), "rc 比 alpha 新");
        assert!(newer("0.2.2-rc.10", "0.2.2-rc.9"));
        assert!(!newer("0.2.2-rc.1", "0.2.2"));
        assert!(newer("v1.0.1", "1.0"));
        assert!(!newer("garbage", "1.0"));
        assert!(looks_like_version("2.1.322") && looks_like_version("0.2.2-rc.1") && !looks_like_version("codex-cli") && !looks_like_version("2"));
    }

    #[test]
    fn errors() {
        assert_eq!(classify("npm error code EACCES\nnpm error syscall mkdir"), "perm");
        assert_eq!(classify("npm error code ETIMEDOUT"), "network");
        assert_eq!(classify("ENOSPC: no space left on device"), "disk");
        assert_eq!(classify("npm error code EBUSY"), "busy");
        assert_eq!(classify("something odd"), "failed");
    }

    // 独立子进程隔离 HOME、PATH 和进程级缓存。只给假的 npm 写权限，不访问 registry。
    #[cfg(unix)]
    #[test]
    fn update_job_checks_the_selected_executable_before_reporting_success() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        if std::env::var_os("LL_TEST_UPDATE_FIXTURE").is_none() {
            let tmp = tempfile::tempdir().unwrap();
            let bin = tmp.path().join("bin");
            let pkg = tmp.path().join("lib/node_modules/@openai/codex");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(&pkg).unwrap();
            std::fs::write(pkg.join("package.json"), r#"{"version":"0.100.0"}"#).unwrap();
            std::fs::write(pkg.join("cli.js"), "#!/bin/sh\necho codex-cli $(cat \"$HOME/version\")\n").unwrap();
            std::fs::set_permissions(pkg.join("cli.js"), std::fs::Permissions::from_mode(0o755)).unwrap();
            symlink(pkg.join("cli.js"), bin.join("codex")).unwrap();
            std::fs::write(tmp.path().join("version"), "0.100.0").unwrap();
            std::fs::write(bin.join("npm"), r#"#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != "--prefix" ]; do shift; done
[ "$2" = "$HOME" ] || exit 11
echo called >> "$HOME/calls"
if [ ! -f "$HOME/noop" ]; then echo 0.101.0 > "$HOME/version"; fi
"#).unwrap();
            std::fs::set_permissions(bin.join("npm"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .env_clear().env("LL_TEST_UPDATE_FIXTURE", "1").env("SHELL", "/bin/sh")
                .env("HOME", tmp.path()).env("PATH", std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap())
                .args(["--exact", "agent_update::tests::update_job_checks_the_selected_executable_before_reporting_success"])
                .output().unwrap();
            assert!(result.status.success(), "{} {}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
            assert_eq!(std::fs::read_to_string(tmp.path().join("calls")).unwrap(), "called\ncalled\n");
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert!(home.join("bin/npm").is_file() && home.join("version").is_file());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let paths = crate::paths::Paths::discover(Some(home.join("data"))).unwrap();
            let store = Arc::new(Store::memory().unwrap());
            let instances = Instances::new(store.clone(), paths.clone());
            let chat = Chat::new(store.clone(), paths, instances.clone());
            let get = || async { installed(instances.shell()).await.remove("codex").flatten().unwrap() };
            let first = source_id(&get().await);
            for (target, ok) in [("0.101.0", true), ("0.102.0", false)] {
                let selected = get().await;
                assert_eq!(selected.path, home.join("bin/codex").display().to_string());
                if !ok { std::fs::write(home.join("noop"), "").unwrap(); }
                let id = source_id(&selected);
                start(store.clone(), instances.clone(), chat.clone(), "codex", Update::Chat { target, source: &id }).await.unwrap();
                tokio::time::timeout(Duration::from_secs(15), async {
                    while crate::tools::job("codex").unwrap().state == "running" {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }).await.unwrap();
                assert_eq!(crate::tools::job("codex").unwrap().state, if ok { "ok" } else { "failed" });
                assert_eq!(load(&store).last["codex"].ok, ok);
            }
            let stale = start(store, instances.clone(), chat, "codex", Update::Manual(Some(&first))).await.unwrap_err();
            assert_eq!(stale.code, "AGENT_INSTALL_CHANGED");
        });
    }

    #[cfg(unix)]
    #[test]
    fn update_follows_the_package_even_when_npm_and_codex_have_different_prefixes() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let managed = root.join("user's tools");
        let system = root.join("system");
        let hidden = root.join("other");
        for (prefix, version) in [(&managed, "0.180.0"), (&system, "0.177.3"), (&hidden, "0.179.0")] {
            let pkg = prefix.join("lib/node_modules/@openai/codex");
            std::fs::create_dir_all(&pkg).unwrap();
            std::fs::create_dir_all(prefix.join("bin")).unwrap();
            std::fs::write(pkg.join("package.json"), json!({"version":version}).to_string()).unwrap();
            std::fs::write(pkg.join("cli.js"), "").unwrap();
            std::fs::set_permissions(pkg.join("cli.js"), std::fs::Permissions::from_mode(0o755)).unwrap();
            symlink(pkg.join("cli.js"), prefix.join("bin/codex")).unwrap();
        }
        std::fs::write(hidden.join("bin/node"), "").unwrap();
        symlink(hidden.join("bin/node"), system.join("bin/node")).unwrap();
        let alias = root.join("alias");
        std::fs::create_dir(&alias).unwrap();
        symlink(managed.join("bin/codex"), alias.join("codex")).unwrap();
        let selected = alias.join("codex");
        let original = locate("codex", &selected);
        let copies = alternatives("codex", &selected, &[alias, managed.join("bin"), system.join("bin")]);
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[1].version.as_deref(), Some("0.179.0"));
        assert_eq!(npm_install_prefix("codex", &selected), Some(managed.clone()));
        // 用假的 npm 捕获参数，确保空格、单引号不改变写目标，绝不运行真正的安装。
        let (_, line) = update_command("codex", &original, "0.181.0").unwrap();
        let script = format!(r#"npm() {{ printf '%s\n' "$@"; }}; {line}"#);
        let output = std::process::Command::new("/bin/sh").args(["-c", &script]).output().unwrap();
        assert!(output.status.success());
        let args = String::from_utf8(output.stdout).unwrap();
        assert_eq!(args.lines().skip_while(|a| *a != "--prefix").nth(1), managed.to_str());
        assert!(verified_version(&original, Some(&copies[0]), "0.177.3").is_none());
        assert!(verified_version(&original, Some(&original), "0.181.0").is_none());
        let updated = Installed { version: Some("0.181.0".into()), ..original.clone() };
        assert!(verified_version(&original, Some(&updated), "0.181.0").is_some());
        assert_ne!(source_id(&original), source_id(&updated));
        let local = root.join("project/node_modules/@openai/codex");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("package.json"), "{}").unwrap();
        assert!(npm_install_prefix("codex", &local.join("package.json")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn locates_install_methods() {
        let dir = std::env::temp_dir().join(format!("ll-agent-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // npm：bin 里的链接指向包里的程序
        let pkg = dir.join("lib/node_modules/@openai/codex");
        std::fs::create_dir_all(pkg.join("bin")).unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"version":"0.164.0"}"#).unwrap();
        std::fs::write(pkg.join("bin/codex.js"), "").unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::os::unix::fs::symlink(pkg.join("bin/codex.js"), dir.join("bin/codex")).unwrap();
        let i = locate("codex", &dir.join("bin/codex"));
        assert_eq!((i.method, i.version.as_deref()), ("npm", Some("0.164.0")));
        for method in ["npm", "pnpm", "bun"] {
            for tool in ["codex", "claude"] {
                let path = dir.join("lib/node_modules").join(crate::tools::package(tool).unwrap());
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("package.json"), "{}").unwrap();
                std::fs::write(path.join("cli.js"), "").unwrap();
                let installed = Installed { path: path.join("cli.js").display().to_string(), method, version: None, ..i.clone() };
                assert!(can_update(tool, &installed), "{tool} via {method}");
                assert!(update_command(tool, &installed, "0").is_none());
            }
        }
        let (shown, line) = update_command("codex", &i, "0.165.0").unwrap();
        assert_eq!(shown, format!("npm install -g @openai/codex@0.165.0 --registry=https://registry.npmjs.org/ --prefix '{}'", dir.canonicalize().unwrap().display()));
        assert!(line.starts_with(&shown) && line.contains("--loglevel=http"));
        // 含 shell 元字符的恶意版本号必须被拒绝（防止命令注入）
        for bad in ["99.0.0+$(id)", "1.0.0;rm -rf /", "1.0.0&&calc", "1.0.0`id`", "1.0.0\nwhoami", "-1.0.0"] {
            assert!(!looks_like_version(bad), "should reject {bad}");
            assert!(update_command("codex", &i, bad).is_none(), "update_command should reject {bad}");
        }
        // Claude Code 安装脚本
        let v = dir.join(".local/share/claude/versions/2.1.322");
        std::fs::create_dir_all(v.parent().unwrap()).unwrap();
        std::fs::write(&v, "").unwrap();
        std::os::unix::fs::symlink(&v, dir.join("bin/claude")).unwrap();
        let i = locate("claude", &dir.join("bin/claude"));
        assert_eq!((i.method, i.version.as_deref()), ("native", Some("2.1.322")));
        assert!(can_update("claude", &i));
        assert!(!can_update("claude", &Installed { method: "desktop", ..i.clone() }));
        let (shown, line) = update_command("claude", &i, "2.1.400").unwrap();
        assert_eq!(shown, "claude update");
        assert!(line.ends_with("/bin/claude' update"), "{line}");
        // Homebrew cask
        let c = dir.join("opt/homebrew/Caskroom/codex/0.160.0/codex-aarch64-apple-darwin");
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        std::fs::write(&c, "").unwrap();
        let i = locate("codex", &c);
        assert_eq!((i.method, i.version.as_deref()), ("brew", Some("0.160.0")));
        assert!(can_update("codex", &i));
        assert_eq!(update_command("codex", &i, "0.165.0").unwrap().0, "brew upgrade --cask codex");
        // 认不出的 Codex：不自己更新
        let d = dir.join("opt/mine/codex");
        std::fs::create_dir_all(d.parent().unwrap()).unwrap();
        std::fs::write(&d, "").unwrap();
        let i = locate("codex", &d);
        assert_eq!(i.method, "unknown");
        assert!(!can_update("codex", &i));
        assert!(update_command("codex", &i, "0.165.0").is_none());
        // bun
        let b = dir.join(".bun/install/global/node_modules/@openai/codex");
        std::fs::create_dir_all(b.join("bin")).unwrap();
        std::fs::write(b.join("package.json"), r#"{"version":"0.160.0"}"#).unwrap();
        std::fs::write(b.join("bin/codex.js"), "").unwrap();
        let i = locate("codex", &b.join("bin/codex.js"));
        assert_eq!((i.method, i.version.as_deref()), ("bun", Some("0.160.0")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

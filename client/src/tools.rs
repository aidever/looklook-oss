//! AI 命令行工具：检测 Codex / Claude Code / Antigravity / 飞书 CLI（lark-cli）/ Node.js 是否已安装，并生成官方安装命令。
//! 安装是一个临时的后台任务（不进 tmux、不建终端）：输出留在内存里给界面看进度，客户端重启就没了；
//! 全部使用官方方式安装：Claude Code / Antigravity 用官方安装脚本，Codex / 飞书 CLI 用 npm 官方源；
//! 没有 Node.js 时先从 nodejs.org 官方下载装到看看自己的目录（不要管理员权限），npm 全局目录没有写权限时装到看看的目录；`setup` 一次装好 Node.js → Claude Code → Codex。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// 给普通对话的工具安装约束。只提醒共享主机的影响，不更改系统权限或项目配置。
pub(crate) const HOST_TOOL_GUIDANCE: &str = "This host may serve other projects. Before installing a missing CLI, check the inherited PATH and existing installations (a login shell may reset PATH). Prefer compatible existing tools or project-local dependencies. Before changing a system default, global tool, or shared symlink, verify authorization and explain the impact on other projects.";

pub const TOOLS: &[&str] = &["codex", "claude", "agy", "lark-cli", "node", "npm"];

#[derive(Debug, Clone, Serialize, Default)]
pub struct Detected {
    pub codex: Option<String>,
    pub claude: Option<String>,
    /// Antigravity CLI
    pub agy: Option<String>,
    /// 飞书官方的命令行（`@larksuite/cli`）：AI 助手用它以你本人的身份读、发飞书
    #[serde(rename = "lark-cli")]
    pub lark: Option<String>,
    pub node: Option<String>,
    pub npm: Option<String>,
}

impl Detected {
    fn set(&mut self, name: &str, path: String) {
        let slot = match name {
            "codex" => &mut self.codex,
            "claude" => &mut self.claude,
            "agy" => &mut self.agy,
            "lark-cli" => &mut self.lark,
            "node" => &mut self.node,
            "npm" => &mut self.npm,
            _ => return,
        };
        slot.get_or_insert(path);
    }
}

const DETECT_TTL: Duration = Duration::from_secs(60);
static DETECT_CACHE: Mutex<Option<(String, Instant, Detected)>> = Mutex::new(None);
static DETECT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 安装/更新工具结束后清掉路径缓存，下次检测立刻重新扫描
pub fn invalidate_detect_cache() {
    *DETECT_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(unix)]
fn is_executable_file(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

#[cfg(unix)]
pub(crate) fn find_unix_tool(dirs: impl IntoIterator<Item = impl AsRef<Path>>, tool: &str) -> Option<PathBuf> {
    dirs.into_iter()
        .filter(|dir| dir.as_ref().is_absolute())
        .map(|dir| dir.as_ref().join(tool))
        .find(|p| is_executable_file(p))
}

#[cfg(unix)]
fn scan_unix_path(dirs: &[PathBuf]) -> Detected {
    let mut d = Detected::default();
    for t in TOOLS {
        if let Some(cand) = find_unix_tool(dirs, t) {
            d.set(t, cand.to_string_lossy().into_owned());
        }
    }
    d
}

/// 检测、启动和后台命令都按客户端 PATH → 登录 shell 补充目录查找。
/// 排除相对目录，避免进入工作区后选中项目里的同名脚本。
pub(crate) fn search_dirs(user_path: Option<&str>) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut seen = HashSet::new();
    std::env::split_paths(&path).chain(std::env::split_paths(user_path.unwrap_or_default()))
        .filter(|d| d.is_absolute() && seen.insert(d.clone())).collect()
}

#[cfg(unix)]
pub(crate) fn process_tool(tool: &str) -> Option<PathBuf> {
    find_unix_tool(search_dirs(None), tool)
}

/// 例如 /usr/local/bin/node → /opt/node/bin/node。只用于检查已装副本，
/// 不把未知目录加到所有子进程的 PATH。
pub(crate) fn with_node_bins(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut bins = dirs.to_vec();
    for dir in dirs {
        if let Ok(node) = dir.join(if cfg!(windows) { "node.exe" } else { "node" }).canonicalize() {
            if let Some(parent) = node.parent() {
                if !bins.iter().any(|d| d == parent) { bins.push(parent.to_owned()); }
            }
        }
    }
    bins
}

/// 在用户的 PATH 里查找命令（带 60 秒内存缓存与并发合并，避免反复起交互登录 shell）。
pub async fn detect(shell: &str) -> Detected {
    if let Some((cached_shell, at, d)) = DETECT_CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if cached_shell == shell && at.elapsed() < DETECT_TTL {
            return d.clone();
        }
    }
    let _g = DETECT_LOCK.lock().await;
    if let Some((cached_shell, at, d)) = DETECT_CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if cached_shell == shell && at.elapsed() < DETECT_TTL {
            return d.clone();
        }
    }
    let d = detect_uncached(shell).await;
    *DETECT_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((shell.to_string(), Instant::now(), d.clone()));
    d
}

async fn detect_uncached(shell: &str) -> Detected {
    #[cfg(windows)]
    let mut d = {
        let mut d = Detected::default();
        let mut cmd = Command::new("where.exe");
        cmd.args(TOOLS);
        cmd.creation_flags(0x0800_0000);
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let line = line.trim();
                let lower = line.to_ascii_lowercase();
                for t in TOOLS {
                    let stem = std::path::Path::new(&lower).file_stem().and_then(|s| s.to_str()).unwrap_or("");
                    if stem == *t {
                        d.set(t, line.to_string());
                    }
                }
            }
        }
        d
    };
    #[cfg(unix)]
    let mut d = {
        // 优先用已缓存的 user_path（只起过一次 shell -lic）+ 当前进程 PATH 直接扫目录，毫秒级完成；
        // 不再每次请求都起一遍交互式 shell -lic。
        let user_path = crate::chat::codex_app::user_path(shell).await;
        let dirs = search_dirs(user_path.as_deref());
        let mut d = tokio::task::spawn_blocking(move || scan_unix_path(&dirs)).await.unwrap_or_default();
        // user_path 失败时再退回到非交互登录 shell（-lc，不加载 .zshrc/.bashrc 里的慢交互插件）
        if user_path.is_none() && !shell.is_empty() {
            let script = TOOLS.iter().map(|t| format!("printf '%s=%s\\n' {t} \"$(command -v {t} 2>/dev/null)\";")).collect::<String>();
            let mut cmd = Command::new(shell);
            cmd.args(["-lc", &script]).stdin(std::process::Stdio::null());
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    if let Some((name, path)) = line.trim().split_once('=') {
                        if TOOLS.contains(&name) && path.starts_with('/') && is_executable_file(Path::new(path)) {
                            d.set(name, path.to_string());
                        }
                    }
                }
            }
        }
        d
    };
    // agy 的官方安装器装在 `~/.local/bin`，有的 shell 配置里没把它加进 PATH
    if d.agy.is_none() {
        d.agy = crate::agents::agy_fallback();
    }
    d
}

pub const OFFICIAL_REGISTRY: &str = "https://registry.npmjs.org/";

pub fn package(tool: &str) -> Option<&'static str> {
    match tool {
        "codex" => Some("@openai/codex"),
        "claude" => Some("@anthropic-ai/claude-code"),
        "lark-cli" => Some("@larksuite/cli"),
        _ => None,
    }
}

pub fn install_command(tool: &str) -> Option<String> {
    match tool {
        "claude" => Some(if cfg!(windows) {
            "powershell -NoProfile -ExecutionPolicy Bypass -Command \"irm https://claude.ai/install.ps1 | iex\"".to_string()
        } else {
            "curl -fsSL https://claude.ai/install.sh | bash".to_string()
        }),
        "agy" => Some(if cfg!(windows) {
            "powershell -NoProfile -ExecutionPolicy Bypass -Command \"irm https://antigravity.google/cli/install.ps1 | iex\"".to_string()
        } else {
            "curl -fsSL https://antigravity.google/cli/install.sh | bash".to_string()
        }),
        _ => Some(format!("npm install -g {} --registry={OFFICIAL_REGISTRY}", package(tool)?)),
    }
}

// ---------------- 看看自己管的目录（Node.js、npm 全局目录） ----------------

static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// 启动时调一次：记下数据目录，把看看装的 Node.js 等目录加到自己进程的 `PATH` 最前面
/// （终端会话、对话模式、检测都从这里继承，见 `Paths::session_path`）
pub fn init(home: &Path) {
    let _ = HOME.set(home.to_path_buf());
    extend_path();
}

fn tools_dir() -> Option<PathBuf> {
    HOME.get().map(|h| h.join("tools"))
}

/// 看看装的 Node.js：`{数据目录}/tools/node`
pub fn node_root() -> Option<PathBuf> {
    tools_dir().map(|d| d.join("node"))
}

/// 系统的 npm 全局目录没有写权限时（Linux 上用发行版装的 Node.js 常见），全局包装到这里：`{数据目录}/tools/npm-global`
pub fn npm_prefix() -> Option<PathBuf> {
    tools_dir().map(|d| d.join("npm-global"))
}

/// npm 前缀里放命令的目录（Windows 直接在前缀下面）
fn bin_of(prefix: &Path) -> PathBuf {
    if cfg!(windows) {
        prefix.to_path_buf()
    } else {
        prefix.join("bin")
    }
}

/// 要加进 `PATH` 的目录（存在的才加）：看看装的 Node.js、看看的 npm 全局目录、Claude Code 原生安装的 `~/.local/bin`
pub fn managed_bins() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [node_root(), npm_prefix()].into_iter().flatten().map(|p| bin_of(&p)).collect();
    if let Some(h) = dirs::home_dir() {
        v.push(h.join(".local").join("bin"));
    }
    // Windows 上 Node.js 自带的 npmrc 把全局目录设在 %APPDATA%\npm（官方安装包会把它加进 PATH，解压的不会）
    if cfg!(windows) {
        if let Some(d) = dirs::data_dir() {
            v.push(d.join("npm"));
        }
    }
    v.retain(|p| p.is_dir());
    v
}

/// 把 `managed_bins` 放到本进程 `PATH` 最前面（已经有的不重复加）
pub fn extend_path() {
    let bins = managed_bins();
    if bins.is_empty() {
        return;
    }
    let cur: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let mut v = bins.clone();
    v.extend(cur.into_iter().filter(|p| !bins.contains(p)));
    if let Ok(p) = std::env::join_paths(v) {
        std::env::set_var("PATH", p);
    }
}

pub(crate) fn shell_quote(s: &str) -> String {
    if cfg!(windows) {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// 交给 shell 的命令前面补上 `PATH`：看看的目录 + 用户终端里的 PATH（`-lc` 不读 `.zshrc`，nvm 的 npm 常只写在那里）
async fn with_path(shell: &str, line: &str) -> String {
    if cfg!(windows) {
        return line.to_string();
    }
    let user = crate::chat::codex_app::user_path(shell).await;
    let Ok(path) = std::env::join_paths(search_dirs(user.as_deref())) else { return line.to_owned() };
    if path.is_empty() { return line.to_owned(); }
    format!("export PATH={}:\"$PATH\"; {line}", shell_quote(&path.to_string_lossy()))
}

// ---------------- 安装任务 ----------------

/// 输出最多留这么多字节（只留最后的部分）。
const OUTPUT_CAP: usize = 64 * 1024;
/// 装得再慢也不该超过这么久（每一步）。
const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    /// `node` | `claude` | `codex` | …
    pub name: String,
    /// `pending` | `running` | `ok` | `failed` | `skipped`
    pub state: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub tool: String,
    pub command: String,
    /// `running` | `ok` | `failed`
    pub state: &'static str,
    pub exit_code: Option<i32>,
    pub output: String,
    pub started_at: String,
    /// 分几步装的（先装 Node.js 再装工具、一键装全套）：每步的状态；只有一步时为空
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
}

/// 每个工具最多一个任务（重新安装替换上一个结束了的）。
static JOBS: Mutex<Option<HashMap<String, Arc<Mutex<Job>>>>> = Mutex::new(None);

fn jobs<R>(f: impl FnOnce(&mut HashMap<String, Arc<Mutex<Job>>>) -> R) -> R {
    let mut g = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

pub fn job(tool: &str) -> Option<Job> {
    jobs(|m| m.get(tool).map(|j| j.lock().unwrap_or_else(|e| e.into_inner()).clone()))
}

fn push_output(job: &Mutex<Job>, chunk: &str) {
    let mut j = job.lock().unwrap_or_else(|e| e.into_inner());
    j.output.push_str(chunk);
    if j.output.len() > OUTPUT_CAP {
        let mut cut = j.output.len() - OUTPUT_CAP;
        while !j.output.is_char_boundary(cut) {
            cut += 1;
        }
        j.output.drain(..cut);
    }
}

fn set_step(job: &Mutex<Job>, name: &str, state: &'static str) {
    let mut j = job.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = j.steps.iter_mut().find(|s| s.name == name) {
        s.state = state;
    }
}

pub(crate) fn finish(job: &Mutex<Job>, ok: bool, code: Option<i32>) {
    let mut j = job.lock().unwrap_or_else(|e| e.into_inner());
    j.state = if ok { "ok" } else { "failed" };
    j.exit_code = code;
    for s in j.steps.iter_mut().filter(|s| matches!(s.state, "pending" | "running")) {
        s.state = if ok { "ok" } else { "skipped" };
    }
    tracing::info!(tool = %j.tool, state = j.state, code, "安装 AI 工具结束");
    drop(j);
    invalidate_detect_cache();
    crate::agent_update::invalidate_installed_cache();
}

/// 新建任务；同一个工具在跑时返回那个任务（Err）
fn new_job(tool: &str, command: &str, steps: &[&str]) -> Result<Arc<Mutex<Job>>, Job> {
    jobs(|m| {
        if let Some(j) = m.get(tool) {
            let j = j.lock().unwrap_or_else(|e| e.into_inner());
            if j.state == "running" {
                return Err(j.clone());
            }
        }
        let j = Arc::new(Mutex::new(Job {
            tool: tool.to_string(),
            command: command.to_string(),
            state: "running",
            exit_code: None,
            output: String::new(),
            started_at: crate::util::now_rfc3339(),
            steps: steps.iter().map(|n| Step { name: n.to_string(), state: "pending" }).collect(),
        }));
        m.insert(tool.to_string(), j.clone());
        Ok(j)
    })
}

/// 能装的工具（npm 包，或 Claude Code 的原生安装）
pub fn installable(tool: &str) -> bool {
    package(tool).is_some() || tool == "node" || tool == "agy"
}

/// 开始安装（同一个工具已经在装时返回那个任务），全部使用官方方式安装。
/// `tool` 还可以是 `node`（只装 Node.js）、`setup`（Node.js → Claude Code → Codex 一次装好，装过的跳过）。
/// `lang` 仅用于 `lark-cli`（`"en"` 时 `--lang en`，其余 `--lang zh`）。
pub fn start_install(shell: &str, tool: &str, lang: &str) -> Option<Job> {
    if tool != "setup" && !installable(tool) {
        return None;
    }
    let zh = !lang.starts_with("en");
    let steps: Vec<&str> = match tool {
        "setup" => vec!["node", "claude", "codex"],
        "node" => vec![],
        "claude" | "agy" => vec![tool],
        _ => vec!["node", tool],
    };
    let shown = match tool {
        "setup" => "Node.js → Claude Code → Codex".to_string(),
        "node" => "Node.js".to_string(),
        "claude" => "claude.ai/install".to_string(),
        "agy" => "antigravity.google/cli/install".to_string(),
        "lark-cli" => crate::lark_cli::install_command(zh).0,
        _ => install_command(tool).unwrap_or_default(),
    };
    let job = match new_job(tool, &shown, &steps) {
        Ok(j) => j,
        Err(running) => return Some(running),
    };
    let (shell, tool) = (shell.to_string(), tool.to_string());
    let task = job.clone();
    tokio::spawn(async move {
        let ok = install_steps(&task, &shell, &tool, zh).await;
        finish(&task, ok, None);
    });
    Some(job_view(&job))
}

// setup 与独立安装可能同时发起。排队后重新检测，避免先后安装两份。
static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn installed_path<'a>(found: &'a Detected, tool: &str) -> Option<&'a str> {
    match tool {
        "codex" => found.codex.as_deref(),
        "claude" => found.claude.as_deref(),
        "agy" => found.agy.as_deref(),
        "lark-cli" => found.lark.as_deref(),
        _ => None,
    }
}

fn needs_node(found: &Detected, tool: &str) -> bool {
    found.npm.is_none() && match tool {
        "node" | "lark-cli" => true,
        "codex" | "setup" => found.codex.is_none(),
        _ => false,
    }
}

async fn install_steps(job: &Mutex<Job>, shell: &str, tool: &str, zh: bool) -> bool {
    let _guard = INSTALL_LOCK.lock().await;
    invalidate_detect_cache();
    let mut found = detect(shell).await;
    if found.claude.is_none() { found.claude = crate::agents::claude_fallback(); }
    let tools: Vec<&str> = match tool {
        "setup" => vec!["claude", "codex"],
        "node" => vec![],
        t => vec![t],
    };
    // Claude Code 与 Antigravity 使用官方原生安装脚本，不需要 Node.js
    // npm 的 prefix 可能不在 PATH 中。这种副本不自动执行，也不再安装另一份。
    #[cfg(unix)]
    for &t in &tools {
        if installed_path(&found, t).is_none() && package(t).is_some() {
            let user = crate::chat::codex_app::user_path(shell).await;
            let dirs = search_dirs(user.as_deref());
            let bins = with_node_bins(&dirs);
            if let Some(existing) = find_unix_tool(&bins[dirs.len()..], t) {
                push_output(job, &format!("{t}: {} is outside PATH. Add its bin directory to PATH and restart Looklook before retrying.\n", existing.display()));
                return false;
            }
        }
    }
    let need_node = needs_node(&found, tool);
    if need_node {
        set_step(job, "node", "running");
        if let Err(e) = install_node(job).await {
            push_output(job, &format!("\nNode.js: {e}\n"));
            set_step(job, "node", "failed");
            return false;
        }
        set_step(job, "node", "ok");
    } else {
        if tool == "node" {
            push_output(job, "Node.js is already installed.\n");
        }
        set_step(job, "node", "skipped");
    }
    if need_node {
        invalidate_detect_cache();
        found = detect(shell).await;
        if found.claude.is_none() { found.claude = crate::agents::claude_fallback(); }
    }
    let mut all = true;
    for t in tools {
        // 飞书还需补装技能。显式修复由 agent_update 单独处理。
        if let Some(path) = installed_path(&found, t).filter(|_| t != "lark-cli") {
            if crate::agent_update::ask_version(shell, path).await.is_some() {
                push_output(job, &format!("{t}: already installed at {path}\n"));
                set_step(job, t, "skipped");
            } else {
                push_output(job, &format!("{t}: {path} --version failed. Repair this installation before retrying.\n"));
                set_step(job, t, "failed");
                all = false;
            }
            continue;
        }
        set_step(job, t, "running");
        let mut ok = install_one(job, shell, t, zh, installed_path(&found, t)).await;
        if ok {
            invalidate_detect_cache();
            let mut installed = detect(shell).await;
            if installed.claude.is_none() { installed.claude = crate::agents::claude_fallback(); }
            ok = match installed_path(&installed, t) {
                Some(path) => crate::agent_update::ask_version(shell, path).await.is_some(),
                None => false,
            };
            if !ok { push_output(job, &format!("{t}: cannot verify installed CLI via --version.\n")); }
        }
        set_step(job, t, if ok { "ok" } else { "failed" });
        all &= ok;
    }
    all
}

/// 用官方方式装一个工具：Claude Code / Antigravity 走官方安装脚本，Codex / lark-cli 走 npm 官方源。全局目录没有写权限时装到看看的目录
async fn install_one(job: &Mutex<Job>, shell: &str, tool: &str, zh: bool, existing: Option<&str>) -> bool {
    if tool == "lark-cli" {
        let (_, mut line) = crate::lark_cli::install_command(zh);
        let target = if let Some(path) = existing {
            let Some(prefix) = crate::agent_update::npm_install_prefix(tool, Path::new(path)) else {
                push_output(job, "Cannot identify existing lark-cli npm prefix. No files changed.\n");
                return false;
            };
            Some(prefix)
        } else {
            global_prefix_override(shell).await
        };
        if let Some(prefix) = target {
            line = if cfg!(windows) {
                format!("set \"npm_config_prefix={}\" && {line}", prefix.display())
            } else {
                format!("npm_config_prefix={} {line}", shell_quote(&prefix.to_string_lossy()))
            };
        }
        push_output(job, &format!("$ {line}\n"));
        let ok = run_line(job, shell, &with_path(shell, &line).await).await.0;
        extend_path();
        return ok;
    }
    if matches!(tool, "claude" | "agy") {
        let Some(line) = install_command(tool) else { return false };
        push_output(job, &format!("$ {line}\n"));
        let ok = run_line(job, shell, &with_path(shell, &line).await).await.0;
        extend_path();
        return ok;
    }
    let Some(base) = install_command(tool) else { return false };
    let mut line = format!("{base} --loglevel=http --no-fund --no-audit");
    if let Some(p) = global_prefix_override(shell).await {
        line.push_str(&format!(" --prefix {}", shell_quote(&p.display().to_string())));
        push_output(job, &format!("# npm global bin is not on PATH or not writable, installing into {}\n", p.display()));
    }
    push_output(job, &format!("$ {line}\n"));
    let ok = run_line(job, shell, &with_path(shell, &line).await).await.0;
    extend_path();
    ok
}

pub(crate) async fn global_bin(shell: &str, line: &str) -> Option<PathBuf> {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd.exe");
        c.args(["/D", "/C", line]);
        c
    } else {
        let mut c = Command::new(shell);
        c.args(["-lc", &with_path(shell, line).await]);
        c
    };
    cmd.stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(20), cmd.output()).await.ok()?.ok()?;
    let path = PathBuf::from(std::str::from_utf8(&out.stdout).ok()?.lines().last()?.trim());
    (out.status.success() && path.is_absolute()).then_some(path)
}

/// npm 的全局目录（`npm prefix -g`）没有写权限时返回看看的 npm 目录（Windows 的全局目录在用户目录里，不管）
async fn global_prefix_override(shell: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let Some(prefix) = global_bin(shell, "npm prefix -g").await else { return npm_prefix() };
    let lib = Path::new(&prefix).join("lib").join("node_modules");
    let probe = if lib.is_dir() { lib } else { PathBuf::from(&prefix) };
    // npm 可能通过 /usr/local/bin/npm 软链指向 /opt/node，而 /opt/node/bin
    // 不在 PATH 中。新装到那里将无法被发现，下一次安装又会重复。
    let bin = bin_of(Path::new(&prefix));
    let user = crate::chat::codex_app::user_path(shell).await;
    if search_dirs(user.as_deref()).iter().any(|d| d == &bin) && writable(&probe) {
        return None;
    }
    let p = npm_prefix()?;
    std::fs::create_dir_all(&p).ok()?;
    Some(p)
}

fn writable(dir: &Path) -> bool {
    let f = dir.join(format!(".looklook-w-{}", std::process::id()));
    match std::fs::File::create(&f) {
        Ok(_) => {
            let _ = std::fs::remove_file(&f);
            true
        }
        Err(_) => false,
    }
}

// ---------------- 装 Node.js（官方包，装在看看自己的目录，不要管理员权限） ----------------

static NODE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Node.js 官方包的平台名（`linux-x64`、`darwin-arm64`、`win-x64`）
fn node_platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("macos", "aarch64") => "darwin-arm64",
        ("windows", "x86_64") => "win-x64",
        ("windows", "aarch64") => "win-arm64",
        _ => return None,
    })
}

const NODE_OFFICIAL_BASE: &str = "https://nodejs.org/dist/";

fn prepare_managed_node(root: &Path) -> anyhow::Result<()> {
    use anyhow::ensure;
    let bin = bin_of(root);
    #[cfg(unix)]
    {
        use anyhow::Context;
        ensure!(is_executable_file(&bin.join("node")), "Node.js executable missing in {}", bin.display());
        // archive::extract 跳过 tar 中的所有链接。只按官方布局补回固定入口，兼容旧安装。
        for name in ["npm", "npx"] {
            let link = bin.join(name);
            let target = format!("../lib/node_modules/npm/bin/{name}-cli.js");
            if !link.try_exists()? && is_executable_file(&bin.join(&target)) {
                std::os::unix::fs::symlink(&target, &link)
                    .with_context(|| format!("Cannot create {}", link.display()))?;
            }
        }
        ensure!(is_executable_file(&bin.join("npm")), "npm executable missing in {}", bin.display());
    }
    #[cfg(windows)]
    ensure!(bin.join("node.exe").is_file() && bin.join("npm.cmd").is_file(), "Node.js or npm missing in {}", bin.display());
    Ok(())
}

async fn install_node(job: &Mutex<Job>) -> anyhow::Result<()> {
    use anyhow::{bail, Context};
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;
    let _g = NODE_LOCK.lock().await;
    let root = node_root().context("no data directory")?;
    if bin_of(&root).join(if cfg!(windows) { "node.exe" } else { "node" }).is_file() {
        prepare_managed_node(&root)?;
        extend_path();
        push_output(job, "Node.js and npm are ready.\n");
        return Ok(());
    }
    let plat = node_platform().context("this system is not supported by Node.js")?;
    let c = reqwest::Client::builder().connect_timeout(Duration::from_secs(8)).user_agent(concat!("looklook/", env!("CARGO_PKG_VERSION"))).build()?;
    let base = NODE_OFFICIAL_BASE;
    // 最新的 LTS
    let index: serde_json::Value = c.get(format!("{base}index.json")).send().await?.error_for_status()?.json().await?;
    let ver = index
        .as_array()
        .and_then(|a| a.iter().find(|v| v["lts"].is_string()))
        .and_then(|v| v["version"].as_str())
        .context("no LTS version")?
        .to_string();
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let file = format!("node-{ver}-{plat}.{ext}");
    let sums = c.get(format!("{base}{ver}/SHASUMS256.txt")).send().await?.error_for_status()?.text().await?;
    let sha = sums.lines().find_map(|l| l.split_once("  ").filter(|(_, f)| *f == file).map(|(h, _)| h.to_string())).context("no checksum")?;
    let url = format!("{base}{ver}/{file}");
    push_output(job, &format!("Downloading Node.js {ver}: {url}\n"));
    let dir = root.parent().context("bad path")?.to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(&file);
    let mut r = c.get(&url).send().await?.error_for_status()?;
    let total = r.content_length().unwrap_or(0);
    let mut out = tokio::fs::File::create(&tmp).await?;
    let mut h = Sha256::new();
    let (mut got, mut shown) = (0u64, 0u64);
    loop {
        let chunk = match tokio::time::timeout(Duration::from_secs(30), r.chunk()).await {
            Ok(Ok(Some(c))) => c,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => bail!("download: {e}"),
            Err(_) => bail!("download: timeout"),
        };
        h.update(&chunk);
        out.write_all(&chunk).await?;
        got += chunk.len() as u64;
        if got - shown >= 4 << 20 || got == total {
            shown = got;
            if total > 0 {
                push_output(job, &format!("  {} / {} MB\n", got >> 20, total >> 20));
            }
        }
    }
    out.flush().await?;
    drop(out);
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hex != sha {
        let _ = std::fs::remove_file(&tmp);
        bail!("checksum mismatch");
    }
    push_output(job, "Extracting…\n");
    let (t, rt) = (tmp.clone(), root.clone());
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        crate::archive::extract(&t, &rt)?;
        // zip 包没去掉最外层目录：只有一个子目录时把它提上来
        let kids: Vec<PathBuf> = std::fs::read_dir(&rt)?.flatten().map(|e| e.path()).collect();
        if let [only] = kids.as_slice() {
            if only.is_dir() {
                let up = rt.with_extension("up");
                let _ = std::fs::remove_dir_all(&up);
                std::fs::rename(only, &up)?;
                std::fs::remove_dir_all(&rt)?;
                std::fs::rename(&up, &rt)?;
            }
        }
        Ok(())
    })
    .await??;
    let _ = std::fs::remove_file(&tmp);
    prepare_managed_node(&root)?;
    extend_path();
    push_output(job, &format!("Node.js {ver} installed to {}\n", root.display()));
    tracing::info!(%ver, dir = %root.display(), "装好了 Node.js");
    Ok(())
}

/// 先占用任务位置，再做备份。调用方核验原安装后才结束任务，避免把
/// npm 退出码 0 提前广播成成功，也不让并发修复覆盖正在用的备份。
pub(crate) fn begin_update(tool: &str, command: &str) -> Option<Arc<Mutex<Job>>> {
    let job = new_job(tool, command, &[]).ok()?;
    push_output(&job, &format!("$ {command}\n"));
    Some(job)
}

pub(crate) async fn run_update(job: &Mutex<Job>, shell: &str, line: &str) -> (bool, Option<i32>) {
    run_line(job, shell, &with_path(shell, line).await).await
}

/// 跑一条命令，输出接到任务里；返回（成功没有, 退出码）
async fn run_line(job: &Mutex<Job>, shell: &str, line: &str) -> (bool, Option<i32>) {
    let mut cmd = if cfg!(windows) {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut c = Command::new("cmd.exe");
        // 原样交给 cmd（`/S` 去掉最外层的引号）：命令里带引号的路径（`"C:\…\claude.exe" update`）按 Windows 的参数转义会被弄坏
        #[cfg(windows)]
        {
            c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{line} 2>&1\""));
            c.creation_flags(0x0800_0000);
        }
        c
    } else {
        let mut c = Command::new(shell);
        c.args(["-lc", &format!("{{ {line} ; }} 2>&1")]);
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).env("NO_COLOR", "1").kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            push_output(job, &format!("{e}\n"));
            return (false, None);
        }
    };
    let mut out = child.stdout.take().expect("piped");
    let run = async {
        let mut buf = vec![0u8; 8192];
        let mut pending = Vec::new();
        loop {
            match out.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    // 只交出完整的 UTF-8（Windows 上也可能是本地编码，那就按有损转换）
                    let valid = match std::str::from_utf8(&pending) {
                        Ok(_) => pending.len(),
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        Err(_) => pending.len(),
                    };
                    let text = String::from_utf8_lossy(&pending[..valid]).replace("\r\n", "\n");
                    pending.drain(..valid);
                    push_output(job, &text);
                }
            }
        }
        child.wait().await
    };
    match tokio::time::timeout(INSTALL_TIMEOUT, run).await {
        Ok(Ok(st)) => (st.success(), st.code()),
        Ok(Err(e)) => {
            push_output(job, &format!("\n{e}\n"));
            (false, None)
        }
        Err(_) => {
            push_output(job, "\ntimed out\n");
            (false, None)
        }
    }
}

pub(crate) fn job_view(job: &Mutex<Job>) -> Job {
    job.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_reuses_standalone_agents_without_installing_node() {
        let mut found = Detected::default();
        assert!(needs_node(&found, "setup"));
        found.set("codex", "/first/codex".into());
        found.set("codex", "/second/codex".into());
        assert_eq!(found.codex.as_deref(), Some("/first/codex"));
        assert!(!needs_node(&found, "setup"));
        assert!(!needs_node(&found, "codex"));
        assert!(!needs_node(&found, "claude"));
        assert!(needs_node(&found, "lark-cli"));
    }

    #[test]
    fn commands() {
        assert_eq!(install_command("codex").unwrap(), "npm install -g @openai/codex --registry=https://registry.npmjs.org/");
        assert!(install_command("claude").unwrap().contains("https://claude.ai/install."));
        assert!(install_command("agy").unwrap().contains("https://antigravity.google/cli/install."));
        assert!(install_command("vim").is_none());
        assert_eq!(install_command("lark-cli").unwrap(), "npm install -g @larksuite/cli --registry=https://registry.npmjs.org/");
    }

    #[test]
    fn output_keeps_the_tail() {
        let j = Mutex::new(Job { tool: "x".into(), command: String::new(), state: "running", exit_code: None, output: String::new(), started_at: String::new(), steps: vec![] });
        push_output(&j, &"安".repeat(OUTPUT_CAP));
        push_output(&j, "end");
        let out = j.lock().unwrap().output.clone();
        assert!(out.len() <= OUTPUT_CAP && out.ends_with("end"));
    }

    #[cfg(unix)]
    #[test]
    fn repairs_managed_npm_after_tar_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("node.tar.gz");
        let gz = flate2::write::GzEncoder::new(std::fs::File::create(&file).unwrap(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for path in ["bin/node", "lib/node_modules/npm/bin/npm-cli.js", "lib/node_modules/npm/bin/npx-cli.js"] {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o755);
            h.set_size(0);
            tar.append_data(&mut h, format!("node-v1/{path}"), std::io::empty()).unwrap();
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        tar.append_link(&mut h, "node-v1/bin/npm", "../lib/node_modules/npm/bin/npm-cli.js").unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let root = dir.path().join("node");
        crate::archive::extract(&file, &root).unwrap();
        let dirs = [bin_of(&root)];
        assert!(scan_unix_path(&dirs).npm.is_none());
        prepare_managed_node(&root).unwrap();
        assert!(scan_unix_path(&dirs).npm.is_some());
        assert!(is_executable_file(&root.join("bin/npx")));
        prepare_managed_node(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn node_alone_is_not_a_complete_installation() {
        let dir = tempfile::tempdir().unwrap();
        let bin = bin_of(dir.path());
        std::fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/sh", bin.join("node")).unwrap();
        assert!(prepare_managed_node(dir.path()).unwrap_err().to_string().contains("npm"));
    }

    /// 真下载装一遍 Node.js（要网络）：`cargo test real_node_install -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_node_install() {
        let home = tempfile::tempdir().unwrap();
        let _ = HOME.set(home.path().to_path_buf());
        let j = new_job("node-test", "", &[]).unwrap();
        install_node(&j).await.unwrap();
        let out = j.lock().unwrap().output.clone();
        println!("{out}");
        let node = bin_of(&node_root().unwrap()).join(if cfg!(windows) { "node.exe" } else { "node" });
        let v = std::process::Command::new(&node).arg("--version").output().unwrap();
        assert!(String::from_utf8_lossy(&v.stdout).starts_with('v'));
        assert!(bin_of(&node_root().unwrap()).join(if cfg!(windows) { "npm.cmd" } else { "npm" }).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detects_shell_builtins_path() {
        let d = detect("/bin/sh").await;
        // 测试环境不一定装了这些工具；只要求解析不出错，且找到的都是绝对路径。
        for p in [d.codex, d.claude, d.node, d.npm].into_iter().flatten() {
            assert!(p.starts_with('/'));
        }
    }
}

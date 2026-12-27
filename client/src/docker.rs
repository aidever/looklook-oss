//! Docker 容器里的会话：读本机 Docker 的 socket（Engine API）列出运行中的容器（读不到再用 `docker ps`），探测容器里的用户、默认目录和装了哪些 AI 工具，
//! 拼出 `docker exec -it …` 启动命令。tmux（会话保持）仍在这台电脑上，容器里只运行工具本身。
//!
//! 容器里的会话没有对话界面：hooks 回调的本机地址、对话记录（`~/.claude/projects` 等）都在容器里，客户端拿不到。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::LocalError;

const TIMEOUT: Duration = Duration::from_secs(8);
const AGENTS: [&str; 2] = ["claude", "codex"];

/// 会话所在的容器（存在 kv：`instance_container.{id}`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Container {
    /// 容器名（或 ID）
    pub name: String,
    /// 容器里的工作目录
    pub dir: String,
    /// 容器里默认用户是 root（新建时探测）
    #[serde(default)]
    pub root: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Probe {
    pub root: bool,
    pub user: String,
    pub workdir: String,
    pub tools: Vec<String>,
}

/// docker 命令：PATH 里的，再看 Docker Desktop / OrbStack 的常见位置（macOS 的 App 从访达启动时 PATH 很短）。
pub fn binary() -> Option<String> {
    if let Some(p) = crate::shells::which("docker") {
        return Some(p);
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    [
        Path::new("/Applications/Docker.app/Contents/Resources/bin/docker").to_path_buf(),
        home.join(".docker/bin/docker"),
        home.join(".orbstack/bin/docker"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .map(|p| p.display().to_string())
}

async fn run(args: &[&str]) -> Result<String, LocalError> {
    let bin = binary().ok_or_else(|| LocalError::new("DOCKER_NOT_FOUND"))?;
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(TIMEOUT, cmd.output())
        .await
        .map_err(|_| LocalError::new("DOCKER_FAILED").with("detail", "timeout"))?
        .map_err(|e| LocalError::new("DOCKER_FAILED").with("detail", e.to_string()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().chars().take(300).collect::<String>();
        return Err(LocalError::new("DOCKER_FAILED").with("detail", err));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 运行中的容器：先直接读本机 Docker 的 socket（不依赖 docker 命令和 PATH），读不到（Windows、远程 DOCKER_HOST、
/// 没有权限等）再用 `docker ps`。
pub async fn list() -> Result<Vec<Listed>, LocalError> {
    #[cfg(unix)]
    for sock in sockets() {
        match tokio::time::timeout(TIMEOUT, api_get(&sock, "/containers/json")).await {
            Ok(Ok(body)) => return Ok(parse_api(&body)),
            Ok(Err(e)) => tracing::debug!(sock = %sock.display(), error = %e, "读 Docker socket 失败"),
            Err(_) => tracing::debug!(sock = %sock.display(), "读 Docker socket 超时"),
        }
    }
    let out = run(&["ps", "--format", "{{json .}}"]).await?;
    Ok(parse_ps(&out))
}

/// 本机 Docker 的 socket：DOCKER_HOST（unix://）、系统默认的、rootless、Docker Desktop / OrbStack 的。只返回存在的。
#[cfg(unix)]
fn sockets() -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    let mut v = vec![];
    match std::env::var("DOCKER_HOST") {
        Ok(h) if !h.is_empty() => match h.strip_prefix("unix://") {
            Some(p) => v.push(PathBuf::from(p)),
            // tcp:// 等远程地址交给 docker 命令
            None => return v,
        },
        _ => {}
    }
    v.push("/var/run/docker.sock".into());
    v.push(format!("/run/user/{}/docker.sock", unsafe { libc::getuid() }).into());
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        v.push(home.join(".docker/run/docker.sock"));
        v.push(home.join(".orbstack/run/docker.sock"));
        v.push(home.join(".colima/default/docker.sock"));
    }
    v.dedup();
    v.retain(|p| p.exists());
    v
}

/// 在 unix socket 上发一个 HTTP/1.0 GET（服务端读完就关连接，不用处理分块），返回 2xx 的响应体。
#[cfg(unix)]
async fn api_get(sock: &Path, path: &str) -> std::io::Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::UnixStream::connect(sock).await?;
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: docker\r\nAccept: application/json\r\n\r\n").as_bytes()).await?;
    let mut buf = Vec::new();
    s.take(8 << 20).read_to_end(&mut buf).await?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| std::io::Error::other("bad response"))?;
    let ok = head.split_whitespace().nth(1).is_some_and(|c| c.starts_with('2'));
    if !ok {
        return Err(std::io::Error::other(head.lines().next().unwrap_or("").to_string()));
    }
    Ok(body.to_string())
}

/// Engine API `GET /containers/json` 的结果（名字带开头的 `/`）。
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_api(body: &str) -> Vec<Listed> {
    let Ok(serde_json::Value::Array(a)) = serde_json::from_str(body) else { return vec![] };
    a.iter()
        .map(|v| {
            let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
            let name = v["Names"].as_array().and_then(|n| n.first()).and_then(|n| n.as_str()).unwrap_or("").trim_start_matches('/').to_string();
            Listed { id: s("Id").chars().take(12).collect(), name, image: s("Image"), status: s("Status") }
        })
        .filter(|c| !c.name.is_empty())
        .collect()
}

fn parse_ps(out: &str) -> Vec<Listed> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        .map(|v| {
            let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
            Listed { id: s("ID"), name: s("Names").split(',').next().unwrap_or("").to_string(), image: s("Image"), status: s("Status") }
        })
        .filter(|c| !c.name.is_empty())
        .collect()
}

/// 容器名 / ID 只允许 Docker 自己允许的字符（首字符必须是字母或数字，防止以 `-` 开头被当作选项注入）。
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// 容器里的目录：绝对路径、不含控制字符和引号。
pub fn valid_dir(dir: &str) -> bool {
    dir.starts_with('/') && dir.len() <= 1000 && !dir.chars().any(|c| c.is_control() || c == '\'' || c == '"')
}

/// 容器里的默认用户、默认目录、装了哪些 AI 工具（用登录 shell 找，PATH 与在容器里打开终端时一致）。
pub async fn probe(name: &str) -> Result<Probe, LocalError> {
    if !valid_name(name) {
        return Err(LocalError::invalid("container", "invalid"));
    }
    let script = format!(
        "id -u; id -un 2>/dev/null || echo; pwd; for t in {}; do command -v $t >/dev/null 2>&1 && echo tool:$t; done; true",
        AGENTS.join(" ")
    );
    let out = run(&["exec", name, "sh", "-lc", &script]).await?;
    Ok(parse_probe(&out))
}

fn parse_probe(out: &str) -> Probe {
    let mut lines = out.lines().map(str::trim);
    let uid = lines.next().unwrap_or("");
    let user = lines.next().unwrap_or("").to_string();
    let workdir = lines.next().unwrap_or("/").to_string();
    let tools = lines.filter_map(|l| l.strip_prefix("tool:")).map(String::from).collect();
    Probe { root: uid == "0", user, workdir: if workdir.starts_with('/') { workdir } else { "/".into() }, tools }
}

/// 容器里的文件夹列表（开始页选“容器里的目录”），字段和 `GET /api/fs/list` 一样，界面共用文件夹选择弹窗。
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct DirList {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<DirEntry>,
    pub exists: bool,
    pub denied: bool,
    pub os: &'static str,
    pub roots: Vec<String>,
    pub home: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
}

/// 列出容器里的子文件夹（以容器默认用户身份）。路径为空或 `~` 取容器里的主目录；不存在时退到最近的已存在上级。
/// 路径和开关作为 `sh -c` 的位置参数传进去，不拼进脚本。
pub async fn list_dirs(name: &str, path: &str, hidden: bool) -> Result<DirList, LocalError> {
    if !valid_name(name) {
        return Err(LocalError::invalid("container", "invalid"));
    }
    let path = path.trim();
    if !(path.is_empty() || path == "~" || path.starts_with("~/") || path.starts_with('/')) || path.chars().any(char::is_control) {
        return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", path));
    }
    const SCRIPT: &str = r#"p=$1; h=${HOME:-/}
case $p in ''|'~') p=$h ;; '~/'*) p=$h/${p#'~/'} ;; esac
want=$p
while [ ! -d "$p" ]; do
  case $p in /|'') p=/; break ;; esac
  p=$(dirname "$p")
done
echo "home:$h"
echo "path:$p"
[ "$p" = "$want" ] && echo exists
cd "$p" 2>/dev/null && [ -r . ] || { echo denied; exit 0; }
for f in .* *; do
  case $f in .|..) continue ;; .*) [ "$2" = 1 ] || continue ;; esac
  [ -d "$f" ] && printf 'd:%s
' "$f"
done
exit 0"#;
    let out = run(&["exec", name, "sh", "-c", SCRIPT, "sh", path, if hidden { "1" } else { "0" }]).await?;
    Ok(parse_dirs(&out))
}

fn parse_dirs(out: &str) -> DirList {
    let mut l = DirList { os: "linux", roots: vec!["/".into()], path: "/".into(), ..Default::default() };
    for line in out.lines() {
        if let Some(h) = line.strip_prefix("home:") {
            l.home = Some(h.to_string()).filter(|h| h.starts_with('/'));
        } else if let Some(p) = line.strip_prefix("path:") {
            // `dirname` 可能留下 `//`、结尾的 `/`
            let p = p.trim_end_matches('/');
            l.path = if p.is_empty() { "/".into() } else { p.replace("//", "/") };
        } else if line == "exists" {
            l.exists = true;
        } else if line == "denied" {
            l.denied = true;
        } else if let Some(n) = line.strip_prefix("d:") {
            l.entries.push(DirEntry { name: n.to_string(), is_dir: true });
        }
    }
    l.entries.sort_by_key(|e| e.name.to_lowercase());
    l.entries.truncate(2000);
    l.parent = (l.path != "/").then(|| match l.path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => l.path[..i].to_string(),
    });
    l
}

/// POSIX sh 的单引号写法（容器里一定是 sh）。
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// 把启动命令放进容器：`docker exec -it [-e NAME=值…] <容器> sh -lc 'mkdir -p <目录>…; cd <目录> && exec <命令>'`。
/// 目录不存在时先建好（和普通文件夹一样，选择文件夹时可以新建）。
/// `inner` 是容器里要运行的命令（POSIX 写法，开头可以带 `NAME=值` 环境变量，例如 root + 全部权限时的
/// `IS_SANDBOX=1 claude …`，这里改成 `-e`）；None 时打开容器里的 shell（有 bash 用 bash）。
/// 返回的命令行按这台电脑的 shell（`family`）加引号。
pub fn exec_command(docker: &str, c: &Container, inner: Option<&str>, family: crate::shells::Family) -> String {
    let q = |s: &str| crate::shells::quote_arg(s, family);
    let mut env = vec![];
    let script = match inner.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cmd) => {
            let mut rest = cmd;
            while let Some((head, tail)) = rest.split_once(' ') {
                let is_env = head.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
                if !is_env {
                    break;
                }
                env.push(head.to_string());
                rest = tail.trim_start();
            }
            format!("exec {rest}")
        }
        None => "if command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh -l; fi".into(),
    };
    let dir = sh_quote(&c.dir);
    let script = format!("mkdir -p {dir} 2>/dev/null; cd {dir} && {script}");
    // PowerShell 里带引号的路径是字符串，要用 `&` 才会当命令运行
    let program = if family == crate::shells::Family::Pwsh { format!("& {}", q(docker)) } else { q(docker) };
    let mut parts = vec![program, "exec".into(), "-it".into()];
    for e in env {
        parts.push("-e".into());
        parts.push(q(&e));
    }
    parts.extend([q(&c.name), "sh".into(), "-lc".into(), q(&script)]);
    parts.join(" ")
}

/// 第一句话、普通终端里的命令接在容器里的命令后面时用的引号（容器里是 sh）。
pub fn quote_inner(s: &str) -> String {
    sh_quote(s)
}

// ---------------- 多团队共享云机容器隔离（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md 命门 #2） ----------------

pub const DEFAULT_ORGS_ROOT: &str = "/var/lib/looklook/orgs";
pub const DEFAULT_FACET_ROOT: &str = "/tmp";
pub const DEFAULT_TEAM_IMAGE: &str = "looklook/sandbox:latest";
pub const LABEL_MANAGED: &str = "looklook.managed";
pub const LABEL_ORG: &str = "looklook.org";
pub const LABEL_TEAM: &str = "looklook.team";
pub const LABEL_RUN: &str = "looklook.run";
pub const LABEL_SESSION: &str = "looklook.session";

/// 多团队共享云机唯一合法的隔离形态：一条 `docker run --rm` 管死内存、CPU、PID 上限、能力剥离、按运行目录挂载、浏览器 facet 隔离与短期 LLM 令牌注入。
#[derive(Debug, Clone, PartialEq)]
pub struct TeamContainerSpec {
    pub org_id: String,
    pub team_id: String,
    pub run_id: String,
    pub session_id: String,
    pub image: String,
    /// 容器内存硬上限（MiB），默认 2048 MiB。
    pub memory_mb: u64,
    /// 容器 CPU 核数上限，默认 2.0 核。
    pub cpus: f32,
    /// 容器进程/线程上限，默认 256（防 fork 炸弹）。
    pub pids_limit: u32,
    /// 宿主机组织工作区根目录（默认 `/var/lib/looklook/orgs`）。
    pub orgs_root: PathBuf,
    /// 宿主机浏览器会话隔离根目录（默认 `/tmp`）。
    pub facet_root: PathBuf,
    /// 服务端单跳 LLM 反代地址（主 Key 永不落云机）。
    pub llm_base_url: Option<String>,
    /// 本次会话短期随机令牌（离职或结束会话立即作废）。
    pub llm_token: Option<String>,
    /// 附加环境变量（键名仅允许 `[A-Za-z_][A-Za-z0-9_]*`）。
    pub extra_env: BTreeMap<String, String>,
    /// 容器内启动命令（空则使用镜像默认入口）。
    pub command: Vec<String>,
}

impl TeamContainerSpec {
    pub fn new(org_id: impl Into<String>, team_id: impl Into<String>, run_id: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self {
            org_id: org_id.into(),
            team_id: team_id.into(),
            run_id: run_id.into(),
            session_id: session_id.into(),
            image: std::env::var("LOOKLOOK_SANDBOX_IMAGE").unwrap_or_else(|_| DEFAULT_TEAM_IMAGE.into()),
            memory_mb: 2048,
            cpus: 2.0,
            pids_limit: 256,
            orgs_root: PathBuf::from(std::env::var("LOOKLOOK_ORGS_ROOT").unwrap_or_else(|_| DEFAULT_ORGS_ROOT.into())),
            facet_root: PathBuf::from(DEFAULT_FACET_ROOT),
            llm_base_url: None,
            llm_token: None,
            extra_env: BTreeMap::new(),
            command: Vec::new(),
        }
    }

    /// 校验标签/路径段安全：只允许字母数字、`-`、`_`，杜绝 `..`、`/` 与选项注入。
    pub fn validate(&self) -> Result<(), LocalError> {
        for (field, val) in [
            ("org_id", &self.org_id),
            ("team_id", &self.team_id),
            ("run_id", &self.run_id),
            ("session_id", &self.session_id),
        ] {
            if !valid_slug_id(val) {
                return Err(LocalError::invalid(field, "invalid"));
            }
        }
        if self.image.trim().is_empty() || self.image.starts_with('-') || self.image.chars().any(char::is_whitespace) {
            return Err(LocalError::invalid("image", "invalid"));
        }
        if self.memory_mb < 128 || self.cpus <= 0.0 || !self.cpus.is_finite() || self.pids_limit < 32 {
            return Err(LocalError::invalid("limits", "invalid"));
        }
        for k in self.extra_env.keys() {
            if !valid_env_key(k) {
                return Err(LocalError::invalid("env", "invalid"));
            }
        }
        Ok(())
    }

    pub fn workspace_host_dir(&self) -> PathBuf {
        self.orgs_root.join(&self.org_id).join("runs").join(&self.team_id).join(&self.run_id)
    }

    pub fn facet_host_dir(&self) -> PathBuf {
        self.facet_root.join(format!("ll-facet-{}", self.session_id))
    }

    pub fn container_name(&self) -> String {
        format!("ll-run-{}", self.run_id)
    }

    /// 拼装标准 `docker run` 参数（不含 `docker` 可执行文件名本身）。
    pub fn docker_run_args(&self) -> Result<Vec<String>, LocalError> {
        self.validate()?;
        let ws = self.workspace_host_dir();
        let facet = self.facet_host_dir();
        let cpus = if (self.cpus.fract()).abs() < f32::EPSILON {
            format!("{}", self.cpus as u32)
        } else {
            format!("{:.2}", self.cpus)
        };
        let mut args = vec![
            "run".into(),
            "--rm".into(),
            "--name".into(),
            self.container_name(),
            "--memory".into(),
            format!("{}m", self.memory_mb),
            "--cpus".into(),
            cpus,
            "--pids-limit".into(),
            self.pids_limit.to_string(),
            "--cap-drop=ALL".into(),
            "--security-opt".into(),
            "no-new-privileges:true".into(),
            "-v".into(),
            format!("{}:/workspace", ws.display()),
            "-v".into(),
            format!("{}:/tmp/facet", facet.display()),
            "-w".into(),
            "/workspace".into(),
            "--label".into(),
            format!("{LABEL_MANAGED}=true"),
            "--label".into(),
            format!("{LABEL_ORG}={}", self.org_id),
            "--label".into(),
            format!("{LABEL_TEAM}={}", self.team_id),
            "--label".into(),
            format!("{LABEL_RUN}={}", self.run_id),
            "--label".into(),
            format!("{LABEL_SESSION}={}", self.session_id),
            "-e".into(),
            "LOOKLOOK_FACET_DIR=/tmp/facet".into(),
        ];
        if let Some(base) = self.llm_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            args.extend(["-e".into(), format!("ANTHROPIC_BASE_URL={base}"), "-e".into(), format!("OPENAI_BASE_URL={base}")]);
        }
        if let Some(tok) = self.llm_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            args.extend(["-e".into(), format!("ANTHROPIC_API_KEY={tok}"), "-e".into(), format!("OPENAI_API_KEY={tok}")]);
        }
        for (k, v) in &self.extra_env {
            // 禁止外部 env 覆写由服务端安全注入的 LLM 令牌或代理地址
            if matches!(k.as_str(), "ANTHROPIC_BASE_URL" | "ANTHROPIC_API_KEY" | "OPENAI_BASE_URL" | "OPENAI_API_KEY") {
                continue;
            }
            args.extend(["-e".into(), format!("{k}={v}")]);
        }
        args.push(self.image.clone());
        args.extend(self.command.iter().cloned());
        Ok(args)
    }

    /// 拼装交给终端/PTY 启动的完整命令行字符串。
    pub fn run_command_line(&self, docker: &str, family: crate::shells::Family) -> Result<String, LocalError> {
        let q = |s: &str| crate::shells::quote_arg(s, family);
        let args = self.docker_run_args()?;
        let program = if family == crate::shells::Family::Pwsh { format!("& {}", q(docker)) } else { q(docker) };
        let mut parts = Vec::with_capacity(args.len() + 1);
        parts.push(program);
        parts.extend(args.iter().map(|a| q(a)));
        Ok(parts.join(" "))
    }
}

fn valid_slug_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_env_key(k: &str) -> bool {
    let b = k.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// 从 `docker ps -a --format "{{.ID}}\t{{.Label \"looklook.run\"}}"` 输出中筛出不在 `active_runs` 里的僵尸容器 ID。
fn select_orphan_containers(ps_output: &str, active_runs: &[String]) -> Vec<String> {
    ps_output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (cid, run_id) = trimmed.split_once('\t').unwrap_or((trimmed, ""));
            let cid = cid.trim();
            let run_id = run_id.trim();
            if cid.is_empty() || !valid_name(cid) {
                return None;
            }
            if run_id.is_empty() || !active_runs.iter().any(|r| r == run_id) {
                Some(cid.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// 按 `looklook.managed=true` 标签清理不在 `active_runs` 里的僵尸隔离容器（节点启动/巡检调用）。
pub async fn cleanup_orphan_containers(active_runs: &[String]) -> Result<Vec<String>, LocalError> {
    if binary().is_none() {
        return Ok(Vec::new());
    }
    let out = run(&[
        "ps",
        "-a",
        "--filter",
        &format!("label={LABEL_MANAGED}=true"),
        "--format",
        "{{.ID}}\t{{.Label \"looklook.run\"}}",
    ])
    .await?;
    let orphans = select_orphan_containers(&out, active_runs);
    let mut removed = Vec::new();
    for cid in orphans {
        match run(&["rm", "-f", &cid]).await {
            Ok(_) => {
                tracing::info!(container = %cid, "已清理僵尸隔离容器");
                removed.push(cid);
            }
            Err(e) => tracing::warn!(container = %cid, error = ?e, "清理僵尸隔离容器失败"),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shells::Family;

    #[test]
    fn team_container_spec_enforces_isolation_flags() {
        let mut spec = TeamContainerSpec::new("org_acme", "tm_pay", "run_101", "sid_9");
        spec.image = "looklook/sandbox:1.0".into();
        spec.memory_mb = 4096;
        spec.cpus = 2.0;
        spec.pids_limit = 256;
        spec.orgs_root = PathBuf::from("/var/lib/looklook/orgs");
        spec.facet_root = PathBuf::from("/tmp");
        spec.llm_base_url = Some("https://looklook.example/api/llm/v1".into());
        spec.llm_token = Some("lltok_short_123".into());
        spec.extra_env.insert("RUST_LOG".into(), "info".into());
        // 尝试用 extra_env 覆盖主令牌必须被忽略
        spec.extra_env.insert("ANTHROPIC_API_KEY".into(), "stolen_attempt".into());
        spec.command = vec!["claude".into(), "--print".into()];

        let args = spec.docker_run_args().unwrap();
        assert_eq!(args[0], "run");
        assert!(args.contains(&"--rm".to_string()));
        assert!(args.windows(2).any(|w| w == ["--memory", "4096m"]));
        assert!(args.windows(2).any(|w| w == ["--cpus", "2"]));
        assert!(args.windows(2).any(|w| w == ["--pids-limit", "256"]));
        assert!(args.contains(&"--cap-drop=ALL".to_string()));
        assert!(args.windows(2).any(|w| w == ["--security-opt", "no-new-privileges:true"]));
        assert!(args.windows(2).any(|w| w == ["-v", "/var/lib/looklook/orgs/org_acme/runs/tm_pay/run_101:/workspace"]));
        assert!(args.windows(2).any(|w| w == ["-v", "/tmp/ll-facet-sid_9:/tmp/facet"]));
        assert!(args.windows(2).any(|w| w == ["--label", "looklook.org=org_acme"]));
        assert!(args.windows(2).any(|w| w == ["--label", "looklook.team=tm_pay"]));
        assert!(args.windows(2).any(|w| w == ["--label", "looklook.run=run_101"]));
        assert!(args.windows(2).any(|w| w == ["-e", "ANTHROPIC_BASE_URL=https://looklook.example/api/llm/v1"]));
        assert!(args.windows(2).any(|w| w == ["-e", "ANTHROPIC_API_KEY=lltok_short_123"]));
        assert!(!args.iter().any(|a| a.contains("stolen_attempt")));
        assert!(args.windows(2).any(|w| w == ["-e", "RUST_LOG=info"]));
        assert_eq!(&args[args.len() - 3..], &["looklook/sandbox:1.0", "claude", "--print"]);
    }

    #[test]
    fn team_container_spec_rejects_traversal_and_injection() {
        assert!(TeamContainerSpec::new("../evil", "tm1", "r1", "s1").docker_run_args().is_err());
        assert!(TeamContainerSpec::new("org1", "tm/bad", "r1", "s1").docker_run_args().is_err());
        assert!(TeamContainerSpec::new("org1", "tm1", "-bad", "s1").docker_run_args().is_err());
        let mut bad_img = TeamContainerSpec::new("org1", "tm1", "r1", "s1");
        bad_img.image = "--privileged".into();
        assert!(bad_img.docker_run_args().is_err());
        let mut bad_env = TeamContainerSpec::new("org1", "tm1", "r1", "s1");
        bad_env.extra_env.insert("BAD-KEY".into(), "1".into());
        assert!(bad_env.docker_run_args().is_err());
    }

    #[test]
    fn orphan_container_selection_keeps_active_runs() {
        let ps = "aaa111\trun_1\nbbb222\trun_2\nccc333\t\n-bad\trun_9\n";
        let orphans = select_orphan_containers(ps, &["run_1".into()]);
        assert_eq!(orphans, vec!["bbb222".to_string(), "ccc333".to_string()]);
    }

    #[test]
    fn parses_ps_and_probe() {
        let ps = "{\"ID\":\"ab12\",\"Names\":\"dev\",\"Image\":\"node:22\",\"Status\":\"Up 2 hours\"}\n\n";
        let l = parse_ps(ps);
        assert_eq!((l[0].id.as_str(), l[0].name.as_str(), l[0].image.as_str()), ("ab12", "dev", "node:22"));
        let p = parse_probe("0\nroot\n/app\ntool:claude\ntool:codex\n");
        assert!(p.root);
        assert_eq!((p.user.as_str(), p.workdir.as_str()), ("root", "/app"));
        assert_eq!(p.tools, vec!["claude", "codex"]);
        assert!(!parse_probe("1000\nnode\n/home/node\n").root);
    }

    #[test]
    fn parses_api_list() {
        let body = r#"[{"Id":"0123456789abcdef","Names":["/dev-box"],"Image":"node:22","Status":"Up 2 hours"},{"Id":"x","Names":[],"Image":"y"}]"#;
        let l = parse_api(body);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].id.as_str(), l[0].name.as_str(), l[0].image.as_str(), l[0].status.as_str()), ("0123456789ab", "dev-box", "node:22", "Up 2 hours"));
        assert!(parse_api("not json").is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_unix_socket() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("docker.sock");
        let l = tokio::net::UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            for code in ["200 OK", "500 Internal Server Error"] {
                let (mut c, _) = l.accept().await.unwrap();
                let mut req = [0u8; 1024];
                let n = c.read(&mut req).await.unwrap();
                assert!(String::from_utf8_lossy(&req[..n]).starts_with("GET /containers/json HTTP/1.0\r\n"));
                c.write_all(format!("HTTP/1.0 {code}\r\nContent-Type: application/json\r\n\r\n[]").as_bytes()).await.unwrap();
            }
        });
        assert_eq!(api_get(&sock, "/containers/json").await.unwrap(), "[]");
        assert!(api_get(&sock, "/containers/json").await.is_err());
    }

    #[test]
    fn parses_dirs() {
        let l = parse_dirs("home:/root\npath:/app/src\nexists\nd:lib\nd:Bin\n");
        assert_eq!((l.path.as_str(), l.parent.as_deref(), l.exists, l.home.as_deref()), ("/app/src", Some("/app"), true, Some("/root")));
        assert_eq!(l.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Bin", "lib"]);
        let r = parse_dirs("home:/\npath:/\ndenied\n");
        assert_eq!((r.path.as_str(), r.parent, r.exists, r.denied), ("/", None, false, true));
        assert_eq!(parse_dirs("path:/home\n").parent.as_deref(), Some("/"));
    }

    #[test]
    fn builds_exec_command() {
        let c = Container { name: "dev".into(), dir: "/app".into(), root: true };
        assert_eq!(
            exec_command("docker", &c, Some("IS_SANDBOX=1 claude --dangerously-skip-permissions 'hi'"), Family::Posix),
            "'docker' exec -it -e 'IS_SANDBOX=1' 'dev' sh -lc 'mkdir -p '\\''/app'\\'' 2>/dev/null; cd '\\''/app'\\'' && exec claude --dangerously-skip-permissions '\\''hi'\\'''"
        );
        assert!(exec_command("docker", &c, None, Family::Posix).ends_with("'dev' sh -lc 'mkdir -p '\\''/app'\\'' 2>/dev/null; cd '\\''/app'\\'' && if command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh -l; fi'"));
        assert!(valid_name("my_app-1.2") && !valid_name("a b") && !valid_name("x;rm") && !valid_name("-u") && !valid_name("--privileged") && !valid_name(".hidden"));
        assert!(valid_dir("/app/src") && !valid_dir("app") && !valid_dir("/a'b"));
    }
}

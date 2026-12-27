//! 和 `codex app-server` 说话（docs/CODEX_UI.md §4）：JSON-RPC，每条消息一帧，走本机 WebSocket。
//!
//! 看看起一个 app-server（`--listen ws://127.0.0.1:<端口>`，带随机口令），所有对话模式的 Codex 终端共用，
//! 每个终端是其中的一个 thread。终端标签里是普通 shell，不接 app-server。
//!
//! app-server 单独运行（不随客户端退出）：客户端重启时正在跑的这一轮不停。
//! 地址、进程号记在 `run/codex-app.json`，口令在 `run/codex-app.token`；下次启动先试着接回去，接不上或者
//! 配置变了（程序、第三方服务商）才另起一个。
//!
//! 这里只管进程和收发：请求按 id 对上答复；通知和 app-server 发来的请求（审批）交给 [`Incoming`] 的接收方。
//! 连接断了所有等着的请求都返回错误，接收方收到 [`Incoming::Closed`]，下次用到时重新连（必要时重新起）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Message};

use crate::error::LocalError;

/// 普通请求等答复的上限（`turn/start` 这些只是确认收到，很快；`thread/resume` 要读整份记录）
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// 新起的 app-server 多久之内要能连上
const START_WAIT: Duration = Duration::from_secs(20);

/// app-server 主动发来的
#[derive(Debug)]
pub enum Incoming {
    Notification { seq: u64, method: String, params: Value },
    /// 要看看答复的请求（审批、提问）：答复用 [`AppServer::respond`]
    Request { id: Value, method: String, params: Value },
    /// 连接断了
    Closed,
}

type Waiter = oneshot::Sender<(u64, Result<Value, Value>)>;

struct PendingCall<'a> {
    waiting: &'a Mutex<HashMap<i64, Waiter>>,
    id: i64,
}

impl Drop for PendingCall<'_> {
    fn drop(&mut self) {
        lock(self.waiting).remove(&self.id);
    }
}

pub struct AppServer {
    out: mpsc::UnboundedSender<Message>,
    waiting: Mutex<HashMap<i64, Waiter>>,
    next: AtomicI64,
    rx_seq: AtomicU64,
    alive: AtomicBool,
    /// 起这个进程时的配置（程序、第三方服务商）；变了要换新进程
    pub signature: String,
    pub(super) running_version: std::sync::OnceLock<String>,
    pid: Option<u32>,
    state_file: PathBuf,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 用户交互登录 shell 里的环境变量（不是 Windows 时）：问一次记下来
static USER_ENV: Mutex<Option<Vec<(String, String)>>> = Mutex::new(None);
/// 并发冷启动时合并成一次 `shell -lic /usr/bin/env`，避免同时起多个登录 shell
static USER_ENV_INIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 用户平时打开终端时的 PATH：从程序坞打开的客户端（和 launchd 起的后台）只有系统默认的 PATH，
/// Homebrew、npm、nvm / fnm 加的目录常只写在 `~/.zshrc` 里，只问登录 shell 也拿不到。
pub(crate) async fn user_path(shell: &str) -> Option<String> {
    user_env(shell).await?.into_iter().rev().find(|(k, _)| k == "PATH").map(|(_, v)| v).filter(|p| !p.is_empty())
}

/// 用户平时打开终端时的全部环境变量（`shell -lic /usr/bin/env`）：终端里的 Claude Code 是在这样的 shell 里起的，
/// `~/.zshrc` 里 export 的代理、Key、工具链变量它都看得到；看看直接起的进程（对话模式）要补上这些才一样。
/// 用 `/usr/bin/env` 打印，不用 shell 自己的语法（fish、nushell 的 `$PATH` 不是冒号分隔）。
pub(crate) async fn user_env(shell: &str) -> Option<Vec<(String, String)>> {
    if cfg!(windows) || shell.is_empty() {
        return None;
    }
    if let Some(e) = lock(&USER_ENV).clone() {
        return Some(e);
    }
    let _g = USER_ENV_INIT.lock().await;
    if let Some(e) = lock(&USER_ENV).clone() {
        return Some(e);
    }
    let mut cmd = tokio::process::Command::new(shell);
    cmd.args(["-lic", "/usr/bin/env"]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await.ok()?.ok()?;
    let env = parse_env(&String::from_utf8_lossy(&out.stdout));
    if env.is_empty() {
        return None;
    }
    *lock(&USER_ENV) = Some(env.clone());
    Some(env)
}

/// `env` 的输出：`名字=值` 一行一个；值里有换行时接在上一个后面。rc 文件在前面打印的其他内容（不像 `名字=` 的行）丢掉。
fn parse_env(out: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![];
    for line in out.lines() {
        let name = line.split_once('=').map(|(k, _)| k).filter(|k| {
            let mut c = k.chars();
            c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
        });
        match (name, v.last_mut()) {
            (Some(k), _) => v.push((k.to_string(), line[k.len() + 1..].to_string())),
            (None, Some(last)) => {
                last.1.push('\n');
                last.1.push_str(line);
            }
            (None, None) => {}
        }
    }
    v
}

/// 与版本检测、安装命令一致。项目显式运行的脚本仍可自行选 Node。
pub(crate) async fn launch_path(shell: &str, program: &Path) -> Option<std::ffi::OsString> {
    if cfg!(windows) { return None; }
    let login = user_path(shell).await;
    let mut dirs = crate::tools::search_dirs(login.as_deref());
    // nvm 等安装的脚本依赖同目录的 Node；仅补回程序实际使用的运行时。
    #[cfg(unix)]
    if let Some(dir) = program.parent().filter(|d| crate::tools::find_unix_tool([*d], "node").is_some()) {
        dirs.retain(|d| d != dir);
        dirs.insert(0, dir.to_path_buf());
    }
    std::env::join_paths(dirs).ok()
}

/// /etc/profile 可能重置 PATH。仅当登录后会换掉程序时使用继承环境，
/// 不覆盖用户在当前 Codex 账号下显式指定的 login shell 策略。
#[cfg(unix)]
pub(super) fn keep_tool_path(home: &Path) -> bool {
    let Some(login) = lock(&USER_ENV).as_ref().and_then(|v| v.iter().rev().find(|(k, _)| k == "PATH").map(|(_, v)| v.clone())) else { return false };
    if !tool_path_differs(&crate::tools::search_dirs(None), &login) { return false; }
    match std::fs::read_to_string(home.join("config.toml")) {
        Ok(text) => !text.contains("allow_login_shell"),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

#[cfg(unix)]
fn tool_path_differs(dirs: &[PathBuf], login: &str) -> bool {
    crate::tools::TOOLS.iter().any(|tool| {
        let Some(path) = crate::tools::find_unix_tool(dirs, tool) else { return false };
        crate::tools::find_unix_tool(std::env::split_paths(login), tool)
            .is_none_or(|other| path != other && path.canonicalize().ok() != other.canonicalize().ok())
    })
}

/// 启动 Codex 用的程序。Windows：npm 装的 `codex.exe`（见 [`super::codex_launch::program`]）；
/// 其他平台：客户端 PATH 里的 `codex`，没有时在用户交互登录 shell 的 PATH 里找（见 [`user_path`]）。
pub async fn program(shell: &str) -> PathBuf {
    if let Some(p) = super::codex_launch::program() {
        return p;
    }
    #[cfg(unix)]
    if let Some(p) = user_path(shell).await.and_then(|path| super::codex_launch::find_unix(path.as_ref())) {
        return p;
    }
    PathBuf::from("codex")
}

/// 口令：第一次用时生成，之后一直用同一个（只有本机的看看和终端里的 TUI 读得到）
fn token(run: &Path) -> std::io::Result<(PathBuf, String)> {
    let path = run.join("codex-app.token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            return Ok((path, t));
        }
    }
    std::fs::create_dir_all(run)?;
    let t = crate::util::random_secret();
    std::fs::write(&path, &t)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok((path, t))
}

async fn ready(port: u16) -> bool {
    let Ok(c) = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build() else { return false };
    c.get(format!("http://127.0.0.1:{port}/readyz")).send().await.is_ok_and(|r| r.status().is_success())
}

fn free_port() -> Option<u16> {
    std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?.local_addr().ok().map(|a| a.port())
}

fn kill_pid(pid: u32) {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    let p = Pid::from_u32(pid);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[p]), true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    let Some(proc_) = sys.process(p) else { return };
    // 只结束我们起的那个，进程号被别的程序重用时不动。npm 装的 codex 是 node 脚本，进程名是 node，所以还要看命令行
    let ours = proc_.name().to_string_lossy().to_ascii_lowercase().starts_with("codex") || proc_.cmd().iter().any(|a| a.to_str() == Some("app-server"));
    if !ours {
        return;
    }
    // 起的时候单独一个进程组（见 spawn）：连 node 起的 codex 本体一起结束，只结束 node 的话它会留在后台
    #[cfg(unix)]
    if unsafe { libc::kill(-(pid as i32), libc::SIGTERM) } == 0 {
        return;
    }
    proc_.kill();
}

/// 删除账号时客户端可能刚重启，还没有重新连接之前的后台进程。
pub(super) fn stop_saved(run: &Path) {
    let file = run.join("codex-app.json");
    let Ok(data) = std::fs::read(&file) else { return };
    let Ok(state) = serde_json::from_slice::<Value>(&data) else { return };
    if let Some(pid) = state["pid"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 1) {
        kill_pid(pid);
    }
    let _ = std::fs::remove_file(file);
}

impl AppServer {
    /// 进程号（资源看板用；接回以前的进程时是记下来的那个）
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// 接上 app-server：`run/codex-app.json` 记着的还在、配置也没变就接回去，否则另起一个（单独运行，不随客户端退出）。
    /// `env`：第三方服务商（环境变量和 `-c` 参数）。
    pub async fn start(run: &Path, program: PathBuf, shell: &str, env: Option<&crate::model::LaunchEnv>, desk: &[(String, String)], signature: String, tx: mpsc::UnboundedSender<Incoming>) -> Result<Arc<Self>, LocalError> {
        let state_file = run.join("codex-app.json");
        let (token_file, token) = token(run).map_err(|e| LocalError::new("CODEX_APP_SERVER").with("detail", e.to_string()))?;
        let saved: Value = std::fs::read_to_string(&state_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let saved_port = saved["port"].as_u64().and_then(|p| u16::try_from(p).ok());
        let saved_pid = saved["pid"].as_u64().map(|p| p as u32);
        let reuse = match saved_port {
            Some(port) if saved["signature"] == signature.as_str() && ready(port).await => Some(port),
            _ => None,
        };
        let (port, pid) = match reuse {
            Some(port) => (port, saved_pid),
            None => {
                if let Some(pid) = saved_pid {
                    kill_pid(pid);
                }
                // 尽量用原来的端口：终端里的 TUI 断线后会自己重连（实测 0.159），端口和口令不变就能接回来
                let port = saved_port
                    .filter(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
                    .or_else(free_port)
                    .ok_or_else(|| LocalError::new("CODEX_APP_SERVER").with("detail", "no free port"))?;
                let path = launch_path(shell, &program).await;
                let pid = spawn(run, &program, path.as_deref(), env, desk, port, &token_file)?;
                let deadline = tokio::time::Instant::now() + START_WAIT;
                while !ready(port).await {
                    if tokio::time::Instant::now() > deadline {
                        kill_pid(pid);
                        let tail = log_tail(run);
                        tracing::warn!(program = %program.display(), log = %tail, "Codex 的后台服务没有起来");
                        return Err(LocalError::new("CODEX_APP_SERVER").with("detail", if tail.is_empty() { "app-server did not start".to_string() } else { tail }));
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                let _ = std::fs::write(&state_file, json!({ "port": port, "pid": pid, "signature": signature }).to_string());
                (port, Some(pid))
            }
        };
        let url = format!("ws://127.0.0.1:{port}");
        let me = Self::connect(&url, &token, signature, pid, state_file, tx).await?;
        let cli_version = detected_cli_version(&program).await;
        tracing::debug!(%cli_version, "Codex app-server handshake");
        let init = json!({
            "clientInfo": { "name": "looklook", "title": "Looklook", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": {
                "experimentalApi": true,
                "extensions": { "openai/form": {} },
            },
        });
        let handshake = me.call("initialize", init).await?;
        // 从运行中进程自己的握手读取，不能拿刚覆盖到磁盘的版本冒充。
        if let Some(v) = handshake["userAgent"].as_str().and_then(|a| a.split_whitespace().next())
            .and_then(|a| a.split_once('/')).map(|(_, v)| v).filter(|v| semver::Version::parse(v).is_ok()) {
            let _ = me.running_version.set(v.to_owned());
        }
        me.notify("initialized", Value::Null).await?;
        Ok(me)
    }

    async fn connect(url: &str, token: &str, signature: String, pid: Option<u32>, state_file: PathBuf, tx: mpsc::UnboundedSender<Incoming>) -> Result<Arc<Self>, LocalError> {
        let err = |e: String| LocalError::new("CODEX_APP_SERVER").with("detail", e);
        let mut req = url.into_client_request().map_err(|e| err(e.to_string()))?;
        req.headers_mut().insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).map_err(|e| err(e.to_string()))?);
        // 不带 Origin（app-server 拒绝带 Origin 的连接，防网页连进来）
        let addr = url.trim_start_matches("ws://").to_string();
        let tcp = tokio::net::TcpStream::connect(&addr).await.map_err(|e| err(e.to_string()))?;
        // plugin/list 实测单帧约 100 MiB，超过默认的 16 MiB 帧和 64 MiB 消息上限。
        // 仅为本机 app-server 放宽限制，保留有限上限。
        let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
            .max_frame_size(Some(192 << 20))
            .max_message_size(Some(192 << 20));
        let (ws, _) = tokio_tungstenite::client_async_with_config(req, tcp, Some(config)).await.map_err(|e| err(e.to_string()))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut out_rx) = mpsc::unbounded_channel::<Message>();
        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        let me = Arc::new(Self { out, waiting: Mutex::new(HashMap::new()), next: AtomicI64::new(1), rx_seq: AtomicU64::new(0), alive: AtomicBool::new(true), signature, pid, state_file, running_version: Default::default() });
        let reader = me.clone();
        tokio::spawn(async move {
            while let Some(Ok(m)) = stream.next().await {
                let text = match &m {
                    Message::Text(t) => t.as_str(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(msg) = serde_json::from_str::<Value>(text) else { continue };
                reader.dispatch(msg, &tx);
            }
            reader.alive.store(false, Ordering::SeqCst);
            let seq = reader.rx_seq.fetch_add(1, Ordering::SeqCst) + 1;
            for (_, w) in lock(&reader.waiting).drain() {
                let _ = w.send((seq, Err(json!({ "message": "app-server connection closed" }))));
            }
            let _ = tx.send(Incoming::Closed);
        });
        Ok(me)
    }

    fn dispatch(&self, mut msg: Value, tx: &mpsc::UnboundedSender<Incoming>) {
        let seq = self.rx_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let method = msg["method"].as_str().map(String::from);
        match (msg.get("id"), method) {
            (Some(id), None) => {
                let Some(n) = id.as_i64() else { return };
                if let Some(w) = lock(&self.waiting).remove(&n) {
                    let r = match msg.get("error") {
                        Some(e) => Err(e.clone()),
                        None => Ok(msg.get_mut("result").map(Value::take).unwrap_or(Value::Null)),
                    };
                    let _ = w.send((seq, r));
                }
            }
            (Some(id), Some(method)) => {
                let _ = tx.send(Incoming::Request { id: id.clone(), method, params: msg["params"].clone() });
            }
            (None, Some(method)) => {
                let _ = tx.send(Incoming::Notification { seq, method, params: msg["params"].clone() });
            }
            (None, None) => {}
        }
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn send(&self, msg: Value) -> Result<(), LocalError> {
        self.out.send(Message::text(msg.to_string())).map_err(|_| LocalError::new("CODEX_APP_SERVER").with("detail", "closed"))
    }

    /// 发请求、等答复，一并返回该答复在 WebSocket 上的帧序号（用来和排队中的通知比先后）。
    pub async fn call_seq(&self, method: &str, params: Value) -> Result<(u64, Value), LocalError> {
        if !self.alive() {
            return Err(LocalError::new("CODEX_APP_SERVER").with("detail", "not running"));
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting).insert(id, tx);
        // Also remove the waiter when the caller cancels or uses a shorter deadline.
        let _pending = PendingCall { waiting: &self.waiting, id };
        self.send(json!({ "id": id, "method": method, "params": params }))?;
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok((seq, Ok(v)))) => Ok((seq, v)),
            Ok(Ok((_, Err(e)))) => {
                let msg = e["message"].as_str().unwrap_or("").chars().take(500).collect::<String>();
                if matches!(method, "initialize" | "turn/start") && matches!(e["code"].as_i64(), Some(-32601 | -32602)) {
                    tracing::warn!(method, rpc_code = %e["code"], "Codex app-server 拒绝方法或参数，请检查 CLI 协议兼容性");
                }
                tracing::debug!(method, error = %e, "app-server 请求失败");
                Err(LocalError::new("CODEX_REQUEST_FAILED").with("detail", msg).with("rpc_code", &e["code"]))
            }
            Ok(Err(_)) => Err(LocalError::new("CODEX_APP_SERVER").with("detail", "closed")),
            Err(_) => {
                Err(LocalError::new("CODEX_APP_SERVER").with("detail", format!("{method} timeout")))
            }
        }
    }

    /// 发请求、等答复。app-server 答错误时返回 `CODEX_REQUEST_FAILED`（带上它的 message）。
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, LocalError> {
        self.call_seq(method, params).await.map(|(_, v)| v)
    }

    /// 模型和 MCP 目录都使用 data / nextCursor。保留线程和筛选参数，避免缓存残缺的第一页。
    pub async fn list_all(&self, method: &str, mut params: Value) -> Result<Value, LocalError> {
        let mut seen = std::collections::HashSet::new();
        let mut data = Vec::new();
        loop {
            let mut page = self.call(method, params.clone()).await?;
            let Some(Value::Array(rows)) = page.get_mut("data") else {
                return Err(LocalError::new("CODEX_REQUEST_FAILED").with("detail", "missing page data"));
            };
            data.append(rows);
            let Some(cursor) = page["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                page["data"] = Value::Array(data);
                return Ok(page);
            };
            if !seen.insert(cursor.to_owned()) {
                return Err(LocalError::new("CODEX_REQUEST_FAILED").with("detail", "repeated pagination cursor"));
            }
            params["cursor"] = json!(cursor);
        }
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), LocalError> {
        let mut msg = json!({ "method": method });
        if !params.is_null() {
            msg["params"] = params;
        }
        self.send(msg)
    }

    /// 答复 app-server 发来的请求
    pub async fn respond(&self, id: Value, result: Value) -> Result<(), LocalError> {
        self.send(json!({ "id": id, "result": result }))
    }

    /// 不支持的请求：答错误，app-server 按拒绝处理
    pub async fn respond_error(&self, id: Value, message: &str) -> Result<(), LocalError> {
        self.send(json!({ "id": id, "error": { "code": -32601, "message": message } }))
    }

    /// 换新进程时（配置变了）结束这一个
    pub fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.out.send(Message::Close(None));
        if let Some(pid) = self.pid {
            kill_pid(pid);
        }
        let _ = std::fs::remove_file(&self.state_file);
    }
}

/// 解析本机 Codex CLI 版本号（如 `codex-cli 0.177.3` → `0.177.3`），仅供诊断。
fn parse_cli_version(out: &str) -> Option<String> {
    out.split_whitespace()
        .map(|tok| tok.trim_start_matches('v'))
        .find(|tok| {
            let mut parts = tok.split('.');
            matches!(
                (parts.next(), parts.next(), parts.next()),
                (Some(a), Some(b), Some(c))
                    if !a.is_empty() && a.chars().all(|ch| ch.is_ascii_digit())
                    && !b.is_empty() && b.chars().all(|ch| ch.is_ascii_digit())
                    && !c.is_empty() && c.chars().take_while(|ch| ch.is_ascii_digit()).count() > 0
            )
        })
        .map(String::from)
}

async fn detected_cli_version(program: &Path) -> String {
    // CLI upgrades can replace a binary or npm package without changing its path.
    // Check once per handshake, including after a previous detection timeout.
    let fallback = "unknown".to_string();
    let mut cmd = tokio::process::Command::new(program);
    cmd.arg("--version").stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let out = tokio::time::timeout(Duration::from_secs(3), cmd.output())
        .await
        .ok()
        .and_then(Result::ok);
    out.filter(|o| o.status.success())
        .and_then(|o| {
            let s = format!("{} {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            parse_cli_version(&s)
        })
        .unwrap_or(fallback)
}

/// `thread_unload_delay_secs`：没人订阅的对话过多久才真的卸载。默认要等很久，期间对话一直被这个 app-server 占着，
/// 停了会话后 ChatGPT 桌面端打开同一段对话会提示被占用；看看自己会订阅着在用的对话，退订就是不用了，几秒后放掉。
/// 不再注入实验性 feature flag（`default_mode_request_user_input` / `suppress_unstable_features_warning`），
/// 保持与官方默认 `codex app-server` 一致的启动参数。
const ASK_TOOL: [&str; 2] = [
    "-c",
    "thread_unload_delay_secs=2",
];

/// 单独起一个 app-server（不挂在客户端进程上：客户端退出它照常运行）。返回进程号。
/// 直接起 codex，不经 shell 转一手（shell 的语法各不相同，起不来时也说不清是谁没找到）；
/// 不是 Windows 时 PATH 换成 [`launch_path`]：npm / Homebrew 装的 codex 是 node 脚本，要能找到 node。
fn spawn(
    run: &Path,
    program: &Path,
    path: Option<&std::ffi::OsStr>,
    env: Option<&crate::model::LaunchEnv>,
    desk: &[(String, String)],
    port: u16,
    token_file: &Path,
) -> Result<u32, LocalError> {
    std::fs::create_dir_all(run).map_err(|e| LocalError::new("CODEX_APP_SERVER").with("detail", format!("{}: {e}", run.display())))?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.envs(desk.iter().map(|(k, v)| (k, v)));
    if let Some(p) = path {
        cmd.env("PATH", p);
    }
    if let Some(e) = env {
        e.apply(&mut cmd)?;
    }
    let log = std::fs::OpenOptions::new().create(true).append(true).open(run.join("codex-app.log")).ok();
    cmd.arg("app-server")
        .args(ASK_TOOL)
        .args(["--listen", &format!("ws://127.0.0.1:{port}"), "--ws-auth", "capability-token", "--ws-token-file"])
        .arg(token_file)
        .current_dir(run)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log.map(Stdio::from).unwrap_or_else(Stdio::null))
        .kill_on_drop(false);
    // 没有窗口、单独一个进程组（客户端结束时不会被一起结束）
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000 | 0x0000_0200);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn().map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound { "CODEX_NOT_FOUND" } else { "CODEX_APP_SERVER" };
        tracing::warn!(program = %program.display(), error = %e, "Codex 的后台服务起不来");
        LocalError::new(code).with("detail", format!("{}: {e}", program.display()))
    })?;
    let pid = child.id().ok_or_else(|| LocalError::new("CODEX_APP_SERVER").with("detail", "no pid"))?;
    // 不等它结束；句柄丢掉不影响进程
    drop(child);
    Ok(pid)
}

/// ChatGPT / Codex 桌面端给它自己的 app-server 带的浏览器、电脑操作环境变量（macOS / Windows）。
/// 默认关闭（避免跨进程抓取官方桌面端内部管道/token 导致风控特征），仅在显式设置 `LOOKLOOK_CODEX_DESKTOP_ENV=1` 时启用。
pub fn desktop_env() -> Vec<(String, String)> {
    let opt_in = std::env::var("LOOKLOOK_CODEX_DESKTOP_ENV")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !opt_in || !(cfg!(target_os = "macos") || cfg!(target_os = "windows")) {
        return vec![];
    }
    static CACHE: Mutex<Option<(std::time::Instant, Vec<(String, String)>)>> = Mutex::new(None);
    if let Some((at, v)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < Duration::from_secs(10) {
            return v.clone();
        }
    }
    let v = scan_desktop_env();
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), v.clone()));
    v
}

const DESKTOP_PREFIXES: [&str; 7] = [
    "BROWSER_USE_",
    "CODEX_DESKTOP_",
    "COMPUTER_USE_",
    "CUA_REPL_",
    "NODE_REPL_",
    "SKY_CUA_",
    "UNIFIED_COMPUTER_USE_",
];

const DESKTOP_SIG_KEYS: [&str; 6] = [
    "BROWSER_USE_ACCESS_PIPE_PATH",
    "CODEX_DESKTOP_APP",
    "CUA_REPL_ENABLED_SURFACES",
    "NODE_REPL_AUTH_TOKEN",
    "SKY_CUA_NATIVE_PIPE",
    "SKY_CUA_SERVICE_PATH",
];

fn is_desktop_app_server_cmd(cmd: &[&str]) -> bool {
    if !cmd.contains(&"app-server") {
        return false;
    }
    // 排除 Looklook 自己启动的 app-server，避免自引用
    if cmd.contains(&"--ws-token-file") {
        return false;
    }
    let Some(exe) = cmd.first() else { return false };
    if exe.contains(".app/Contents/") {
        return true;
    }
    let norm = exe.replace('\\', "/").to_ascii_lowercase();
    if norm.contains("node_modules/@openai/codex") {
        return false;
    }
    norm.contains("windowsapps/openai.")
        || norm.contains("/programs/codex/")
        || norm.contains("/programs/chatgpt/")
        || norm.contains("/openai/codex/")
        || norm.contains("/openai/chatgpt/")
}

fn pipe_exists(path: &str) -> bool {
    let p = path.trim();
    if p.is_empty() {
        return false;
    }
    // Windows 命名管道用 Path::exists() 可能触发连接或误判，直接视为有效
    if p.starts_with(r"\\.\pipe\") || p.starts_with("//./pipe/") {
        return true;
    }
    Path::new(p).exists()
}

fn has_computer_surface(vars: &[(String, String)]) -> bool {
    vars.iter().any(|(k, v)| {
        k == "CUA_REPL_ENABLED_SURFACES"
            && v.split(',').any(|s| s.trim().eq_ignore_ascii_case("computer"))
    })
}

fn desktop_candidate_score(vars: &[(String, String)], exists: impl Fn(&str) -> bool) -> (bool, bool, bool, usize) {
    let live_cua = vars
        .iter()
        .any(|(k, v)| (k == "SKY_CUA_SERVICE_PATH" || k == "SKY_CUA_NATIVE_PIPE") && exists(v));
    let computer = has_computer_surface(vars);
    let live_browser = vars
        .iter()
        .any(|(k, v)| k == "BROWSER_USE_ACCESS_PIPE_PATH" && exists(v));
    (live_cua, computer, live_browser, vars.len())
}

fn scan_desktop_env() -> Vec<(String, String)> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always).with_environ(UpdateKind::Always));
    let mut best: Option<((bool, bool, bool, usize), Vec<(String, String)>)> = None;
    for p in sys.processes().values() {
        let cmd: Vec<&str> = p.cmd().iter().filter_map(|a| a.to_str()).collect();
        if !is_desktop_app_server_cmd(&cmd) {
            continue;
        }
        let mut vars: Vec<(String, String)> = p
            .environ()
            .iter()
            .filter_map(|e| e.to_str()?.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
            .filter(|(k, _)| DESKTOP_PREFIXES.iter().any(|x| k.starts_with(x)))
            .collect();
        if vars.is_empty() {
            continue;
        }
        vars.sort_by(|a, b| a.0.cmp(&b.0));
        let score = desktop_candidate_score(&vars, pipe_exists);
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, vars));
        }
    }
    best.map(|(_, v)| v).unwrap_or_default()
}

/// 抄来的桌面端变量里会变的那部分（浏览器管道、CUA 管道、启用的 surface、REPL 令牌），算进 app-server 的配置签名：
/// 桌面端重开或切换 Computer Use 开关时，空闲时换新的 app-server。没有时为空。
pub fn desktop_signature(vars: &[(String, String)]) -> String {
    let mut parts: Vec<(&str, &str)> = vars
        .iter()
        .filter(|(k, v)| !v.trim().is_empty() && DESKTOP_SIG_KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    parts.sort_by_key(|(k, _)| *k);
    parts.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(";")
}

/// 当前抄到的桌面端 Browser / Computer Use 连接状态（给 `/mcp` 和排查用）
pub fn desktop_cua_status(vars: &[(String, String)]) -> Value {
    let browser_pipe = vars.iter().any(|(k, v)| k == "BROWSER_USE_ACCESS_PIPE_PATH" && pipe_exists(v));
    let cua_pipe = vars
        .iter()
        .any(|(k, v)| (k == "SKY_CUA_SERVICE_PATH" || k == "SKY_CUA_NATIVE_PIPE") && pipe_exists(v));
    let surfaces = vars
        .iter()
        .find(|(k, _)| k == "CUA_REPL_ENABLED_SURFACES")
        .map(|(_, v)| v.as_str());
    json!({
        "desktopConnected": !vars.is_empty(),
        "browserPipe": browser_pipe,
        "cuaPipe": cua_pipe,
        "computerSurface": has_computer_surface(vars),
        "surfaces": surfaces,
    })
}

/// app-server 的日志最后几行（起不来时放进报错里，免得只看到“连不上”）
fn log_tail(run: &Path) -> String {
    let text = std::fs::read_to_string(run.join("codex-app.log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" / ");
    tail.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect()
}

#[cfg(test)]
pub(super) fn test_reply(server: &AppServer, request: &Value, result: Value) {
    let tx = lock(&server.waiting).remove(&request["id"].as_i64().unwrap()).unwrap();
    tx.send((0, Ok(result))).unwrap();
}

#[cfg(test)]
pub(super) fn test_method_missing(server: &AppServer, request: &Value) {
    let tx = lock(&server.waiting).remove(&request["id"].as_i64().unwrap()).unwrap();
    tx.send((0, Err(json!({"code":-32601,"message":"not implemented yet"})))).unwrap();
}

#[cfg(test)]
pub(super) fn test_connection() -> (Arc<AppServer>, mpsc::UnboundedReceiver<Message>) {
    let (out, messages) = mpsc::unbounded_channel();
    let server = AppServer {
        out,
        waiting: Mutex::new(HashMap::new()),
        next: AtomicI64::new(1),
        rx_seq: AtomicU64::new(0),
        alive: AtomicBool::new(true),
        signature: String::new(),
        pid: None,
        state_file: PathBuf::new(),
        running_version: Default::default(),
    };
    (Arc::new(server), messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catalog_pages_keep_filters_and_reject_cursor_loops() {
        for repeat in [false, true] {
            let (server, mut messages) = test_connection();
            let params = json!({"threadId":"t","detail":"toolsAndAuthOnly","limit":100});
            let read = server.list_all("mcpServerStatus/list", params.clone());
            let respond = async {
                for i in 0..2 {
                    let msg = messages.recv().await.unwrap();
                    let req: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                    let mut expected = params.clone();
                    if i == 1 { expected["cursor"] = json!("next"); }
                    assert_eq!(req["params"], expected);
                    let next = (i == 0 || repeat).then_some("next");
                    let tx = lock(&server.waiting).remove(&req["id"].as_i64().unwrap()).unwrap();
                    tx.send((0, Ok(json!({"data":[i],"nextCursor":next})))).unwrap();
                }
            };
            let (result, ()) = tokio::join!(read, respond);
            if repeat {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap()["data"], json!([0, 1]));
            }
        }
    }

    #[tokio::test]
    async fn settings_quota_cancelled_rpc_clears_pending_call() {
        let (server, mut messages) = test_connection();
        let mut request = Box::pin(server.call("account/rateLimits/read", Value::Null));
        let msg = tokio::select! {
            biased;
            _ = &mut request => panic!("completed without a response"),
            msg = messages.recv() => msg,
        };
        assert!(msg.is_some());
        assert_eq!(lock(&server.waiting).len(), 1);
        drop(request);
        assert!(lock(&server.waiting).is_empty());
    }

    /// 抄桌面端 app-server 的浏览器与 CUA 变量：认 `.app/Contents/` 下的 app-server，
    /// 优先选带活跃 CUA 管道和 computer surface 的进程，只抄白名单前缀
    #[cfg(unix)]
    #[test]
    fn copies_desktop_browser_env() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("ChatGPT.app/Contents/MacOS");
        std::fs::create_dir_all(&app).unwrap();
        let bin = app.join("codex");
        std::os::unix::fs::symlink("/bin/bash", &bin).unwrap();
        let sock = dir.path().join("x.sock");
        let cua_sock = dir.path().join("sky.sock");
        std::fs::write(&sock, "").unwrap();
        std::fs::write(&cua_sock, "").unwrap();
        let mut browser_only = std::process::Command::new(&bin)
            .args(["-c", "sleep 30; true", "app-server"])
            .env("BROWSER_USE_ACCESS_PIPE_PATH", &sock)
            .env("CUA_REPL_ENABLED_SURFACES", "browser")
            .env("UNRELATED_SECRET", "no")
            .spawn()
            .unwrap();
        let mut full_cua = std::process::Command::new(&bin)
            .args(["-c", "sleep 30; true", "app-server"])
            .env("BROWSER_USE_ACCESS_PIPE_PATH", &sock)
            .env("SKY_CUA_SERVICE_PATH", &cua_sock)
            .env("CUA_REPL_ENABLED_SURFACES", "browser,computer")
            .env("CODEX_DESKTOP_APP", "1")
            .env("UNRELATED_SECRET", "no")
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let v = scan_desktop_env();
        let _ = (browser_only.kill(), full_cua.kill());
        assert!(v.contains(&("BROWSER_USE_ACCESS_PIPE_PATH".into(), sock.display().to_string())), "{v:?}");
        assert!(v.contains(&("SKY_CUA_SERVICE_PATH".into(), cua_sock.display().to_string())), "{v:?}");
        assert!(v.contains(&("CUA_REPL_ENABLED_SURFACES".into(), "browser,computer".into())), "{v:?}");
        assert!(v.contains(&("CODEX_DESKTOP_APP".into(), "1".into())), "{v:?}");
        assert!(!v.iter().any(|(k, _)| k == "UNRELATED_SECRET"));
        let sig = desktop_signature(&v);
        assert!(sig.contains(&format!("BROWSER_USE_ACCESS_PIPE_PATH={}", sock.display())), "{sig}");
        assert!(sig.contains(&format!("SKY_CUA_SERVICE_PATH={}", cua_sock.display())), "{sig}");
        assert!(sig.contains("CUA_REPL_ENABLED_SURFACES=browser,computer"), "{sig}");
        let status = desktop_cua_status(&v);
        assert_eq!(status["desktopConnected"], true);
        assert_eq!(status["browserPipe"], true);
        assert_eq!(status["cuaPipe"], true);
        assert_eq!(status["computerSurface"], true);
        assert_eq!(status["surfaces"], "browser,computer");
    }

    #[test]
    fn detects_macos_and_windows_desktop_app_server() {
        assert!(is_desktop_app_server_cmd(&["/Applications/ChatGPT.app/Contents/Resources/codex", "app-server", "--stdio"]));
        assert!(is_desktop_app_server_cmd(&["/Applications/Codex.app/Contents/MacOS/codex", "app-server"]));
        assert!(is_desktop_app_server_cmd(&[r"C:\Program Files\WindowsApps\OpenAI.Codex_26.527.0.0_x64\codex.exe", "app-server"]));
        assert!(is_desktop_app_server_cmd(&[r"C:\Users\me\AppData\Local\Programs\Codex\resources\codex.exe", "app-server"]));
        // 排除 Looklook 自己起的 app-server
        assert!(!is_desktop_app_server_cmd(&[
            "/Applications/Codex.app/Contents/MacOS/codex",
            "app-server",
            "--ws-token-file",
            "/tmp/codex-app.token",
        ]));
        // 排除 npm CLI 安装的 codex
        assert!(!is_desktop_app_server_cmd(&[
            r"C:\Users\me\AppData\Roaming\npm\node_modules\@openai\codex\vendor\codex.exe",
            "app-server",
        ]));
        assert!(!is_desktop_app_server_cmd(&["/Applications/ChatGPT.app/Contents/MacOS/ChatGPT"]));
    }

    #[test]
    fn desktop_signature_tracks_cua_and_browser_changes() {
        let browser_only = vec![
            ("BROWSER_USE_ACCESS_PIPE_PATH".into(), r"\\.\pipe\browser-1".into()),
            ("CUA_REPL_ENABLED_SURFACES".into(), "browser".into()),
        ];
        let with_cua = vec![
            ("BROWSER_USE_ACCESS_PIPE_PATH".into(), r"\\.\pipe\browser-1".into()),
            ("CUA_REPL_ENABLED_SURFACES".into(), "browser,computer".into()),
            ("SKY_CUA_NATIVE_PIPE".into(), r"\\.\pipe\sky-1".into()),
        ];
        assert_ne!(desktop_signature(&browser_only), desktop_signature(&with_cua));
        assert!(desktop_signature(&[]).is_empty());

        let s1 = desktop_candidate_score(&browser_only, pipe_exists);
        let s2 = desktop_candidate_score(&with_cua, pipe_exists);
        assert!(s2 > s1, "expected full CUA candidate {s2:?} > browser-only {s1:?}");
        let status = desktop_cua_status(&with_cua);
        assert_eq!(status["browserPipe"], true);
        assert_eq!(status["cuaPipe"], true);
        assert_eq!(status["computerSurface"], true);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cli_version_from_windows_cmd_shim() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("codex test.cmd");
        std::fs::write(&program, "@echo codex-cli 0.178.0\r\n").unwrap();
        assert_eq!(detected_cli_version(&program).await, "0.178.0");
    }

    #[cfg(unix)]
    #[test]
    fn login_reset_detects_shadowing_but_not_aliases() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let dirs = [temp.path().join("managed")];
        let system = temp.path().join("system");
        std::fs::create_dir(&dirs[0]).unwrap();
        std::fs::create_dir(&system).unwrap();
        for dir in [&dirs[0], &system] {
            std::fs::write(dir.join("codex"), "").unwrap();
            std::fs::set_permissions(dir.join("codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(tool_path_differs(&dirs, system.to_str().unwrap()));
        std::fs::remove_file(system.join("codex")).unwrap();
        symlink(dirs[0].join("codex"), system.join("codex")).unwrap();
        assert!(!tool_path_differs(&dirs, system.to_str().unwrap()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_version_tracks_in_place_upgrade() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("codex");
        for version in ["0.177.3", "0.178.0"] {
            std::fs::write(&program, format!("#!/bin/sh\necho codex-cli {version}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(detected_cli_version(&program).await, version);
        }
    }

    #[test]
    fn parses_cli_version_strings() {
        assert_eq!(parse_cli_version("codex-cli 0.177.3\n").as_deref(), Some("0.177.3"));
        assert_eq!(parse_cli_version("v0.179.0-beta.1").as_deref(), Some("0.179.0-beta.1"));
        assert_eq!(parse_cli_version("codex-cli unknown"), None);
    }

    // 用本机真实插件目录验证大帧读取及后续请求，需已登录的 Codex。
    #[tokio::test]
    #[ignore]
    async fn codex_plugin_catalog_roundtrip() {
        let run = tempfile::tempdir().unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let program = PathBuf::from(std::env::var("CODEX_E2E_BIN").expect("CODEX_E2E_BIN"));
        let server = AppServer::start(run.path(), program, "/bin/bash", None, &[], "catalog".into(), tx).await.unwrap();
        let params = json!({ "cwds": [std::env::current_dir().unwrap()] });
        let installed = server.call("plugin/installed", params.clone()).await;
        let result = server.call("plugin/list", params).await;
        let followup = server.call("account/read", json!({})).await;
        server.kill();
        let installed = installed.unwrap();
        let local = installed["marketplaces"].as_array().unwrap().iter()
            .flat_map(|m| m["plugins"].as_array().unwrap()).collect::<Vec<_>>();
        assert!(local.iter().all(|p| p["installed"] == true));
        eprintln!("installed plugin count: {}", local.len());
        let catalog = result.unwrap();
        let count: usize = catalog["marketplaces"].as_array().unwrap().iter()
            .filter_map(|m| m["plugins"].as_array()).map(Vec::len).sum();
        eprintln!("plugin count: {count}");
        assert!(count > 0);
        assert!(followup.is_ok());
    }

    #[test]
    fn parses_env_output() {
        let v = parse_env("Welcome!\nHOME=/home/a\nMULTI=one\ntwo\nPATH=/bin:/usr/bin\nEMPTY=\n");
        assert_eq!(v, vec![("HOME".into(), "/home/a".into()), ("MULTI".into(), "one\ntwo".into()), ("PATH".into(), "/bin:/usr/bin".into()), ("EMPTY".into(), String::new())]);
    }

    #[tokio::test]
    async fn program_falls_back_to_name() {
        // 找不到时至少给出名字，由系统去找（报错由 spawn 返回）
        let p = program(&crate::shells::login_shell()).await;
        assert!(p.file_stem().is_some_and(|s| s.to_string_lossy().starts_with("codex")));
    }

    /// 端到端：像从程序坞打开的客户端那样，PATH 里没有 codex，只有用户 shell 的配置里加了它所在的目录：
    /// 照样能找到、起得来 app-server。要装好 codex（不调模型，不用额度）：
    /// `CODEX_E2E_BIN=<codex 的完整路径> cargo test codex_app_from_bare_path -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn codex_app_from_bare_path() {
        let real = PathBuf::from(std::env::var("CODEX_E2E_BIN").expect("CODEX_E2E_BIN"));
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("tools bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(&real, bin.join("codex")).unwrap();
        let node = std::env::split_paths(&std::env::var_os("PATH").unwrap()).find(|d| d.join("node").is_file()).map(|d| d.display().to_string()).unwrap_or_default();
        std::fs::write(home.path().join(".bash_profile"), format!("export PATH=\"$HOME/tools bin:{node}:/usr/bin:/bin\"\n")).unwrap();
        let codex_home = std::env::var("CODEX_HOME").unwrap_or_else(|_| dirs::home_dir().unwrap().join(".codex").display().to_string());
        std::env::set_var("CODEX_HOME", codex_home);
        std::env::set_var("HOME", home.path());
        std::env::set_var("PATH", "/sbin");
        let program = program("/bin/bash").await;
        assert_eq!(program, bin.join("codex"), "在用户 shell 的 PATH 里找到");
        let run = home.path().join("run");
        let (tx, _rx) = mpsc::unbounded_channel();
        let server = AppServer::start(&run, program, "/bin/bash", None, &[], "e2e".into(), tx).await.unwrap_or_else(|e| panic!("{e:?}"));
        assert!(server.alive());
        server.kill();
    }
}

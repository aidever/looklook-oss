//! 和 `claude -p --input-format stream-json --output-format stream-json` 说话（docs/CLAUDE_SDK.md）。
//!
//! 这是 Claude Agent SDK 用的同一套协议：每行一条 JSON，走子进程的 stdin / stdout。用户自己装的 `claude` 就能用，
//! 不需要 SDK 本身（SDK 也只是起这个进程）。
//!
//! - 看看发：用户消息（`{"type":"user",…}`）、控制请求（`initialize`、`interrupt`、`set_model`、`set_permission_mode`、
//!   `apply_flag_settings`、`stop_task`……），控制请求按 `request_id` 对上答复；
//! - claude 发：对话消息（`system`、`assistant`、`user`、`result`、`stream_event`……），
//!   以及要看看答复的控制请求（`can_use_tool` 审批、`hook_callback` 注册的 hook），用 [`Proc::respond`] 答。
//!
//! 一个对话模式的 Claude Code 终端一个进程，看看是它的父进程：客户端退出时它也退出（stdin 关了），
//! 下次用到时 `--resume` 接着同一段对话（对话记录照常写在 `projects/` 下）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::error::LocalError;

/// 控制请求等答复的上限（`initialize` 要加载插件、MCP，慢的机器上要几秒）
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// 进程出错时最多留下这么多行 stderr（界面上显示最后几行）
const STDERR_KEEP: usize = 40;

/// claude 发来的
#[derive(Debug)]
pub enum Incoming {
    /// 对话消息，或者要答复的控制请求（`type` 为 `control_request`）
    Message(Value),
    /// 进程退出了：退出码、最后几行 stderr
    Exited { code: Option<i32>, stderr: String },
}

type Waiter = oneshot::Sender<Result<Value, String>>;

pub struct Proc {
    stdin: tokio::sync::Mutex<tokio::process::ChildStdin>,
    waiting: Mutex<HashMap<String, Waiter>>,
    next: AtomicU64,
    alive: AtomicBool,
    /// 是看看结束的（不是自己退出、崩溃）
    killed: AtomicBool,
    exited: tokio::sync::Notify,
    pub pid: Option<u32>,
    pub started_at: std::time::Instant,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 怎么起 claude
pub struct Spawn {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub profile_env: Option<crate::model::LaunchEnv>,
    pub path: Option<std::ffi::OsString>,
}

impl Proc {
    /// 起进程，开始收发。收到的消息和退出都发到 `tx`。
    pub fn spawn(s: Spawn, tx: mpsc::UnboundedSender<Incoming>) -> Result<Arc<Self>, LocalError> {
        let mut cmd = command(&s.program);
        cmd.args(&s.args).current_dir(&s.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if let Some(p) = &s.path {
            cmd.env("PATH", p);
        }
        // 和 tmux 里起的一样：保证 UTF-8，去掉外层 tmux、外层 Claude Code 的标记（客户端是在 Claude Code 里重启的时候
        // 会带着 CLAUDE_CODE_CHILD_SESSION，claude 就不存对话记录了）
        crate::instances::apply_env(&mut cmd);
        // 终端里的标识不传进去（hook 会把它当成 TUI 会话）
        cmd.env_remove(super::hooks::INSTANCE_ENV);
        cmd.env_remove("CLAUDE_AGENT_SDK_CLIENT_APP");
        for (k, v) in &s.env {
            cmd.env(k, v);
        }
        if let Some(e) = &s.profile_env {
            e.apply(&mut cmd)?;
        }
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|e| LocalError::new("CLAUDE_SDK_START").with("detail", format!("{}: {e}", s.program.display())))?;
        let pid = child.id();
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let me = Arc::new(Proc { stdin: tokio::sync::Mutex::new(stdin), waiting: Mutex::new(HashMap::new()), next: AtomicU64::new(1), alive: AtomicBool::new(true), killed: AtomicBool::new(false), exited: Default::default(), pid, started_at: std::time::Instant::now() });
        let tail: Arc<Mutex<std::collections::VecDeque<String>>> = Arc::default();
        {
            let tail = tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!(target: "claude_sdk", "stderr: {l}");
                    let mut t = lock(&tail);
                    t.push_back(l);
                    while t.len() > STDERR_KEEP {
                        t.pop_front();
                    }
                }
            });
        }
        let weak = Arc::downgrade(&me);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                // 一行可能很大（整份工具结果、图片），按字节读，不限长度
                match lines.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
                    let s = String::from_utf8_lossy(&buf);
                    if !s.trim().is_empty() {
                        tracing::debug!(target: "claude_sdk", "不是 JSON 的输出：{}", s.chars().take(300).collect::<String>());
                    }
                    continue;
                };
                if v["type"] == "control_response" {
                    if let Some(p) = weak.upgrade() {
                        p.resolve(&v["response"]);
                    }
                    continue;
                }
                if tx.send(Incoming::Message(v)).is_err() {
                    break;
                }
            }
            let status = tokio::time::timeout(Duration::from_secs(5), child.wait()).await.ok().and_then(Result::ok);
            let code = status.and_then(|s| s.code());
            if let Some(p) = weak.upgrade() {
                if status.is_some() {
                    p.exited.notify_one();
                }
                p.alive.store(false, Ordering::SeqCst);
                for (_, w) in lock(&p.waiting).drain() {
                    let _ = w.send(Err("claude exited".into()));
                }
            }
            // 等 stderr 读完最后几行
            tokio::time::sleep(Duration::from_millis(100)).await;
            let stderr = lock(&tail).iter().cloned().collect::<Vec<_>>().join("\n");
            let _ = tx.send(Incoming::Exited { code, stderr });
        });
        Ok(me)
    }

    // kill 只发信号。换号要改写记录时，需要等 Claude 真正退出、写完最后几行。
    pub(super) async fn wait_for_exit(&self) -> bool {
        tokio::time::timeout(Duration::from_secs(5), self.exited.notified()).await.is_ok()
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    fn resolve(&self, r: &Value) {
        let Some(id) = r["request_id"].as_str() else { return };
        let Some(w) = lock(&self.waiting).remove(id) else { return };
        let out = if r["subtype"] == "success" { Ok(r["response"].clone()) } else { Err(r["error"].as_str().unwrap_or("error").to_string()) };
        let _ = w.send(out);
    }

    async fn write(&self, v: &Value) -> Result<(), LocalError> {
        self.write_checked(v, || Ok(())).await
    }

    async fn write_checked(&self, v: &Value, before_write: impl FnOnce() -> Result<(), LocalError>) -> Result<(), LocalError> {
        if !self.alive() {
            return Err(LocalError::new("CHAT_NOT_RUNNING"));
        }
        let mut line = serde_json::to_vec(v).map_err(|e| LocalError::from(anyhow::anyhow!(e)))?;
        line.push(b'\n');
        let mut w = self.stdin.lock().await;
        // A queued interrupt must not overtake a newer user turn. No other
        // user message can enter this pipe between the guard and the write.
        before_write()?;
        w.write_all(&line).await.map_err(|_| LocalError::new("CHAT_NOT_RUNNING"))?;
        w.flush().await.map_err(|_| LocalError::new("CHAT_NOT_RUNNING"))
    }

    /// 控制请求，等答复（`response` 字段）
    pub async fn request(&self, subtype: &str, body: Value) -> Result<Value, LocalError> {
        self.request_within(subtype, body, CALL_TIMEOUT).await
    }

    /// 同上，自己定最多等多久（顺带问一句 `side_question` 要调模型，CLI 自己最多给 10 分钟）
    pub async fn request_within(&self, subtype: &str, body: Value, wait: Duration) -> Result<Value, LocalError> {
        self.request_checked(subtype, body, wait, || Ok(())).await
    }

    pub(super) async fn request_checked(&self, subtype: &str, mut body: Value, wait: Duration, before_write: impl FnOnce() -> Result<(), LocalError>) -> Result<Value, LocalError> {
        let id = format!("ll_{}", self.next.fetch_add(1, Ordering::Relaxed));
        body["subtype"] = json!(subtype);
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting).insert(id.clone(), tx);
        if let Err(e) = self.write_checked(&json!({ "type": "control_request", "request_id": id, "request": body }), before_write).await {
            lock(&self.waiting).remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(wait, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(LocalError::new("CLAUDE_SDK_ERROR").with("detail", e)),
            Ok(Err(_)) => Err(LocalError::new("CHAT_NOT_RUNNING")),
            Err(_) => {
                lock(&self.waiting).remove(&id);
                Err(LocalError::new("CLAUDE_SDK_TIMEOUT").with("detail", subtype.to_string()))
            }
        }
    }

    /// 答复 claude 发来的控制请求
    pub async fn respond(&self, request_id: &str, response: Value) -> Result<(), LocalError> {
        self.write(&json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": response } })).await
    }

    pub async fn respond_error(&self, request_id: &str, error: &str) -> Result<(), LocalError> {
        self.write(&json!({ "type": "control_response", "response": { "subtype": "error", "request_id": request_id, "error": error } })).await
    }

    /// 发一条用户消息（`content` 是字符串或内容块数组）。这一轮还在跑时 claude 先排着，做完这一步再并进去。
    pub async fn send_user(&self, content: Value) -> Result<(), LocalError> {
        self.send_user_typed(content, false).await
    }

    /// 同上；`ultrathink`：用户在输入框里手打了 ultrathink（`ultrathink_typed`，claude 这一轮按 xhigh 想，跟 TUI 里一样）。
    /// 只在最近一次 init 带了 `ultrathink_typed_raises: true` 时用。
    pub async fn send_user_typed(&self, content: Value, ultrathink: bool) -> Result<(), LocalError> {
        self.send_user_checked(content, ultrathink, || Ok(())).await.map(|_| ())
    }

    pub(super) async fn send_user_checked(&self, content: Value, ultrathink: bool, before_write: impl FnOnce() -> Result<(), LocalError>) -> Result<String, LocalError> {
        let uuid = uuid_v4();
        let mut m = json!({ "type": "user", "message": { "role": "user", "content": content }, "parent_tool_use_id": null, "session_id": "", "uuid": uuid });
        if ultrathink {
            m["ultrathink_typed"] = json!(true);
        }
        self.write_checked(&m, before_write).await?;
        Ok(uuid)
    }

    /// `now`：TUI 的“立即发送”（`priority: "now"`）——这一步一结束就停下这一轮、先回答这条，没做完的事不再接着做。
    /// 配合 `background_tasks`（先把前台命令、子代理转到后台）就跟终端里按立即发送一样：不用等命令跑完。
    /// 带 uuid：claude 只在有 uuid 时能把它当成可以抢先的那条（turn_preempted 的 preempted_by_uuid）
    /// 带 uuid、返回它：立即发送时用它点名（`interrupt { send_now, message_uuid }`，见 `Chat::sdk_send_now`）
    pub async fn send_user_with(&self, content: Value, ultrathink: bool, now: bool) -> Result<String, LocalError> {
        let uuid = uuid_v4();
        let mut m = json!({ "type": "user", "message": { "role": "user", "content": content }, "parent_tool_use_id": null, "session_id": "", "uuid": uuid });
        if ultrathink {
            m["ultrathink_typed"] = json!(true);
        }
        if now {
            m["priority"] = json!("now");
        }
        self.write(&m).await?;
        Ok(uuid)
    }

    /// 只记进对话、不让 claude 回答（`shouldQuery: false`，下一条要回答的消息带着它一起发给模型）：
    /// 命令模式（`!`）的命令和输出，和终端里一样是 `<bash-input>`、`<bash-stdout>` 两条
    pub async fn send_append(&self, content: Value) -> Result<String, LocalError> {
        let uuid = uuid_v4();
        self.write(&json!({ "type": "user", "message": { "role": "user", "content": content }, "parent_tool_use_id": null, "session_id": "", "shouldQuery": false, "uuid": uuid })).await?;
        Ok(uuid)
    }

    /// 结束进程（连同它起的命令：单独一个进程组）
    pub fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.killed.store(true, Ordering::SeqCst);
        let Some(pid) = self.pid else { return };
        #[cfg(unix)]
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            use sysinfo::{Pid, ProcessesToUpdate, System};
            let mut sys = System::new();
            let p = Pid::from_u32(pid);
            sys.refresh_processes(ProcessesToUpdate::Some(&[p]), true);
            if let Some(proc_) = sys.process(p) {
                proc_.kill();
            }
        }
    }
}

/// Identify the integration without overriding the CLI's own entrypoint.
pub fn identity_env(_store: &crate::store::Store) -> Vec<(String, String)> {
    vec![("CLAUDE_AGENT_SDK_CLIENT_APP".into(), format!("looklook/{}", env!("CARGO_PKG_VERSION")))]
}

/// 同上，直接设到命令上（先去掉外层带进来的入口名与客户端标识）
pub fn apply_identity(cmd: &mut tokio::process::Command, store: &crate::store::Store) {
    cmd.env_remove("CLAUDE_CODE_ENTRYPOINT");
    cmd.env_remove("CLAUDE_AGENT_SDK_CLIENT_APP");
    for (k, v) in identity_env(store) {
        cmd.env(k, v);
    }
}

/// Windows 上 npm 装的是 `claude.cmd`：要经 cmd 运行
pub(crate) fn command(program: &std::path::Path) -> tokio::process::Command {
    let ext = program.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if cfg!(windows) && matches!(ext.as_deref(), Some("cmd" | "bat")) {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(program);
        return c;
    }
    tokio::process::Command::new(program)
}

/// 用哪个 `claude`：客户端 PATH 里的，没有时在用户 shell 的 PATH 里找，再没有就用常见的安装位置
/// （`~/.local/bin/claude`、Claude 桌面版自带的，见 [`crate::agents::claude_fallback`]）。
pub async fn program(shell: &str) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd", "claude.bat"] } else { &["claude"] };
    let find = |path: &std::ffi::OsStr| std::env::split_paths(path).flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file());
    if let Some(p) = std::env::var_os("PATH").and_then(|path| find(&path)) {
        return Some(p);
    }
    if let Some(p) = super::codex_app::user_path(shell).await.and_then(|path| find(path.as_ref())) {
        return Some(p);
    }
    crate::agents::claude_fallback().map(PathBuf::from)
}

/// 注册给 claude 的 hook（`initialize` 的 `hooks`）：事件名就是 callback id，答复时按事件名转给对话核心
/// （和终端里 `looklook hook` 转发的是同一种输入，见 `Chat::hook`）。审批不用 hook，走 `can_use_tool`。
pub const HOOK_EVENTS: &[&str] = &["SessionStart", "SessionEnd", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "Stop", "StopFailure", "SubagentStart", "SubagentStop", "PreCompact", "PostCompact"];

pub fn hooks_payload() -> Value {
    let mut m = serde_json::Map::new();
    for e in HOOK_EVENTS {
        // 看看答不上来（出错、退出）时照常运行，不挡住 claude
        m.insert((*e).to_string(), json!([{ "hookCallbackIds": [format!("ll:{e}")], "onFailure": "continue" }]));
    }
    Value::Object(m)
}

/// 用户消息的内容：有图片时是内容块数组（图片按 base64 内嵌），否则就是文字
pub fn user_content(text: &str, images: &[String]) -> Result<Value, LocalError> {
    use base64::Engine;
    if images.is_empty() {
        return Ok(json!(text));
    }
    let mut blocks = vec![];
    for p in images {
        let path = std::path::Path::new(p);
        let media = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            _ => return Err(LocalError::invalid("images", "invalid")),
        };
        let bytes = std::fs::read(path).map_err(|_| LocalError::invalid("images", "not_found"))?;
        blocks.push(json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": base64::engine::general_purpose::STANDARD.encode(bytes) } }));
    }
    if !text.is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    Ok(Value::Array(blocks))
}

/// 在各个账号的 `projects/` 下找会话的记录文件（接着以前的对话时，还没收到 hook 之前就能显示历史）
pub fn find_transcript(config_dirs: &[PathBuf], session: &str) -> Option<PathBuf> {
    if !crate::history::valid_id(session) {
        return None;
    }
    let name = format!("{session}.jsonl");
    for dir in config_dirs {
        let Ok(rd) = std::fs::read_dir(dir.join("projects")) else { continue };
        for e in rd.flatten() {
            let p = e.path().join(&name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stop_waiting_for_sdk_stdin_cannot_interrupt_the_next_turn() {
        use crate::chat::{Binding, Chat, Phase};
        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::discover(Some(home.path().into())).unwrap();
        let store = Arc::new(crate::store::Store::memory().unwrap());
        let instances = crate::instances::Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("sdk-turn-test".into()), workdir: Some(home.path().display().to_string()),
            launch: Some("claude".into()), chat_ui: Some(true), ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store, paths, instances);
        let inst = chat.inst(&id);
        inst.sdk.store(true, Ordering::Relaxed);
        // cat echoes the actual NDJSON on the CLI pipe; no account or API.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let proc = Proc::spawn(Spawn {
            program: "/bin/cat".into(), args: vec![], cwd: home.path().into(), env: vec![], profile_env: None, path: None,
        }, tx).unwrap();
        let key = {
            let mut st = lock(&inst.st);
            st.sdk.proc = Some(proc.clone());
            st.binding = Some(Binding { session_id: "one".into(), transcript_path: Default::default() });
            Chat::set_phase(&inst, &mut st, Phase::Running, None);
            Chat::stop_target(&inst, &st).unwrap()
        };
        let pipe = proc.stdin.lock().await;
        let mut pending = Box::pin(chat.interrupt_turn(&id, Some(&key)));
        tokio::select! {
            biased;
            r = &mut pending => panic!("stop should wait for stdin: {r:?}"),
            _ = std::future::ready(()) => {}
        }
        {
            let mut st = lock(&inst.st);
            assert_eq!(st.stop.requested_key.as_deref(), Some(key.as_str()));
            Chat::set_phase(&inst, &mut st, Phase::Idle, None);
            Chat::set_phase(&inst, &mut st, Phase::Running, None);
        }
        drop(pipe);
        assert_eq!(pending.await.unwrap_err().code, "CHAT_BUSY");
        assert!(lock(&proc.waiting).is_empty());
        // If the first write was an interrupt, cat would echo it first.
        proc.send_user(json!("next")).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        assert!(matches!(first, Incoming::Message(ref m) if m["type"] == "user"), "{first:?}");
        proc.kill();
        assert!(proc.wait_for_exit().await);
    }

    // Real HTTP and SDK NDJSON pipes, without contacting a provider or starting Claude.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn translator_guards_background_and_prepared_sdk_writes() {
        use crate::chat::{Binding, Chat};
        use axum::{routing::post, Json, Router};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let (calls, mut requests) = mpsc::unbounded_channel();
        let router = Router::new().route("/responses", post(move |Json(body): Json<Value>| async move {
            let input = body["input"][0]["content"][0]["text"].as_str().unwrap();
            calls.send(input.to_owned()).unwrap();
            let output = if input.contains("故障") { "!unexpected" } else { "Change to <<LL_PH_0>>" };
            Json(json!({"output_text": output}))
        }));
        let mock = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::discover(Some(home.path().into())).unwrap();
        let store = Arc::new(crate::store::Store::memory().unwrap());
        let instances = crate::instances::Instances::new(store.clone(), paths.clone());
        let id = instances.create(crate::instances::Input {
            name: Some("translation".into()), workdir: Some(home.path().display().to_string()),
            launch: Some("claude".into()), chat_ui: Some(true), ..Default::default()
        }).await.unwrap().row.id;
        let chat = Chat::new(store, paths, instances);
        chat.translator.save_config(crate::translator::TranslatorConfig {
            enabled: true, base_url, auth_mode: "api_key".into(), target_lang_mode: "manual".into(),
            ..Default::default()
        }, Some("local-test")).unwrap();
        let inst = chat.inst(&id);
        inst.sdk.store(true, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let proc = Proc::spawn(Spawn {
            program: "/bin/cat".into(), args: vec![], cwd: home.path().into(), env: vec![], profile_env: None, path: None,
        }, tx).unwrap();
        {
            let mut st = lock(&inst.st);
            st.sdk.proc = Some(proc.clone());
            st.binding = Some(Binding { session_id: "native".into(), transcript_path: Default::default() });
        }
        let original = "把按钮改为“立即体验”";
        let receipt = chat.input(&id, original, &[]).await.unwrap();
        let masked = requests.try_recv().unwrap();
        assert!(masked.contains("<<LL_PH_0>>") && !masked.contains("立即体验"));
        let Incoming::Message(line) = rx.recv().await.unwrap() else { panic!() };
        assert_eq!(line["uuid"], receipt["translation"]["msg_uuid"]);
        assert_eq!(line["message"]["content"], "Change to “立即体验”");
        assert_eq!(chat.translator.session_state(&id, false).inputs[line["uuid"].as_str().unwrap()].orig_text, original);
        assert_eq!(chat.input(&id, "故障", &[]).await.unwrap_err().code, "TRANSLATOR_FAILED");
        assert_eq!(requests.try_recv().unwrap(), "故障");
        let bypass = chat.translator.translate_outbound(&id, original, true, "user input").await.unwrap();
        for _ in 0..2 {
            chat.submit_prepared(&id, original, &[], false, false, Some("same"), None, Some(&bypass)).await.unwrap();
        }
        let Incoming::Message(line) = rx.recv().await.unwrap() else { panic!() };
        assert_eq!(line["message"]["content"], original);
        assert!(requests.try_recv().is_err());
        assert!(tokio::time::timeout(Duration::from_millis(100), rx.recv()).await.is_err());
        proc.kill();
        mock.abort();
    }

    #[test]
    fn identity_default_keeps_sdk_entrypoint() {
        let vars = identity_env(&crate::store::Store::memory().unwrap());
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].0, "CLAUDE_AGENT_SDK_CLIENT_APP");
        assert!(vars[0].1.starts_with("looklook/"));
    }

    #[test]
    fn hooks_cover_events() {
        let h = hooks_payload();
        assert_eq!(h["Stop"][0]["hookCallbackIds"][0], "ll:Stop");
        assert_eq!(h["PreToolUse"][0]["onFailure"], "continue");
        assert!(h.get("PermissionRequest").is_none(), "审批走 can_use_tool");
    }

    #[test]
    fn content_plain_and_images() {
        assert_eq!(user_content("hi", &[]).unwrap(), json!("hi"));
        let dir = std::env::temp_dir().join(format!("ll-sdk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a.png");
        std::fs::write(&png, b"\x89PNG").unwrap();
        let v = user_content("look", &[png.display().to_string()]).unwrap();
        assert_eq!(v[0]["source"]["media_type"], "image/png");
        assert_eq!(v[1]["text"], "look");
        assert!(user_content("x", &[dir.join("a.txt").display().to_string()]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_transcripts() {
        let dir = std::env::temp_dir().join(format!("ll-sdk-tr-{}", std::process::id()));
        let proj = dir.join("projects").join("-w-app");
        std::fs::create_dir_all(&proj).unwrap();
        let id = "0f2e1837-1c82-4ae3-9dfa-557e9928f9dc";
        std::fs::write(proj.join(format!("{id}.jsonl")), "").unwrap();
        assert_eq!(find_transcript(&[dir.clone()], id), Some(proj.join(format!("{id}.jsonl"))));
        assert_eq!(find_transcript(&[dir.clone()], "../etc"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 随机 uuid（v4 格式），给 claude 认消息用
pub(crate) fn uuid_v4() -> String {
    let b: [u8; 16] = rand::random();
    let h = |r: std::ops::Range<usize>| b[r].iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-4{}-{:x}{}-{}", h(0..4), h(4..6), &h(6..8)[1..], 8 | (b[8] & 3), &h(8..10)[1..], h(10..16))
}

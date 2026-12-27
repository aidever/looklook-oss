//! 云端团队空间极薄适配层（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md 下半篇 §4）。
//!
//! 协作真源全部在 `looklook-server`（PostgreSQL + S3），本模块严禁在客户端 SQLite 镜像云端表，只做三件极薄的事：
//! 1. **同源代理 `/api/cloud/{*rest}`**：用设备 Ed25519 签名转发 REST 至 `/api/client/v1/cloud/{*rest}`，
//!    页面订阅也走成员接口。执行节点专用的 `/stream` 由后台订阅，不转发给页面；
//!    硬拦截任何来自 `shared_pcs`（`x-` 共享电脑）的访客；
//! 2. **MCP 云端工具透传**：给 `gateway/mcp.rs` 提供 `task_*` / `team_memory_*` / `ask_human` 极薄转发，离线单机时优雅返回提示；
//! 3. **任务派发 `POST /api/cloud/dispatch` 与 `running_runs` 上报**：接收 `RunDispatch`，在共享云机上用 `TeamContainerSpec`
//!    拉起隔离容器，在独享机上按 `~/.local/share/looklook/worktrees/<org>/<team>/<run>` 启动独立工作区，并实时同步运行中的 run 列表给心跳。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use looklook_protocol::org::{NodeAccessMode, NodeIsolationMode, RunDispatch, ACTOR_CAP_HEADER};
use looklook_protocol::TEAM_HEADER;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::account::Account;
use crate::actor::{Actor, Perm};
use crate::docker::TeamContainerSpec;
use crate::error::LocalError;
use crate::gateway::App;
use crate::instances::Input;
use crate::paths::Paths;

const MAX_PROXY_BODY: usize = 32 * 1024 * 1024;
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
const DISPATCH_BACKOFF_MIN: Duration = Duration::from_secs(2);
const DISPATCH_BACKOFF_MAX: Duration = Duration::from_secs(30);
const DISPATCH_HEALTHY_AFTER: Duration = Duration::from_secs(10);
const EMPTY_ORG_RECHECK: Duration = Duration::from_secs(300);
const RUN_POLL_INTERVAL: Duration = Duration::from_secs(2);
const PROTECTED_LLM_ENV: [&str; 4] = ["ANTHROPIC_BASE_URL", "OPENAI_BASE_URL", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"];
const OFFLINE_MSG: &str = "需登录云端空间（当前为离线单机模式，云端团队协作工具不可用）";

/// 当前节点上正在运行的云端任务执行句柄。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveRun {
    pub run_id: String,
    pub org_id: String,
    pub team_id: String,
    pub project_id: String,
    pub instance_id: String,
    pub workspace: String,
    pub started_at: i64,
}

/// 内存追踪当前节点正在运行的云端任务（不落协作表，进程重启后由心跳与容器标签自动对账）。
#[derive(Default)]
pub struct CloudSpace {
    runs: Mutex<HashMap<String, ActiveRun>>,
}

impl CloudSpace {
    pub fn has_run(&self, run_id: &str) -> bool {
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).contains_key(run_id)
    }

    /// 原子登记待启动任务：同一 `run_id` 已存在时返回 `false`，避免补拉与 SSE 并发重复拉起。
    pub fn claim_run(&self, account: &Account, run: ActiveRun) -> bool {
        let ids = {
            let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            if map.contains_key(&run.run_id) {
                return false;
            }
            map.insert(run.run_id.clone(), run);
            let mut v: Vec<String> = map.keys().cloned().collect();
            v.sort();
            v
        };
        account.set_running_runs(ids);
        true
    }

    pub fn register_run(&self, account: &Account, run: ActiveRun) {
        let ids = {
            let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(run.run_id.clone(), run);
            let mut v: Vec<String> = map.keys().cloned().collect();
            v.sort();
            v
        };
        account.set_running_runs(ids);
    }

    pub fn finish_run(&self, account: &Account, run_id: &str) {
        let ids = {
            let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(run_id);
            let mut v: Vec<String> = map.keys().cloned().collect();
            v.sort();
            v
        };
        account.set_running_runs(ids);
    }

    pub fn finish_by_instance(&self, account: &Account, instance_id: &str) {
        let ids = {
            let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, r| r.instance_id != instance_id);
            let mut v: Vec<String> = map.keys().cloned().collect();
            v.sort();
            v
        };
        account.set_running_runs(ids);
    }

    /// 查某会话对应的云端任务所属团队（AI 会话调 MCP 工具时可自动带上团队头）。
    pub fn team_for_instance(&self, instance_id: &str) -> Option<String> {
        let map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        map.values().find(|r| r.instance_id == instance_id && !r.team_id.is_empty()).map(|r| r.team_id.clone())
    }

    pub fn running_runs(&self) -> Vec<String> {
        let mut v: Vec<String> = self.runs.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        v.sort();
        v
    }
}

/// 独享机运行组织/团队任务时的隔离 worktree 目录：`~/.local/share/looklook/worktrees/<org>/<team>/<run>`。
pub fn exclusive_worktree_dir(paths: &Paths, org_id: &str, team_id: &str, run_id: &str) -> Result<PathBuf, LocalError> {
    for (field, seg) in [("org_id", org_id), ("team_id", team_id), ("run_id", run_id)] {
        if !safe_seg(seg) {
            return Err(LocalError::invalid(field, "invalid"));
        }
    }
    Ok(paths.home.join("worktrees").join(org_id).join(team_id).join(run_id))
}

fn safe_seg(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// 拒绝来自 `shared_pcs`（`x-` 共享电脑）的访客进入云端或平台接口。
pub fn reject_if_shared_pc(headers: &HeaderMap) -> Option<Response> {
    let has_shared_hdr = headers.contains_key(crate::shared_pcs::SHARED_HEADER);
    let dev_is_shared = headers
        .get(looklook_protocol::DEVICE_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(crate::shared_pcs::is_shared);
    if has_shared_hdr || dev_is_shared {
        let mut e = LocalError::new("SHARED_PC_DENIED");
        e.status = StatusCode::FORBIDDEN;
        return Some(e.into_response());
    }
    None
}

// The background dispatcher authenticates separately and consumes /stream
// and pending-runs itself. A browser may only subscribe to invalidations.
fn browser_cloud_path(rest: &str) -> Option<String> {
    let path = rest.trim_start_matches('/');
    if path.is_empty() || path.contains(['?', '#', '\\', '%'])
        || path.split('/').any(|s| matches!(s, ".." | "." | "pending-runs"))
        || path.split('/').next() == Some("stream")
    {
        return None;
    }
    if let Some(org) = path.strip_prefix("orgs/").and_then(|p| p.strip_suffix("/events")) {
        return Some(format!("/cloud/orgs/{org}/changes"));
    }
    Some(format!("/cloud/{path}"))
}

/// 同源代理 `/api/cloud/{*rest}`，按已验签的成员身份转发，禁止共享电脑访客访问。
pub async fn proxy(State(app): State<App>, Path(rest): Path<String>, req: Request) -> Response {
    if let Some(resp) = reject_if_shared_pc(req.headers()) {
        return resp;
    }
    if app.account.session().is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "CLOUD_LOGIN_REQUIRED", "message": OFFLINE_MSG })),
        )
            .into_response();
    }
    let method = req.method().as_str().to_string();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let Some(path) = browser_cloud_path(&rest) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let upstream_path = format!("{path}{query}");
    let is_stream = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));

    let mut forward_headers = Vec::new();
    for name in [
        header::CONTENT_TYPE.as_str(),
        header::ACCEPT.as_str(),
        "last-event-id",
        ACTOR_CAP_HEADER,
        TEAM_HEADER,
    ] {
        if let Some(val) = req.headers().get(name).and_then(|v| v.to_str().ok()) {
            forward_headers.push((name.to_string(), val.to_string()));
        }
    }

    let body = if matches!(method.as_str(), "GET" | "HEAD") {
        None
    } else {
        match axum::body::to_bytes(req.into_body(), MAX_PROXY_BODY).await {
            Ok(b) if b.is_empty() => None,
            Ok(b) => Some(b.to_vec()),
            Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        }
    };

    let resp = match app.account.cloud_proxy(&method, &upstream_path, &forward_headers, body, is_stream).await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "CLOUD_PROXY_FAILED", "message": e.to_string() })),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let sse = is_stream || content_type.as_deref().is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));

    let mut out = Response::builder().status(status);
    if let Some(ct) = content_type {
        out = out.header(header::CONTENT_TYPE, ct);
    } else if sse {
        out = out.header(header::CONTENT_TYPE, "text/event-stream");
    }
    if sse {
        out = out
            .header(header::CACHE_CONTROL, "no-cache, no-transform")
            .header(HeaderName::from_static("x-accel-buffering"), HeaderValue::from_static("no"));
    } else {
        out = out.header(header::CACHE_CONTROL, "no-store");
    }
    let stream = resp.bytes_stream();
    out.body(Body::from_stream(stream)).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

struct LaunchedRun {
    instance_id: String,
    workspace: String,
    isolation_mode: NodeIsolationMode,
}

fn valid_env_key(k: &str) -> bool {
    let b = k.as_bytes();
    !b.is_empty() && b.len() <= 128 && (b[0].is_ascii_alphabetic() || b[0] == b'_') && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// 独享机运行派发任务时，如果带了短期 `llm_base_url` / `llm_token`，拼出安全注入环境变量的 POSIX 命令。
/// 禁止外部 `env` 覆盖由服务端下发的 4 个 LLM 代理/令牌变量；`exec` 让终端退出码直接等于子进程退出码。
fn build_native_env_command(req: &RunDispatch, ws: &std::path::Path, launch: &str, exit_on_done: bool) -> Option<String> {
    let q = |s: &str| crate::shells::quote_arg(s, crate::shells::Family::Posix);
    let mut env_parts = Vec::new();
    if let Some(base) = req.llm_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        env_parts.push(q(&format!("ANTHROPIC_BASE_URL={base}")));
        env_parts.push(q(&format!("OPENAI_BASE_URL={base}")));
    }
    if let Some(tok) = req.llm_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        env_parts.push(q(&format!("ANTHROPIC_API_KEY={tok}")));
        env_parts.push(q(&format!("OPENAI_API_KEY={tok}")));
    }
    for (k, v) in &req.env {
        if PROTECTED_LLM_ENV.contains(&k.as_str()) || !valid_env_key(k) {
            continue;
        }
        env_parts.push(q(&format!("{k}={v}")));
    }
    let mut cmd = if exit_on_done { "exec env ".to_string() } else { "env ".to_string() };
    cmd.push_str(&env_parts.join(" "));
    cmd.push(' ');
    cmd.push_str(&q(launch));
    let prompt = req.prompt.trim();
    if !prompt.is_empty() {
        let prompt_arg = if launch == "agy" { format!(" -i {}", q(prompt)) } else { format!(" {}", q(prompt)) };
        if !prompt_arg.contains('\n') && cmd.len() + prompt_arg.len() <= 2000 {
            cmd.push_str(&prompt_arg);
        } else {
            let prompt_file = ws.join(".looklook-prompt.txt");
            if crate::util::write_private(&prompt_file, prompt.as_bytes()).is_ok() {
                let p_q = q(&prompt_file.display().to_string());
                let sub = if launch == "agy" { format!(" -i \"$(cat {p_q})\"") } else { format!(" \"$(cat {p_q})\"") };
                if cmd.len() + sub.len() <= 2000 {
                    cmd.push_str(&sub);
                }
            }
        }
    }
    (cmd.len() <= 2000 && !cmd.contains('\n')).then_some(cmd)
}

// The terminal records its launch command. For a confirmed machine job
// keep the prompt and short-lived credentials out of that record. This file
// lives outside the container mounts and is unlinked as the shell reads it.
#[cfg(unix)]
fn worker_command(spec: &TeamContainerSpec, docker: &str, path: &std::path::Path) -> Result<String, LocalError> {
    let launch = spec.run_command_line(docker, crate::shells::Family::Posix)?;
    let script = format!("set -e\nrm -f -- \"$0\"\nexec {launch}\n");
    crate::util::write_private(path, script.as_bytes()).map_err(|_| LocalError::new("WORKSPACE_FAILED"))?;
    Ok(format!("exec /bin/sh {}", crate::shells::quote_arg(&path.to_string_lossy(), crate::shells::Family::Posix)))
}

#[cfg(windows)]
fn worker_command(spec: &TeamContainerSpec, docker: &str, path: &std::path::Path) -> Result<String, LocalError> {
    let launch = spec.run_command_line(docker, crate::shells::Family::Pwsh)?;
    let script = format!("\u{feff}$ErrorActionPreference='Stop'\nRemove-Item -LiteralPath $PSCommandPath\n{launch}\nexit $LASTEXITCODE\n");
    let shell = crate::shells::resolve("", &crate::shells::login_shell()).map_err(|_| LocalError::new("WORKSPACE_FAILED"))?;
    let file = path.to_string_lossy();
    if file.contains(['\n', '\r', '%', '!', '"']) {
        return Err(LocalError::new("WORKSPACE_FAILED"));
    }
    let file = crate::shells::quote_arg(&file, shell.family);
    let command = match shell.family {
        crate::shells::Family::Pwsh => format!("& {file}; exit $LASTEXITCODE"),
        crate::shells::Family::Cmd => format!("powershell.exe -NoProfile -File {file} & exit"),
        crate::shells::Family::Posix => format!("exec powershell.exe -NoProfile -File {file}"),
        _ => return Err(LocalError::new("WORKSPACE_FAILED")),
    };
    crate::util::write_private(path, script.as_bytes()).map_err(|_| LocalError::new("WORKSPACE_FAILED"))?;
    Ok(command)
}

/// 统一在本地拉起派发任务（HTTP `/api/cloud/dispatch` 与后台 SSE 监听共用）。
async fn launch_run_dispatch(app: &App, req: &RunDispatch, actor_user_id: &str, worker: Option<&crate::account::Session>) -> Result<LaunchedRun, LocalError> {
    let session = app.account.session();
    if let Some(expected) = worker {
        if !session.as_ref().is_some_and(|s| same_dispatch_worker(s, expected)) {
            return Err(LocalError::new("INVALID_ACTOR_CAP"));
        }
    }
    let use_docker = session
        .as_ref()
        .is_some_and(|s| s.access_mode == NodeAccessMode::Shared || s.isolation_mode == NodeIsolationMode::Docker);

    let (workspace, isolation_mode, input) = if use_docker {
        let mut spec = TeamContainerSpec::new(&req.org_id, &req.team_id, &req.run_id, &req.run_id);
        spec.llm_base_url = req.llm_base_url.clone();
        spec.llm_token = req.llm_token.clone();
        spec.extra_env = req.env.clone();
        if worker.is_some() && !matches!(req.engine.as_str(), "claude" | "codex" | "agy") {
            return Err(LocalError::invalid("engine", "invalid"));
        }
        if !req.engine.trim().is_empty() {
            spec.command.push(req.engine.trim().to_string());
        }
        if worker.is_some() && !req.prompt.is_empty() {
            spec.command.push(if req.engine == "agy" { "-i" } else { "--" }.into());
            spec.command.push(req.prompt.clone());
        }
        let ws = spec.workspace_host_dir();
        let facet = spec.facet_host_dir();
        std::fs::create_dir_all(&ws).map_err(|e| LocalError::new("WORKSPACE_FAILED").with("detail", e.to_string()))?;
        std::fs::create_dir_all(&facet).map_err(|e| LocalError::new("WORKSPACE_FAILED").with("detail", e.to_string()))?;
        let docker_bin = crate::docker::binary().ok_or_else(|| LocalError::new("DOCKER_NOT_FOUND"))?;
        let cmd = if worker.is_some() {
            let suffix = if cfg!(windows) { "ps1" } else { "sh" };
            let script = app.paths.home.join("run").join(format!("dispatch-{}.{suffix}", crate::util::random_id(20)));
            let cmd = worker_command(&spec, &docker_bin, &script)?;
            // Covers a failed terminal launch where the shell never ran.
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(90)).await;
                let _ = tokio::fs::remove_file(script).await;
            });
            cmd
        } else {
            spec.run_command_line(&docker_bin, crate::shells::Family::Posix)?
        };
        let inp = Input {
            name: Some(format!("run-{}", req.run_id)),
            workdir: Some(ws.display().to_string()),
            launch: Some("custom".into()),
            command: Some(cmd),
            created_by: Some(actor_user_id.to_string()),
            task_id: req.task_id.clone(),
            ..Default::default()
        };
        (ws.display().to_string(), NodeIsolationMode::Docker, inp)
    } else {
        let ws = exclusive_worktree_dir(&app.paths, &req.org_id, &req.team_id, &req.run_id)?;
        std::fs::create_dir_all(&ws).map_err(|e| LocalError::new("WORKSPACE_FAILED").with("detail", e.to_string()))?;
        let launch = match req.engine.as_str() {
            "claude" | "codex" | "agy" => req.engine.clone(),
            _ => "claude".into(),
        };
        let has_llm_env = req.llm_base_url.as_deref().is_some_and(|s| !s.trim().is_empty())
            || req.llm_token.as_deref().is_some_and(|s| !s.trim().is_empty())
            || req.env.iter().any(|(k, _)| !PROTECTED_LLM_ENV.contains(&k.as_str()) && valid_env_key(k));
        let custom_cmd = if has_llm_env
            && cfg!(unix)
            && crate::shells::resolve("", &crate::shells::login_shell()).is_ok_and(|s| s.family == crate::shells::Family::Posix)
        {
            build_native_env_command(req, &ws, &launch, false)
        } else {
            None
        };
        let inp = if let Some(cmd) = custom_cmd {
            Input {
                name: Some(format!("run-{}", req.run_id)),
                workdir: Some(ws.display().to_string()),
                launch: Some("custom".into()),
                command: Some(cmd),
                created_by: Some(actor_user_id.to_string()),
                task_id: req.task_id.clone(),
                ..Default::default()
            }
        } else {
            Input {
                name: Some(format!("run-{}", req.run_id)),
                workdir: Some(ws.display().to_string()),
                launch: Some(launch),
                chat_ui: Some(true),
                prompt: Some(req.prompt.clone()).filter(|p| !p.trim().is_empty()),
                created_by: Some(actor_user_id.to_string()),
                task_id: req.task_id.clone(),
                ..Default::default()
            }
        };
        (ws.display().to_string(), NodeIsolationMode::Native, inp)
    };

    let view = crate::gateway::create_session(app, input, true).await?;
    let instance_id = view.row.id.clone();
    app.controllers.register(&instance_id, actor_user_id);
    Ok(LaunchedRun { instance_id, workspace, isolation_mode })
}

/// `POST /api/cloud/dispatch`：接收服务端 `RunDispatch` 在本节点拉起隔离执行会话。
/// 仅允许本机 Owner 或已验签 `ActorCap`/`OrgHost`（`role >= Member` 且 `org_id` 匹配）。
pub async fn dispatch(State(app): State<App>, actor: Actor, Json(req): Json<RunDispatch>) -> Result<Json<Value>, LocalError> {
    actor.require(Perm::WriteSession)?;
    if let Some(org) = actor.org_id() {
        if org != req.org_id {
            let mut e = LocalError::new("ORG_MISMATCH");
            e.status = StatusCode::FORBIDDEN;
            return Err(e);
        }
    }
    for (field, seg) in [("run_id", &req.run_id), ("org_id", &req.org_id), ("team_id", &req.team_id), ("project_id", &req.project_id)] {
        if !safe_seg(seg) {
            return Err(LocalError::invalid(field, "invalid"));
        }
    }
    if !app.cloud.claim_run(
        &app.account,
        ActiveRun {
            run_id: req.run_id.clone(),
            org_id: req.org_id.clone(),
            team_id: req.team_id.clone(),
            project_id: req.project_id.clone(),
            instance_id: String::new(),
            workspace: String::new(),
            started_at: crate::util::system_ms(),
        },
    ) {
        let existing = app.cloud.runs.lock().unwrap_or_else(|e| e.into_inner()).get(&req.run_id).cloned();
        return Ok(Json(json!({
            "ok": true,
            "deduplicated": true,
            "run_id": req.run_id,
            "instance_id": existing.as_ref().map(|r| r.instance_id.as_str()).unwrap_or(""),
            "workspace": existing.as_ref().map(|r| r.workspace.as_str()).unwrap_or(""),
        })));
    }
    let launched = match launch_run_dispatch(&app, &req, actor.user_id(), None).await {
        Ok(l) => l,
        Err(e) => {
            app.cloud.finish_run(&app.account, &req.run_id);
            return Err(e);
        }
    };
    app.cloud.register_run(
        &app.account,
        ActiveRun {
            run_id: req.run_id.clone(),
            org_id: req.org_id,
            team_id: req.team_id,
            project_id: req.project_id,
            instance_id: launched.instance_id.clone(),
            workspace: launched.workspace.clone(),
            started_at: crate::util::system_ms(),
        },
    );
    Ok(Json(json!({
        "ok": true,
        "run_id": req.run_id,
        "instance_id": launched.instance_id,
        "workspace": launched.workspace,
        "isolation_mode": launched.isolation_mode,
    })))
}

// ---------------- 后台任务派发监听（补拉 pending-runs + SSE run.dispatched） ----------------

/// 一条已解析的 SSE 事件帧。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SseFrame {
    pub id: Option<String>,
    pub event: String,
    pub data: String,
}

/// 零缓冲字节流 SSE 解析器：先按行缓存字节再转 UTF-8，避免多字节中文被 chunk 切碎。
#[derive(Default)]
pub(crate) struct SseParser {
    buf: Vec<u8>,
    cur_id: Option<String>,
    cur_event: Option<String>,
    cur_data: Vec<String>,
    dropping_line: bool,
}

impl SseParser {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        let mut out = Vec::new();
        for &b in chunk {
            if b == b'\n' {
                if self.dropping_line {
                    self.dropping_line = false;
                    self.buf.clear();
                    continue;
                }
                let line = std::mem::take(&mut self.buf);
                let line = line.strip_suffix(b"\r").unwrap_or(&line);
                if let Some(frame) = self.feed_line(&String::from_utf8_lossy(line)) {
                    out.push(frame);
                }
            } else if !self.dropping_line {
                if self.buf.len() >= MAX_SSE_LINE_BYTES {
                    self.dropping_line = true;
                    self.buf.clear();
                } else {
                    self.buf.push(b);
                }
            }
        }
        out
    }

    fn feed_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            if self.cur_event.is_none() && self.cur_data.is_empty() {
                self.cur_id = None;
                return None;
            }
            let frame = SseFrame {
                id: self.cur_id.take(),
                event: self.cur_event.take().unwrap_or_else(|| "message".into()),
                data: std::mem::take(&mut self.cur_data).join("\n"),
            };
            return Some(frame);
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, rest) = line.split_once(':').unwrap_or((line, ""));
        let val = rest.strip_prefix(' ').unwrap_or(rest);
        match field {
            "event" => self.cur_event = Some(val.to_string()),
            "data" => self.cur_data.push(val.to_string()),
            "id" if !val.contains('\0') => self.cur_id = Some(val.to_string()),
            _ => {}
        }
        None
    }
}

/// 服务端 `pending-runs` 或 SSE `run.dispatched` 事件里的派发信封。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DispatchEnvelope {
    pub device_public_id: Option<String>,
    pub status: Option<String>,
    pub task_public_id: Option<String>,
    pub claim_required: bool,
    pub dispatch: RunDispatch,
}

fn str_field(objs: &[&Value], keys: &[&str]) -> Option<String> {
    for obj in objs {
        for key in keys {
            if let Some(s) = obj.get(*key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn env_field(objs: &[&Value]) -> BTreeMap<String, String> {
    for obj in objs {
        if let Some(map) = obj.get("env").and_then(Value::as_object) {
            return map.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect();
        }
    }
    BTreeMap::new()
}

/// 解析一条派发 JSON（兼容扁平字段与嵌套 `dispatch` 对象）。
pub(crate) fn parse_dispatch_envelope(default_org: &str, v: &Value) -> Option<DispatchEnvelope> {
    if !v.is_object() {
        return None;
    }
    let nested = v.get("dispatch").filter(|x| x.is_object());
    let objs: Vec<&Value> = match nested {
        Some(n) => vec![v, n],
        None => vec![v],
    };
    // Heartbeats and the claim receipt use the public run ID. Older
    // services may only supply run_id and task_id.
    let run_id = str_field(&objs, &["run_pub", "run_id", "id"])?;
    let org_id = str_field(&objs, &["org_id"]).unwrap_or_else(|| default_org.to_string());
    let team_id = str_field(&objs, &["team_id"])?;
    let project_id = str_field(&objs, &["project_id"])?;
    let task_public_id = str_field(&objs, &["task_pub", "task_public_id", "task_id"]);
    let claim_required = match objs.iter().find_map(|obj| obj.get("claim_required")) {
        Some(v) => v.as_bool()?,
        None => false,
    };
    let device_public_id = str_field(&objs, &["device_public_id", "device_id"]);
    let status = str_field(&objs, &["status"]);
    let dispatch = RunDispatch {
        run_id,
        org_id,
        team_id,
        project_id,
        task_id: task_public_id.clone(),
        repo_url: str_field(&objs, &["repo_url"]),
        branch: str_field(&objs, &["branch"]),
        engine: str_field(&objs, &["engine"]).unwrap_or_default(),
        prompt: str_field(&objs, &["prompt"]).unwrap_or_default(),
        llm_base_url: str_field(&objs, &["llm_base_url"]),
        llm_token: str_field(&objs, &["llm_token"]),
        env: env_field(&objs),
    };
    Some(DispatchEnvelope { device_public_id, status, task_public_id, claim_required, dispatch })
}

/// 判断派发事件是否归本机执行：必须匹配 `device_public_id`、`status` 为 `queued`（若有）且路径段合法。
pub(crate) fn should_accept_dispatch(env: &DispatchEnvelope, my_device_id: &str) -> bool {
    // Earlier services broadcast a run without a confirmed input or a way
    // to claim it once. Do not infer an engine, run an empty task, or let a
    // replay start a second process. Explicit local launches use dispatch().
    if my_device_id.is_empty() || !env.claim_required
        || !env.task_public_id.as_deref().is_some_and(safe_seg)
        || env.dispatch.prompt.trim().is_empty()
        || !matches!(env.dispatch.engine.as_str(), "claude" | "codex" | "agy")
    {
        return false;
    }
    if env.device_public_id.as_deref() != Some(my_device_id) {
        return false;
    }
    if let Some(status) = env.status.as_deref() {
        if status != "queued" {
            return false;
        }
    }
    safe_seg(&env.dispatch.run_id)
        && safe_seg(&env.dispatch.org_id)
        && safe_seg(&env.dispatch.team_id)
        && safe_seg(&env.dispatch.project_id)
}

fn parse_org_ids(v: &Value) -> Vec<String> {
    let arr = v.get("items").and_then(Value::as_array).or_else(|| v.as_array());
    arr.map(|items| {
        items
            .iter()
            .filter_map(|it| it.get("id").and_then(Value::as_str).map(str::trim).filter(|s| safe_seg(s)).map(str::to_string))
            .collect()
    })
    .unwrap_or_default()
}

fn parse_pending_runs(org: &str, v: &Value) -> Vec<DispatchEnvelope> {
    let arr = v.get("items").and_then(Value::as_array).or_else(|| v.as_array());
    arr.map(|items| items.iter().filter_map(|it| parse_dispatch_envelope(org, it)).collect()).unwrap_or_default()
}

fn next_backoff(cur: Duration) -> Duration {
    (cur * 2).min(DISPATCH_BACKOFF_MAX)
}

fn run_patch_path(org_id: &str, task_pub: &str, run_pub: &str) -> Option<String> {
    if !safe_seg(org_id) || !safe_seg(task_pub) || !safe_seg(run_pub) {
        return None;
    }
    Some(format!("/cloud/orgs/{org_id}/tasks/{task_pub}/runs/{run_pub}"))
}

async fn patch_run_status(app: &App, org_id: &str, task_pub: Option<&str>, run_pub: &str, body: Value) -> bool {
    let Some(task) = task_pub.filter(|s| !s.is_empty()) else {
        tracing::warn!(org_id, run_id = run_pub, "派发任务缺少 task_id，跳过回写运行状态");
        return false;
    };
    let Some(path) = run_patch_path(org_id, task, run_pub) else {
        tracing::warn!(org_id, task, run_id = run_pub, "派发任务状态回写路径非法，已跳过");
        return false;
    };
    let raw = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return false,
    };
    let headers = [("accept".to_string(), "application/json".to_string()), ("content-type".to_string(), "application/json".to_string())];
    match app.account.cloud_proxy("PATCH", &path, &headers, Some(raw), false).await {
        Ok(resp) if !resp.status().is_success() => {
            tracing::warn!(org_id, task, run_id = run_pub, status = resp.status().as_u16(), "回写云端任务状态失败");
            false
        }
        Err(e) => {
            tracing::warn!(org_id, task, run_id = run_pub, error = %e, "回写云端任务状态网络错误");
            false
        }
        Ok(resp) => resp.json::<Value>().await.is_ok_and(|reply| {
            reply["id"] == run_pub && reply["status"] == body["status"]
        }),
    }
}

fn same_dispatch_worker(current: &crate::account::Session, expected: &crate::account::Session) -> bool {
    current.access_mode == NodeAccessMode::Shared
        && current.allow_run
        && current.device_id == expected.device_id
        && current.server == expected.server
        && current.user.id == expected.user.id
        && current.org_id == expected.org_id
}

async fn handle_dispatch_envelope(app: &App, my_device_id: &str, env: DispatchEnvelope) {
    if !should_accept_dispatch(&env, my_device_id) {
        return;
    }
    let Some(worker) = app.account.session().filter(|s| {
        s.device_id == my_device_id && s.access_mode == NodeAccessMode::Shared && s.allow_run
    }) else { return };
    let req = env.dispatch;
    let run_id = req.run_id.clone();
    let org_id = req.org_id.clone();
    let task_pub = env.task_public_id.clone();
    let claimed = app.cloud.claim_run(
        &app.account,
        ActiveRun {
            run_id: run_id.clone(),
            org_id: org_id.clone(),
            team_id: req.team_id.clone(),
            project_id: req.project_id.clone(),
            instance_id: String::new(),
            workspace: String::new(),
            started_at: crate::util::system_ms(),
        },
    );
    if !claimed {
        return;
    }
    // Revalidate the same worker after the server has acknowledged the
    // claim. A lost acknowledgement must never cause another launch.
    let received = patch_run_status(app, &org_id, task_pub.as_deref(), &run_id,
        json!({ "status": "running", "claim": true })).await;
    if !received || !app.account.session().is_some_and(|s| same_dispatch_worker(&s, &worker)) {
        app.cloud.finish_run(&app.account, &run_id);
        return;
    }
    let launched = match launch_run_dispatch(app, &req, &worker.user.id, Some(&worker)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(org_id = %org_id, run_id = %run_id, code = %e.code, "启动云端派发任务失败");
            app.cloud.finish_run(&app.account, &run_id);
            if !app.account.session().is_some_and(|s| same_dispatch_worker(&s, &worker)) {
                return;
            }
            patch_run_status(
                app,
                &org_id,
                task_pub.as_deref(),
                &run_id,
                json!({ "status": "failed", "summary": format!("启动失败：{}", e.code), "exit_code": Value::Null }),
            )
            .await;
            return;
        }
    };
    app.cloud.register_run(
        &app.account,
        ActiveRun {
            run_id: run_id.clone(),
            org_id: org_id.clone(),
            team_id: req.team_id.clone(),
            project_id: req.project_id.clone(),
            instance_id: launched.instance_id.clone(),
            workspace: launched.workspace,
            started_at: crate::util::system_ms(),
        },
    );
    spawn_run_watcher(app.clone(), org_id, task_pub, run_id, launched.instance_id);
}

fn spawn_run_watcher(app: App, org_id: String, task_pub: Option<String>, run_id: String, instance_id: String) {
    tokio::spawn(async move {
        let mut stop_rx = app.instances.on_stop();
        let mut seen_session = false;
        let mut missing_ticks: u8 = 0;

        let (exit_code, summary) = loop {
            tokio::select! {
                ev = stop_rx.recv() => {
                    if let Ok(stopped_id) = ev {
                        if stopped_id == instance_id {
                            let code = app.instances.termd.list_sessions_if_running().await
                                .and_then(|list| list.into_iter().find(|s| s.id == instance_id))
                                .and_then(|s| s.exit_code);
                            break (code, match code { Some(0) => "执行完成（退出码 0）".into(), Some(c) => format!("会话已停止（退出码 {c}）"), None => "会话已停止".into() });
                        }
                    }
                }
                _ = tokio::time::sleep(RUN_POLL_INTERVAL) => {
                    if app.account.session().is_none() {
                        app.cloud.finish_run(&app.account, &run_id);
                        return;
                    }
                    if !app.instances.exists(&instance_id) {
                        break (None, "会话已关闭".into());
                    }
                    match app.instances.termd.list_sessions_if_running().await {
                        Some(list) => {
                            if let Some(info) = list.into_iter().find(|s| s.id == instance_id) {
                                seen_session = true;
                                missing_ticks = 0;
                                if !info.alive {
                                    let code = info.exit_code;
                                    let msg = match code {
                                        Some(0) => "执行完成（退出码 0）".into(),
                                        Some(c) => format!("执行失败（退出码 {c}）"),
                                        None => "执行已结束".into(),
                                    };
                                    break (code, msg);
                                }
                            } else if seen_session || missing_ticks >= 3 {
                                break (None, "会话已退出".into());
                            } else {
                                missing_ticks = missing_ticks.saturating_add(1);
                            }
                        }
                        None => {
                            if !app.cloud.has_run(&run_id) {
                                break (None, "会话已停止".into());
                            }
                        }
                    }
                }
            }
        };

        let status = if exit_code == Some(0) { "succeeded" } else { "failed" };
        app.cloud.finish_run(&app.account, &run_id);
        if app.account.session().is_some() {
            patch_run_status(
                &app,
                &org_id,
                task_pub.as_deref(),
                &run_id,
                json!({ "status": status, "summary": summary, "exit_code": exit_code }),
            )
            .await;
        }
    });
}

async fn fetch_org_ids(app: &App) -> Vec<String> {
    let Some(session) = app.account.session() else { return Vec::new() };
    if let Some(org) = session.org_id.as_deref().map(str::trim).filter(|s| safe_seg(s)) {
        return vec![org.to_string()];
    }
    let headers = [("accept".to_string(), "application/json".to_string())];
    let resp = match app.account.cloud_proxy("GET", "/cloud/orgs", &headers, None, false).await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::debug!(status = r.status().as_u16(), "派发监听拉取组织列表失败");
            return Vec::new();
        }
        Err(e) => {
            tracing::debug!(error = %e, "派发监听拉取组织列表出错");
            return Vec::new();
        }
    };
    let Ok(bytes) = resp.bytes().await else { return Vec::new() };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else { return Vec::new() };
    parse_org_ids(&val)
}

async fn pull_pending_runs(app: &App, org: &str, device_id: &str) {
    let path = format!("/cloud/orgs/{org}/pending-runs");
    let headers = [("accept".to_string(), "application/json".to_string())];
    let resp = match app.account.cloud_proxy("GET", &path, &headers, None, false).await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::debug!(org, status = r.status().as_u16(), "补拉 pending-runs 失败");
            return;
        }
        Err(e) => {
            tracing::debug!(org, error = %e, "补拉 pending-runs 网络错误");
            return;
        }
    };
    let Ok(bytes) = resp.bytes().await else { return };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else { return };
    for env in parse_pending_runs(org, &val) {
        handle_dispatch_envelope(app, device_id, env).await;
    }
}

async fn watch_org_dispatch(app: App, org: String, device_id: String) {
    let mut backoff = DISPATCH_BACKOFF_MIN;
    let mut last_event_id: Option<String> = None;
    loop {
        let Some(cur) = app.account.session() else { return };
        if cur.device_id != device_id {
            return;
        }
        // 启动与每次重连前都执行一次补偿拉取，防止断线窗口漏掉派发
        pull_pending_runs(&app, &org, &device_id).await;

        let path = format!("/stream/orgs/{org}/events");
        let mut headers = vec![("accept".to_string(), "text/event-stream".to_string())];
        if let Some(ref id) = last_event_id {
            headers.push(("last-event-id".to_string(), id.clone()));
        }
        let connected_at = Instant::now();
        let mut saw_event = false;
        match app.account.cloud_proxy("GET", &path, &headers, None, true).await {
            Ok(resp) if resp.status().is_success() => {
                let mut stream = resp.bytes_stream();
                let mut parser = SseParser::default();
                while let Some(item) = stream.next().await {
                    let Some(s) = app.account.session() else { return };
                    if s.device_id != device_id {
                        return;
                    }
                    let Ok(chunk) = item else {
                        break;
                    };
                    for frame in parser.push(&chunk) {
                        saw_event = true;
                        if let Some(id) = frame.id {
                            last_event_id = Some(id);
                        }
                        if frame.event == "run.dispatched" {
                            if let Ok(val) = serde_json::from_str::<Value>(&frame.data) {
                                if let Some(env) = parse_dispatch_envelope(&org, &val) {
                                    handle_dispatch_envelope(&app, &device_id, env).await;
                                }
                            }
                        }
                    }
                }
            }
            Ok(resp) => {
                tracing::debug!(org = %org, status = resp.status().as_u16(), "派发 SSE 连接被拒绝");
            }
            Err(e) => {
                tracing::debug!(org = %org, error = %e, "派发 SSE 连接失败");
            }
        }
        if saw_event || connected_at.elapsed() >= DISPATCH_HEALTHY_AFTER {
            backoff = DISPATCH_BACKOFF_MIN;
        }
        tokio::time::sleep(backoff).await;
        backoff = next_backoff(backoff);
    }
}

/// 启动后台任务派发监听循环（仅在已登录平台账号时运行，未登录单机零请求静默等待）。
pub fn spawn_dispatch_worker(app: App) {
    tokio::spawn(async move {
        let mut account_rx = app.account.subscribe();
        let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        loop {
            for t in tasks.drain(..) {
                t.abort();
            }
            let Some(session) = app.account.session() else {
                // 未登录个人单机：绝不发任何云端请求，静默等待登录状态变更
                if account_rx.changed().await.is_err() {
                    return;
                }
                continue;
            };
            let device_id = session.device_id.clone();
            let orgs = fetch_org_ids(&app).await;
            if orgs.is_empty() {
                tokio::select! {
                    r = account_rx.changed() => { if r.is_err() { return; } }
                    _ = tokio::time::sleep(EMPTY_ORG_RECHECK) => {}
                }
                continue;
            }
            for org in orgs {
                let app_c = app.clone();
                let dev_c = device_id.clone();
                tasks.push(tokio::spawn(watch_org_dispatch(app_c, org, dev_c)));
            }
            // 等待登录状态变更（退出登录/切换账号/共享云机 org_id 变更）后再重建订阅
            let prev_org = session.org_id;
            loop {
                if account_rx.changed().await.is_err() {
                    for t in tasks.drain(..) {
                        t.abort();
                    }
                    return;
                }
                match app.account.session() {
                    Some(cur) if cur.device_id == device_id && cur.org_id == prev_org => continue,
                    _ => break,
                }
            }
        }
    });
}

/// 挂载到 `/api` 下的云端团队空间代理与任务派发路由。
pub fn routes() -> Router<App> {
    Router::new()
        .route("/cloud/dispatch", post(dispatch))
        .route("/cloud/{*rest}", any(proxy))
}

// ---------------- MCP 云端团队工具极薄转发（gateway/mcp.rs 调用） ----------------

/// 拼装 MCP 云端转发请求头（团队/组织上下文头与 JSON 头）。
pub(crate) fn build_mcp_headers(has_body: bool, team_id: Option<&str>, actor_cap: Option<&str>) -> Vec<(String, String)> {
    let mut headers = vec![("accept".to_string(), "application/json".to_string())];
    if has_body {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    if let Some(t) = team_id.filter(|s| !s.is_empty()) {
        headers.push((TEAM_HEADER.to_string(), t.to_string()));
    }
    if let Some(cap) = actor_cap.filter(|s| !s.is_empty()) {
        headers.push((ACTOR_CAP_HEADER.to_string(), cap.to_string()));
    }
    headers
}

/// 将 MCP 团队工具调用透传到服务端 `/api/client/v1/cloud/*`；未登录单机离线时优雅返回中文提示。
pub async fn mcp_call(
    app: &App,
    method: &str,
    cloud_path: &str,
    body: Option<Value>,
    team_id: Option<&str>,
    actor_cap: Option<&str>,
) -> Result<Value, String> {
    if app.account.session().is_none() {
        return Err(OFFLINE_MSG.into());
    }
    let headers = build_mcp_headers(body.is_some(), team_id, actor_cap);
    let raw = if let Some(b) = body {
        Some(serde_json::to_vec(&b).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let path = format!("/cloud/{}", cloud_path.trim_start_matches('/'));
    let resp = app
        .account
        .cloud_proxy(method, &path, &headers, raw, false)
        .await
        .map_err(|e| format!("云端空间请求失败：{e}"))?;
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(|e| format!("读取云端响应失败：{e}"))?;
    if !status.is_success() {
        let detail = String::from_utf8_lossy(&bytes);
        return Err(format!("云端返回 {}：{}", status.as_u16(), detail.chars().take(300).collect::<String>()));
    }
    serde_json::from_slice(&bytes).or_else(|_| Ok(json!({ "text": String::from_utf8_lossy(&bytes) })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_worktree_path_and_traversal_guard() {
        let paths = Paths { home: PathBuf::from("/home/alice/.local/share/looklook"), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        let dir = exclusive_worktree_dir(&paths, "org_1", "tm_2", "run_3").unwrap();
        assert_eq!(dir, PathBuf::from("/home/alice/.local/share/looklook/worktrees/org_1/tm_2/run_3"));
        assert!(exclusive_worktree_dir(&paths, "../etc", "tm_2", "run_3").is_err());
        assert!(exclusive_worktree_dir(&paths, "org_1", "tm/2", "run_3").is_err());
    }

    #[test]
    fn browser_subscriptions_never_use_the_dispatch_channel() {
        for path in ["orgs/a/events", "orgs/a/changes"] {
            assert_eq!(browser_cloud_path(path).as_deref(), Some("/cloud/orgs/a/changes"));
        }
        assert_eq!(browser_cloud_path("orgs/a/tasks").as_deref(), Some("/cloud/orgs/a/tasks"));
        for path in ["stream", "/stream/orgs/a/events", "orgs/a/pending-runs", "../stream", "orgs/./a", "%2E%2E", "a?b"] {
            assert_eq!(browser_cloud_path(path), None);
        }
    }

    #[test]
    fn shared_pc_headers_are_hard_blocked() {
        let mut h = HeaderMap::new();
        assert!(reject_if_shared_pc(&h).is_none());
        h.insert(crate::shared_pcs::SHARED_HEADER, HeaderValue::from_static("x-abc"));
        assert_eq!(reject_if_shared_pc(&h).unwrap().status(), StatusCode::FORBIDDEN);

        let mut h2 = HeaderMap::new();
        h2.insert(looklook_protocol::DEVICE_HEADER, HeaderValue::from_static("x-abc"));
        assert_eq!(reject_if_shared_pc(&h2).unwrap().status(), StatusCode::FORBIDDEN);

        let mut h3 = HeaderMap::new();
        h3.insert(looklook_protocol::DEVICE_HEADER, HeaderValue::from_static("dev_own"));
        assert!(reject_if_shared_pc(&h3).is_none());
    }

    #[test]
    fn sse_parser_handles_chunks_utf8_and_multiline_data() {
        let mut p = SseParser::default();
        assert!(p.push(b": keepalive\r\n").is_empty());
        // 把中文与行尾拆分到多个 chunk，确保不会损坏 UTF-8
        let raw = "id: 7\r\nevent: run.dispatched\r\ndata: {\"run_id\":\"run_1\",\r\ndata: \"prompt\":\"修复登录\"}\r\n\r\n".as_bytes();
        let mut frames = Vec::new();
        for c in raw.chunks(5) {
            frames.extend(p.push(c));
        }
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id.as_deref(), Some("7"));
        assert_eq!(frames[0].event, "run.dispatched");
        assert_eq!(frames[0].data, "{\"run_id\":\"run_1\",\n\"prompt\":\"修复登录\"}");
        let parsed: Value = serde_json::from_str(&frames[0].data).unwrap();
        assert_eq!(parsed["prompt"], "修复登录");
    }

    #[test]
    #[cfg(unix)]
    fn shared_worker_keeps_input_out_of_terminal_command() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("private ' job.sh");
        let mut spec = TeamContainerSpec::new("org", "team", "run_1", "run_1");
        let prompt = format!("Review a user's file\n\n{}", "测试内容".repeat(300));
        spec.llm_token = Some("test_short_token".into());
        spec.command = vec!["codex".into(), "--".into(), prompt.clone()];
        let command = worker_command(&spec, "/bin/echo", &script).unwrap();
        assert!(!command.contains("test_short_token") && !command.contains("Review"));
        assert_eq!(script.metadata().unwrap().permissions().mode() & 0o077, 0);
        let output = std::process::Command::new("/bin/sh").arg("-c").arg(command).current_dir(dir.path()).output().unwrap();
        assert!(output.status.success() && !script.exists());
        assert!(String::from_utf8(output.stdout).unwrap().ends_with(&format!("codex -- {prompt}\n")));
    }

    #[test]
    fn dispatch_claim_and_heartbeat_use_public_ids() {
        let mut data = json!({
            "run_pub": "run_example", "run_id": "216", "task_pub": "tsk_example", "task_id": "78",
            "device_public_id": "dev_a", "team_id": "7", "project_id": "14", "claim_required": true,
            "engine": "codex", "prompt": "Review the file",
        });
        let parsed = parse_dispatch_envelope("org", &data).unwrap();
        assert!(parsed.claim_required && should_accept_dispatch(&parsed, "dev_a"));
        assert_eq!(parsed.dispatch.run_id, "run_example");
        assert_eq!(parsed.task_public_id.as_deref(), Some("tsk_example"));
        assert_eq!(parsed.dispatch.engine, "codex");
        for key in ["engine", "prompt", "claim_required", "task_id", "device_public_id", "project_id"] {
            let mut incomplete = data.clone();
            if key == "task_id" {
                incomplete.as_object_mut().unwrap().remove("task_pub");
            }
            incomplete.as_object_mut().unwrap().remove(key);
            assert!(!parse_dispatch_envelope("org", &incomplete).is_some_and(|row| should_accept_dispatch(&row, "dev_a")), "{key}");
        }
        for (key, value) in [("claim_required", json!(false)), ("engine", json!("missing")), ("status", json!("running")), ("team_id", json!("../bad"))] {
            let mut invalid = data.clone();
            invalid[key] = value;
            assert!(!should_accept_dispatch(&parse_dispatch_envelope("org", &invalid).unwrap(), "dev_a"));
        }
        data["claim_required"] = json!("false");
        assert!(parse_dispatch_envelope("org", &data).is_none());
    }

    #[test]
    fn dispatch_filter_by_device_status_and_segments() {
        let mine = parse_dispatch_envelope(
            "org_a",
            &json!({
                "run_id": "run_10",
                "claim_required": true,
                "team_id": "tm_1",
                "project_id": "prj_1",
                "task_public_id": "tsk_9",
                "device_public_id": "dev_me",
                "status": "queued",
                "engine": "claude",
                "prompt": "do it",
                "llm_base_url": "https://api.example/api/llm/v1",
                "llm_token": "tok_short"
            }),
        )
        .unwrap();
        assert!(should_accept_dispatch(&mine, "dev_me"));
        assert!(!should_accept_dispatch(&mine, "dev_other"));
        assert_eq!(mine.task_public_id.as_deref(), Some("tsk_9"));
        assert_eq!(mine.dispatch.llm_token.as_deref(), Some("tok_short"));

        let running = parse_dispatch_envelope(
            "org_a",
            &json!({
                "run_id": "run_11", "team_id": "tm_1", "project_id": "prj_1",
                "device_public_id": "dev_me", "status": "running"
            }),
        )
        .unwrap();
        assert!(!should_accept_dispatch(&running, "dev_me"));

        let no_dev = parse_dispatch_envelope(
            "org_a",
            &json!({ "run_id": "run_12", "team_id": "tm_1", "project_id": "prj_1", "status": "queued" }),
        )
        .unwrap();
        assert!(!should_accept_dispatch(&no_dev, "dev_me"));

        let bad_seg = parse_dispatch_envelope(
            "org_a",
            &json!({ "run_id": "../x", "team_id": "tm_1", "project_id": "prj_1", "device_public_id": "dev_me" }),
        )
        .unwrap();
        assert!(!should_accept_dispatch(&bad_seg, "dev_me"));
    }

    #[test]
    fn cloud_space_claim_dedup_and_running_runs_sync() {
        let dir = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]);
        let app = crate::ssh_transfer::e2e::app(dir.path(), "http://127.0.0.1:9", "dev-dedup", key);
        let mk = |run_id: &str, inst: &str| ActiveRun {
            run_id: run_id.into(),
            org_id: "org_1".into(),
            team_id: "tm_1".into(),
            project_id: "prj_1".into(),
            instance_id: inst.into(),
            workspace: "/tmp/ws".into(),
            started_at: 1,
        };
        assert!(app.cloud.claim_run(&app.account, mk("run_1", "inst_1")));
        assert!(!app.cloud.claim_run(&app.account, mk("run_1", "inst_2")));
        assert_eq!(app.cloud.running_runs(), vec!["run_1"]);
        assert_eq!(app.account.running_runs(), vec!["run_1"]);
        assert_eq!(app.cloud.team_for_instance("inst_1").as_deref(), Some("tm_1"));

        app.cloud.finish_run(&app.account, "run_1");
        assert!(app.cloud.running_runs().is_empty());
        assert!(app.account.running_runs().is_empty());
        assert!(app.cloud.claim_run(&app.account, mk("run_1", "inst_3")));
    }

    #[test]
    fn helpers_parse_orgs_pending_backoff_and_mcp_headers() {
        assert_eq!(parse_org_ids(&json!({ "items": [{ "id": "org_1" }, { "id": "../bad" }, { "id": "org_2" }] })), vec!["org_1", "org_2"]);
        let pending = parse_pending_runs("org_1", &json!({ "items": [{ "run_id": "r1", "team_id": "t1", "project_id": "p1", "device_public_id": "d1" }] }));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].dispatch.org_id, "org_1");
        assert_eq!(run_patch_path("org_1", "tsk_1", "run_1").as_deref(), Some("/cloud/orgs/org_1/tasks/tsk_1/runs/run_1"));
        assert!(run_patch_path("org_1", "../bad", "run_1").is_none());

        assert_eq!(next_backoff(Duration::from_secs(2)), Duration::from_secs(4));
        assert_eq!(next_backoff(Duration::from_secs(20)), Duration::from_secs(30));

        let hdrs = build_mcp_headers(true, Some("tm_9"), Some("cap_tok"));
        assert!(hdrs.contains(&("content-type".into(), "application/json".into())));
        assert!(hdrs.contains(&(TEAM_HEADER.into(), "tm_9".into())));
        assert!(hdrs.contains(&(ACTOR_CAP_HEADER.into(), "cap_tok".into())));
    }

    #[test]
    fn native_env_command_injects_llm_vars_and_blocks_override() {
        let mut env = BTreeMap::new();
        env.insert("ANTHROPIC_API_KEY".into(), "evil".into());
        env.insert("CUSTOM_FLAG".into(), "1".into());
        let req = RunDispatch {
            run_id: "run_1".into(),
            org_id: "org_1".into(),
            team_id: "tm_1".into(),
            project_id: "prj_1".into(),
            task_id: Some("tsk_1".into()),
            repo_url: None,
            branch: None,
            engine: "claude".into(),
            prompt: "hello".into(),
            llm_base_url: Some("https://llm.example/api/llm/v1".into()),
            llm_token: Some("short_tok".into()),
            env,
        };
        let cmd = build_native_env_command(&req, PathBuf::from("/tmp/ws").as_path(), "claude", true).unwrap();
        assert!(cmd.starts_with("exec env "));
        assert!(cmd.contains("ANTHROPIC_BASE_URL=https://llm.example/api/llm/v1"));
        assert!(cmd.contains("OPENAI_BASE_URL=https://llm.example/api/llm/v1"));
        assert!(cmd.contains("ANTHROPIC_API_KEY=short_tok"));
        assert!(cmd.contains("OPENAI_API_KEY=short_tok"));
        assert!(cmd.contains("CUSTOM_FLAG=1"));
        assert!(!cmd.contains("evil"));
    }
}

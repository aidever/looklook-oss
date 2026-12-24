//! 工作台与声明式工作流网关路由（REST + SSE + `/s/run/{token}` 公开只读围观 + MCP Apps RPC）。

use std::convert::Infallible;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures_util::{stream, Stream};
use serde::Deserialize;
use serde_json::{json, Value};

use super::App;
use crate::chat::driver::{ApprovalDecision, DriverCaps, DriverKind};
use crate::error::LocalError;
use crate::workbench::{PackageError, PackageManager};
use crate::workflow::{WorkflowEngine, WorkflowError, WorkflowRunView};

static ENGINE: OnceLock<Arc<WorkflowEngine>> = OnceLock::new();

/// 获取或初始化全局工作流引擎，并在首次调用时注册内置工作台。
pub fn engine_for(app: &App) -> Result<Arc<WorkflowEngine>, LocalError> {
    if let Some(e) = ENGINE.get() {
        return Ok(e.clone());
    }
    let pm = Arc::new(
        PackageManager::new(&app.paths.home)
            .map_err(|_| LocalError::new("WORKBENCH_INIT_FAILED"))?,
    );
    let _ = pm.seed_builtins(&app.store);
    let eng = Arc::new(WorkflowEngine::new(pm));
    let _ = ENGINE.set(eng.clone());
    Ok(ENGINE.get().cloned().unwrap_or(eng))
}

/// 启动时调用：注册 3 个内置工作台，执行 `termd` 实探活对账并拉起后台工作流调度器。
pub fn init_on_boot(app: &App) {
    match engine_for(app) {
        Ok(eng) => {
            if let Err(e) = eng.packages.seed_builtins(&app.store) {
                tracing::warn!(error = %e, "注册内置工作台失败");
            }
            super::workbench_runner::spawn_boot_and_scheduler(app.clone(), eng);
        }
        Err(e) => tracing::warn!(error = ?e, "初始化工作流引擎失败"),
    }
}

pub fn api_routes() -> Router<App> {
    Router::new()
        .route("/workbenches", get(list_workbenches))
        .route("/workbenches/caps", get(driver_caps))
        .route("/workbenches/staging/{id}/snapshot", post(create_snapshot))
        .route("/workbenches/staging/{id}/activate", post(activate_snapshot))
        .route("/workflows/runs", get(list_runs).post(create_run))
        .route("/workflows/runs/{id}", get(get_run))
        .route("/workflows/runs/{id}/stream", get(stream_run))
        .route("/workflows/runs/{id}/approve", post(approve_run))
        .route("/workflows/runs/{id}/cancel", post(cancel_run))
        .route("/workflows/runs/{id}/nodes/{node_id}/reconcile", post(reconcile_node))
        .route("/workflows/runs/{id}/nodes/{node_id}/complete", post(complete_manual_node))
        .route("/mcp-apps/{package_id}/rpc", post(mcp_app_rpc))
}

pub fn public_routes() -> Router<App> {
    Router::new().route("/s/run/{token}", get(public_run_view))
}

fn map_pkg_err(e: PackageError) -> (StatusCode, Json<Value>) {
    match e {
        PackageError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({"code": "NOT_FOUND", "message": m}))),
        PackageError::HashMismatch { expected, actual } => (
            StatusCode::CONFLICT,
            Json(json!({"code": "HASH_MISMATCH", "expected": expected, "actual": actual})),
        ),
        PackageError::SecurityViolation { kind, detail } => (
            StatusCode::FORBIDDEN,
            Json(json!({"code": "SECURITY_VIOLATION", "kind": kind, "message": detail})),
        ),
        PackageError::Tampered(m) => (StatusCode::CONFLICT, Json(json!({"code": "TAMPERED", "message": m}))),
        other => (StatusCode::BAD_REQUEST, Json(json!({"code": "BAD_REQUEST", "message": other.to_string()}))),
    }
}

fn map_wf_err(e: WorkflowError) -> (StatusCode, Json<Value>) {
    match e {
        WorkflowError::Package(pe) => map_pkg_err(pe),
        WorkflowError::InvalidInput(m) => {
            (StatusCode::BAD_REQUEST, Json(json!({"code": "INVALID_INPUT", "message": m})))
        }
        WorkflowError::RunNotFound(m) | WorkflowError::NodeNotFound(m) => {
            (StatusCode::NOT_FOUND, Json(json!({"code": "NOT_FOUND", "message": m})))
        }
        WorkflowError::ApprovalConflict(m) | WorkflowError::InvalidTransition(m) => {
            (StatusCode::CONFLICT, Json(json!({"code": "CONFLICT", "message": m})))
        }
        WorkflowError::Store(m) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"code": "INTERNAL", "message": m})))
        }
    }
}

async fn list_workbenches(State(app): State<App>) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    match eng.packages.list_packages(&app.store) {
        Ok(list) => (StatusCode::OK, Json(json!({ "workbenches": list }))).into_response(),
        Err(e) => map_pkg_err(e).into_response(),
    }
}

async fn driver_caps() -> impl IntoResponse {
    let caps: Vec<Value> = [
        DriverKind::ClaudeSdk,
        DriverKind::CodexApp,
        DriverKind::AgyAcp,
        DriverKind::TermdPty,
    ]
    .into_iter()
    .map(|k| json!({ "driver": k.as_str(), "caps": DriverCaps::for_kind(k) }))
    .collect();
    Json(json!({ "drivers": caps }))
}

async fn create_snapshot(State(app): State<App>, Path(id): Path<String>) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    match eng.packages.create_staging_snapshot(&app.store, &id) {
        Ok(report) => (StatusCode::OK, Json(json!(report))).into_response(),
        Err(e) => map_pkg_err(e).into_response(),
    }
}

#[derive(Deserialize)]
struct ActivateReq {
    expected_sha256: String,
}

async fn activate_snapshot(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(req): Json<ActivateReq>,
) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    match eng.packages.activate_snapshot(&app.store, &id, &req.expected_sha256) {
        Ok(pkg) => (StatusCode::OK, Json(json!(pkg))).into_response(),
        Err(e) => map_pkg_err(e).into_response(),
    }
}

#[derive(Deserialize)]
struct ListRunsQuery {
    limit: Option<usize>,
}

async fn list_runs(State(app): State<App>, Query(q): Query<ListRunsQuery>) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let limit = q.limit.unwrap_or(30).clamp(1, 200);
    match eng.list_runs(&app.store, limit) {
        Ok(runs) => (StatusCode::OK, Json(json!({ "runs": runs }))).into_response(),
        Err(e) => map_wf_err(e).into_response(),
    }
}

#[derive(Deserialize)]
struct CreateRunReq {
    package_id: String,
    project_dir: String,
    #[serde(default)]
    inputs: Value,
}

async fn create_run(State(app): State<App>, Json(req): Json<CreateRunReq>) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let raw_dir = req.project_dir.trim();
    if raw_dir.is_empty() || raw_dir.contains('\0') {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": "INVALID_PROJECT_DIR", "message": "project_dir 不能为空或包含非法字符" })),
        )
            .into_response();
    }
    let canon_dir = match tokio::fs::canonicalize(raw_dir).await {
        Ok(p) if p.is_dir() => p.to_string_lossy().into_owned(),
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "code": "INVALID_PROJECT_DIR", "message": "project_dir 必须是宿主上真实存在的目录" })),
            )
                .into_response();
        }
    };
    match eng.create_run(&app.store, &req.package_id, &canon_dir, req.inputs) {
        Ok(run) => (StatusCode::CREATED, Json(json!(run))).into_response(),
        Err(e) => map_wf_err(e).into_response(),
    }
}

async fn get_run(State(app): State<App>, Path(id): Path<String>) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    match eng.get_run(&app.store, &id) {
        Ok(run) => (StatusCode::OK, Json(json!(run))).into_response(),
        Err(e) => map_wf_err(e).into_response(),
    }
}

fn is_terminal_run_state(state: &str) -> bool {
    matches!(state, "succeeded" | "failed" | "cancelled")
}

async fn stream_run(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, LocalError> {
    let eng = engine_for(&app)?;
    let rx = eng.subscribe_changes();
    let app_clone = app.clone();
    let eng_clone = eng.clone();
    let run_id = id.clone();

    let initial = eng
        .get_run(&app.store, &id)
        .ok()
        .and_then(|v| {
            let term = is_terminal_run_state(&v.state);
            serde_json::to_string(&v).ok().map(|p| (p, term))
        });

    let s = stream::unfold(
        (true, initial, None::<String>, false, rx),
        move |(first, init_data, last_payload, done, mut rx_c)| {
            let app_c = app_clone.clone();
            let eng_c = eng_clone.clone();
            let rid = run_id.clone();
            async move {
                if done {
                    return None;
                }
                if first {
                    if let Some((payload, term)) = init_data {
                        return Some((
                            Ok(Event::default().event("snapshot").data(payload.clone())),
                            (false, None, Some(payload), term, rx_c),
                        ));
                    }
                }
                loop {
                    if rx_c.changed().await.is_err() {
                        return None;
                    }
                    let changed_rid = rx_c.borrow().1.clone();
                    if !changed_rid.is_empty() && changed_rid != rid {
                        continue;
                    }
                    // CHANGES 仅作唤醒信号：始终从 SQLite 重新读取最新真相并按载荷去重
                    match eng_c.get_run(&app_c.store, &rid) {
                        Ok(v) => {
                            let term = is_terminal_run_state(&v.state);
                            let payload = serde_json::to_string(&v).unwrap_or_else(|_| "{}".into());
                            if last_payload.as_deref() == Some(payload.as_str()) {
                                if term {
                                    return None;
                                }
                                continue;
                            }
                            return Some((
                                Ok(Event::default().event("snapshot").data(payload.clone())),
                                (false, None, Some(payload), term, rx_c),
                            ));
                        }
                        Err(_) => return None,
                    }
                }
            }
        },
    );

    Ok(Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[derive(Deserialize)]
struct ApproveReq {
    approval_id: String,
    decision: ApprovalDecision,
}

async fn approve_run(
    State(app): State<App>,
    Path(id): Path<String>,
    caller: Option<Extension<crate::members::Caller>>,
    Json(req): Json<ApproveReq>,
) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let (target_approval, target_session_id, target_attempt_id) = match eng.get_run(&app.store, &id) {
        Ok(run) => {
            let Some(ap) = run
                .pending_approvals
                .iter()
                .find(|a| a.id == req.approval_id && a.decision.is_none())
                .cloned()
            else {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "code": "CONFLICT", "message": "审批单不属于当前运行或已处理" })),
                )
                    .into_response();
            };
            let node = run.nodes.iter().find(|n| n.id == ap.node_run_id);
            let sid = node.and_then(|n| n.remote_run_id.clone());
            let attempt = node.map(|n| n.attempt_id).unwrap_or(1);
            (ap, sid, attempt)
        }
        Err(e) => return map_wf_err(e).into_response(),
    };

    // SEC-12：从已认证调用方身份派生审批人，不信任请求体字段
    let who = caller
        .as_ref()
        .map(|Extension(c)| c.id().to_string())
        .unwrap_or_else(|| "local-owner".to_string());

    let updated = match eng.decide_approval(&app.store, &req.approval_id, req.decision, &who) {
        Ok(run) => run,
        Err(e) => return map_wf_err(e).into_response(),
    };

    // ENG-01：pre_tool 审批同步回写到底层 Agent 会话，避免 Agent 永久挂起
    if target_approval.kind == "pre_tool" {
        let perm_id = target_approval.payload.get("id").and_then(Value::as_u64);
        let decision_str = match req.decision {
            ApprovalDecision::Approved => "allow",
            ApprovalDecision::Rejected => "deny",
        };
        let delivered = match (target_session_id.as_deref(), perm_id) {
            (Some(sid), Some(pid)) => app
                .chat
                .answer(
                    sid,
                    &crate::chat::PermissionAnswer {
                        id: pid,
                        decision: decision_str.to_string(),
                        message: None,
                        answers: None,
                    },
                )
                .is_ok(),
            _ => false,
        };
        if !delivered && req.decision == ApprovalDecision::Approved {
            let _ = eng.fail_node(
                &app.store,
                &id,
                &target_approval.node_run_id,
                target_attempt_id,
                "APPROVAL_DELIVERY_FAILED",
                "底层 Agent 会话已失效，无法送达工具审批结果",
            );
            if let Ok(refreshed) = eng.get_run(&app.store, &id) {
                return (StatusCode::OK, Json(json!(refreshed))).into_response();
            }
        }
    }

    if req.decision == ApprovalDecision::Rejected {
        // R2-ENG-04：拒绝审批会取消整条 Run 与全部兄弟节点，同步中断并停止所有关联会话
        for node in &updated.nodes {
            if let Some(sid) = node.remote_run_id.as_deref() {
                let _ = app.chat.interrupt(sid).await;
                let _ = app.instances.stop(sid).await;
            }
        }
    }

    (StatusCode::OK, Json(json!(updated))).into_response()
}

async fn cancel_run(State(app): State<App>, Path(id): Path<String>) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    match eng.cancel_run(&app.store, &id) {
        Ok(run) => {
            // ENG-09：立即中断并停止所有关联的底层会话（包含 ManualInteractive PTY）
            for node in &run.nodes {
                if let Some(sid) = node.remote_run_id.as_deref() {
                    let _ = app.chat.interrupt(sid).await;
                    let _ = app.instances.stop(sid).await;
                }
            }
            (StatusCode::OK, Json(json!(run))).into_response()
        }
        Err(e) => map_wf_err(e).into_response(),
    }
}

#[derive(Deserialize)]
struct ReconcileReq {
    action: String,
}

async fn reconcile_node(
    State(app): State<App>,
    Path((id, node_id)): Path<(String, String)>,
    Json(req): Json<ReconcileReq>,
) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    match eng.manual_reconcile(&app.store, &id, &node_id, &req.action) {
        Ok(run) => (StatusCode::OK, Json(json!(run))).into_response(),
        Err(e) => map_wf_err(e).into_response(),
    }
}

#[derive(Deserialize)]
struct CompleteManualReq {
    #[serde(default = "default_true")]
    ok: bool,
    #[serde(default)]
    output: Value,
    #[serde(default)]
    error_message: Option<String>,
}

fn default_true() -> bool { true }

async fn complete_manual_node(
    State(app): State<App>,
    Path((id, node_id)): Path<(String, String)>,
    caller: Option<Extension<crate::members::Caller>>,
    Json(req): Json<CompleteManualReq>,
) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let actor = caller
        .as_ref()
        .map(|Extension(c)| c.id().to_string())
        .unwrap_or_else(|| "local-owner".to_string());
    let out = if req.output.is_null() {
        json!({ "completed_by": actor, "manual": true })
    } else {
        req.output
    };
    match eng.complete_manual_node(
        &app.store,
        &id,
        &node_id,
        req.ok,
        out,
        req.error_message.as_deref(),
        &actor,
    ) {
        Ok((run, remote_id)) => {
            if let Some(sid) = remote_id.as_deref() {
                let _ = app.instances.stop(sid).await;
            }
            (StatusCode::OK, Json(json!(run))).into_response()
        }
        Err(e) => map_wf_err(e).into_response(),
    }
}

#[derive(Deserialize)]
struct McpAppRpcReq {
    method: String,
    #[serde(default)]
    params: Value,
}

fn scrub_host_paths(s: &str, project_dir: &str, worktree_paths: &[&str]) -> String {
    let mut out = s.to_string();
    for wt in worktree_paths {
        if !wt.is_empty() {
            out = out.replace(wt, "<worktree>");
        }
    }
    if !project_dir.is_empty() {
        out = out.replace(project_dir, "<workspace>");
    }
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("…");
    out
}

fn redact_value(v: &Value, project_dir: &str, worktree_paths: &[&str]) -> Value {
    match v {
        Value::String(s) => Value::String(truncate_chars(&scrub_host_paths(s, project_dir, worktree_paths), 4096)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .take(100)
                .map(|x| redact_value(x, project_dir, worktree_paths))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, val) in map {
                if matches!(k.as_str(), "session_id" | "worktree_path" | "project_dir" | "remote_run_id") {
                    continue;
                }
                out.insert(k.clone(), redact_value(val, project_dir, worktree_paths));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// 将 Run 视图脱敏投影给公开围观或受限 MCP App 沙箱（剥离宿主路径、share_token、worktree 路径、内部会话 ID 与原始审批载荷，并截断超长输出）。
fn redact_run_view(run: &WorkflowRunView, include_inputs: bool) -> Value {
    let wt_paths: Vec<&str> = run
        .nodes
        .iter()
        .filter_map(|n| n.worktree_path.as_deref())
        .collect();
    let nodes: Vec<Value> = run
        .nodes
        .iter()
        .map(|n| {
            let safe_output = n.output.as_ref().map(|v| {
                let r = redact_value(v, &run.project_dir, &wt_paths);
                let serialized = serde_json::to_string(&r).unwrap_or_default();
                if serialized.len() > 8 * 1024 {
                    json!({ "truncated": true, "preview": truncate_chars(&serialized, 1024) })
                } else {
                    r
                }
            });
            let safe_err = n
                .error_message
                .as_deref()
                .map(|m| truncate_chars(&scrub_host_paths(m, &run.project_dir, &wt_paths), 512));
            json!({
                "id": n.id,
                "node_id": n.node_id,
                "attempt_id": n.attempt_id,
                "state": n.state,
                "driver_kind": n.driver_kind,
                "output": safe_output,
                "error_code": n.error_code,
                "error_message": safe_err,
                "started_at": n.started_at,
                "finished_at": n.finished_at,
            })
        })
        .collect();
    let approvals: Vec<Value> = run
        .pending_approvals
        .iter()
        .map(|a| {
            let safe_title = a
                .payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&a.kind);
            json!({
                "id": a.id,
                "node_run_id": a.node_run_id,
                "kind": a.kind,
                "title": safe_title,
                "decision": a.decision,
                "created_at": a.created_at,
            })
        })
        .collect();
    let mut obj = json!({
        "id": run.id,
        "package_id": run.package_id,
        "package_sha256": run.package_sha256,
        "state": run.state,
        "created_at": run.created_at,
        "finished_at": run.finished_at,
        "nodes": nodes,
        "pending_approvals": approvals,
    });
    if include_inputs {
        obj["inputs"] = redact_value(&run.inputs, &run.project_dir, &wt_paths);
    }
    obj
}

fn accept_wants_html(accept: &str) -> bool {
    for part in accept.split(',') {
        let mut segs = part.split(';').map(str::trim);
        let Some(media) = segs.next() else {
            continue;
        };
        if !media.eq_ignore_ascii_case("text/html") {
            continue;
        }
        let mut q = 1.0f32;
        for param in segs {
            if let Some(val) = param.strip_prefix("q=").or_else(|| param.strip_prefix("Q=")) {
                if let Ok(parsed) = val.trim().parse::<f32>() {
                    q = parsed;
                }
            }
        }
        if q > 0.0 {
            return true;
        }
    }
    false
}

/// SEP-1865 MCP App 沙箱受限 RPC 入口：强制要求 `X-Workbench-Pkg` 匹配、在阻塞线程池复验包完整性，仅放行白名单只读查询。
async fn mcp_app_rpc(
    State(app): State<App>,
    Path(package_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<McpAppRpcReq>,
) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let hdr_pkg = headers.get("x-workbench-pkg").and_then(|v| v.to_str().ok());
    if hdr_pkg != Some(package_id.as_str()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "code": "CROSS_PACKAGE_DENIED", "message": "缺少或未匹配的 X-Workbench-Pkg 请求头" })),
        )
            .into_response();
    }
    let eng_v = eng.clone();
    let store_v = app.store.clone();
    let pkg_v = package_id.clone();
    let verify_res = tokio::task::spawn_blocking(move || {
        eng_v.packages.verify_active_or_fail(&store_v, &pkg_v)
    })
    .await;
    match verify_res {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return map_pkg_err(e).into_response(),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "code": "VERIFY_PANIC", "message": "工作台完整性校验任务异常中止" })),
            )
                .into_response();
        }
    }
    let no_store = [(axum::http::header::CACHE_CONTROL, "no-store")];
    match req.method.as_str() {
        "workbench/listRuns" => match eng.list_runs_for_package(&app.store, &package_id, 20) {
            Ok(runs) => {
                let scoped: Vec<Value> = runs
                    .iter()
                    .map(|r| redact_run_view(r, false))
                    .collect();
                (StatusCode::OK, no_store, Json(json!({ "ok": true, "result": { "runs": scoped } }))).into_response()
            }
            Err(e) => map_wf_err(e).into_response(),
        },
        "workbench/getRun" => {
            let Some(rid) = req.params.get("run_id").and_then(Value::as_str) else {
                return (StatusCode::BAD_REQUEST, Json(json!({"code": "INVALID_PARAMS", "message": "缺少 run_id"}))).into_response();
            };
            match eng.get_run(&app.store, rid) {
                Ok(run) if run.package_id == package_id => {
                    (StatusCode::OK, no_store, Json(json!({ "ok": true, "result": redact_run_view(&run, false) }))).into_response()
                }
                Ok(_) => (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "code": "CROSS_PACKAGE_DENIED", "message": "沙箱无权访问其他工作台的运行记录" })),
                )
                    .into_response(),
                Err(e) => map_wf_err(e).into_response(),
            }
        }
        other => (
            StatusCode::FORBIDDEN,
            Json(json!({ "code": "RPC_METHOD_DENIED", "message": format!("沙箱无权调用方法: {other}") })),
        )
            .into_response(),
    }
}

/// 公开只读实时围观接口（`/s/run/{token}`，浏览器直接访问返回 SPA 落地页，API 请求返回严格脱敏 JSON）。
async fn public_run_view(
    State(app): State<App>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let eng = match engine_for(&app) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let run = match eng.get_run_by_share_token(&app.store, &token) {
        Ok(r) => r,
        Err(e) => return map_wf_err(e).into_response(),
    };
    let wants_html = headers.get("x-looklook-client").is_none()
        && headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(accept_wants_html);
    if wants_html {
        let spa = super::assets::ui(axum::http::Uri::from_static("/")).await;
        if spa.status().is_success() {
            return spa;
        }
    }
    (
        StatusCode::OK,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({ "readonly": true, "run": redact_run_view(&run, false) })),
    )
        .into_response()
}

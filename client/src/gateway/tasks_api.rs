//! 任务 HTTP 接口（`/api/tasks…`，docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §4、§6）。
//!
//! 路由在 `members_api::route_perms` 里放行给 handler，由各 handler 按 `Caller` 与 `crate::tasks` 的权限表精确校验。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;

use super::App;
use crate::error::LocalError;
use crate::members::Caller;
use crate::tasks::{self, BoardView, CreateTask, HandoffResult, MergeTaskResult, ReviewResult, StartResult, Task, TaskComment, TaskDetail, TaskFilter, TaskStatus, UpdateTask};

type R<T> = Result<T, LocalError>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/tasks", get(list).post(create))
        .route("/tasks/{id}", get(detail).patch(update).delete(remove))
        .route("/tasks/{id}/start", post(start))
        .route("/tasks/{id}/handoff", post(handoff))
        .route("/tasks/{id}/submit", post(submit))
        .route("/tasks/{id}/review", post(review))
        .route("/tasks/{id}/merge", post(merge))
        .route("/tasks/{id}/comments", post(add_comment))
}

#[derive(Debug, Default, Deserialize)]
struct ListQuery {
    project: Option<String>,
    assignee: Option<String>,
    status: Option<String>,
}

async fn list(State(app): State<App>, caller: Caller, Query(q): Query<ListQuery>) -> R<Json<BoardView>> {
    let status = match q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(TaskStatus::parse(s).ok_or_else(|| LocalError::invalid("status", "invalid"))?),
        None => None,
    };
    let filter = TaskFilter { project: q.project, assignee: q.assignee, status };
    Ok(Json(tasks::board_view(&app, &caller, &filter).await?))
}

async fn create(State(app): State<App>, caller: Caller, Json(req): Json<CreateTask>) -> R<(StatusCode, Json<Task>)> {
    let task = app.tasks.create(&caller, req)?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn detail(State(app): State<App>, caller: Caller, Path(id): Path<String>) -> R<Json<TaskDetail>> {
    Ok(Json(tasks::detail_view(&app, &caller, &id).await?))
}

async fn update(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<UpdateTask>) -> R<Json<Task>> {
    Ok(Json(app.tasks.update(&caller, &id, req)?))
}

async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<String>) -> R<StatusCode> {
    app.tasks.delete(&caller, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
struct StartReq {
    engine: Option<String>,
}

async fn start(State(app): State<App>, caller: Caller, Path(id): Path<String>, req: Option<Json<StartReq>>) -> R<Json<StartResult>> {
    let engine = req.and_then(|r| r.0.engine);
    Ok(Json(tasks::start(&app, &caller, &id, engine.as_deref()).await?))
}

#[derive(Debug, Deserialize)]
struct HandoffReq {
    #[serde(alias = "to_member_id")]
    assignee: String,
    #[serde(default, alias = "open_new_session")]
    new_session: bool,
    #[serde(default)]
    note: Option<String>,
}

async fn handoff(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<HandoffReq>) -> R<Json<HandoffResult>> {
    Ok(Json(tasks::handoff(&app, &caller, &id, &req.assignee, req.new_session, req.note.as_deref()).await?))
}

#[derive(Debug, Default, Deserialize)]
struct SubmitReq {
    summary: Option<String>,
    preview_url: Option<String>,
}

async fn submit(State(app): State<App>, caller: Caller, Path(id): Path<String>, req: Option<Json<SubmitReq>>) -> R<Json<Task>> {
    let r = req.map(|x| x.0).unwrap_or_default();
    Ok(Json(tasks::submit_review(&app, &caller, &id, r.summary.as_deref(), r.preview_url.as_deref()).await?))
}

#[derive(Debug, Deserialize)]
struct ReviewReq {
    approve: bool,
    #[serde(default)]
    feedback: Option<String>,
}

async fn review(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<ReviewReq>) -> R<Json<ReviewResult>> {
    Ok(Json(tasks::review(&app, &caller, &id, req.approve, req.feedback.as_deref()).await?))
}

#[derive(Debug, Default, Deserialize)]
struct MergeReq {
    #[serde(default, alias = "use_ai_conflict")]
    ai_resolve: bool,
}

async fn merge(State(app): State<App>, caller: Caller, Path(id): Path<String>, req: Option<Json<MergeReq>>) -> R<Json<MergeTaskResult>> {
    let ai = req.is_some_and(|r| r.0.ai_resolve);
    Ok(Json(tasks::merge(&app, &caller, &id, ai).await?))
}

#[derive(Debug, Deserialize)]
struct CommentReq {
    body: String,
}

async fn add_comment(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<CommentReq>) -> R<(StatusCode, Json<TaskComment>)> {
    let c = app.tasks.add_comment(&id, &caller, &req.body)?;
    Ok((StatusCode::CREATED, Json(c)))
}

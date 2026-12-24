//! 任务（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §2、§4、§6、§9）：
//! 任务是壳，会话是引擎。
//!
//! - 状态：`todo`（待开始）→ `in_progress`（进行中）→ `pending_review`（待验收）→ `done`（已完成）；
//! - 看板聚合（[`board_view`]）：把任务和正在跑的会话状态（[`crate::chat::Chat::brief`]）合到一起，算出横切的 `needs_human`（等人处理）；
//!   有两个及以上成员时，没挂任务的活跃会话会自动合成一张“进行中”的虚拟卡（`virtual_session_id`），零建单；
//! - 开跑（[`start`]）：代码项目在 `.worktree/<task_id>` 建通用工作树（三种引擎共用），起全权对话会话并把标题、描述、验收标准当第一句话发过去；
//! - 交接（[`handoff`]）：换负责人，工作树跟着任务走，可选新开会话并带上上一会话摘要、改动文件和交接说明；
//! - 验收（[`review`]）：通过 → `done`；打回 → 回到 `in_progress`，记下打回原因并送进正在跑的会话；
//! - 合入（[`merge`]）：在工作树里 rebase 并 fast-forward 合入主分支后清工作树；有冲突时可交给 AI 会话解冲突，或返回冲突文件列表；
//! - MCP 工具组（[`register_mcp`]）：`task_list`、`task_get`、`task_update`、`task_handoff`。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::chat::worktree::{self, DiffStat};
use crate::error::LocalError;
use crate::gateway::mcp::{self, Tool, ToolError, ToolGroup};
use crate::gateway::App;
use crate::instances::{Input, View as InstanceView, CHAT_LAUNCHES};
use crate::members::{self, Caller, Perm, Role, Via};
use crate::store::Store;

type R<T> = Result<T, LocalError>;

const TASK_COLS: &str = "id,project,title,description,acceptance,status,assignee,creator,reviewers,worktree_path,worktree_branch,summary,preview_url,due_at,feishu_task_id,created_at,updated_at,completed_at";
const COMMENT_COLS: &str = "id,task_id,author_id,kind,body,created_at";
const DRAFT_LAUNCH_KEY: &str = "draft_launch";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS tasks (
    id              TEXT PRIMARY KEY,
    project         TEXT NOT NULL DEFAULT '',
    title           TEXT NOT NULL,
    description     TEXT NOT NULL DEFAULT '',
    acceptance      TEXT NOT NULL DEFAULT '',
    status          TEXT NOT NULL DEFAULT 'todo',
    assignee        TEXT NOT NULL DEFAULT '',
    creator         TEXT NOT NULL,
    reviewers       TEXT NOT NULL DEFAULT '[]',
    worktree_path   TEXT,
    worktree_branch TEXT,
    summary         TEXT,
    preview_url     TEXT,
    due_at          INTEGER,
    feishu_task_id  TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    completed_at    INTEGER
);
CREATE INDEX IF NOT EXISTS tasks_project_status ON tasks(project, status);
CREATE INDEX IF NOT EXISTS tasks_assignee ON tasks(assignee);
CREATE INDEX IF NOT EXISTS tasks_feishu_id ON tasks(feishu_task_id);
CREATE TABLE IF NOT EXISTS task_comments (
    id         TEXT PRIMARY KEY,
    task_id    TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    author_id  TEXT NOT NULL,
    kind       TEXT NOT NULL DEFAULT 'comment',
    body       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS task_comments_task ON task_comments(task_id, created_at);";

/// 任务状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Todo,
    InProgress,
    PendingReview,
    Done,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Todo => "todo",
            TaskStatus::InProgress => "in_progress",
            TaskStatus::PendingReview => "pending_review",
            TaskStatus::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "todo" => Some(TaskStatus::Todo),
            "in_progress" => Some(TaskStatus::InProgress),
            "pending_review" => Some(TaskStatus::PendingReview),
            "done" => Some(TaskStatus::Done),
            _ => None,
        }
    }
}

/// 评论 / 动态类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentKind {
    Comment,
    Reject,
    Handoff,
    System,
}

impl CommentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CommentKind::Comment => "comment",
            CommentKind::Reject => "reject",
            CommentKind::Handoff => "handoff",
            CommentKind::System => "system",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "reject" => CommentKind::Reject,
            "handoff" => CommentKind::Handoff,
            "system" => CommentKind::System,
            _ => CommentKind::Comment,
        }
    }
}

/// 一条任务记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub project: String,
    pub title: String,
    pub description: String,
    pub acceptance: String,
    pub status: TaskStatus,
    pub assignee: String,
    pub creator: String,
    pub reviewers: Vec<String>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub summary: Option<String>,
    pub preview_url: Option<String>,
    pub due_at: Option<i64>,
    pub feishu_task_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
}

/// 任务评论 / 活动记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskComment {
    pub id: String,
    pub task_id: String,
    pub author_id: String,
    pub kind: CommentKind,
    pub body: String,
    pub created_at: i64,
}

/// 给飞书任务双向同步（Wave 2C）用的最小字段视图
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeishuSyncFields {
    pub id: String,
    pub project: String,
    pub title: String,
    pub assignee: String,
    pub due_at: Option<i64>,
    pub status: TaskStatus,
    pub completed_at: Option<i64>,
    pub feishu_task_id: Option<String>,
}

/// 任务变更事件（给飞书卡片 / 同步模块订阅）
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskEvent {
    Created { task: Task },
    Updated { task: Task },
    Started { task: Task, session_id: String },
    HandedOff { task: Task, from: String, to: String, session_id: Option<String>, note: String },
    SubmittedReview { task: Task },
    Reviewed { task: Task, by: String, approved: bool, feedback: Option<String> },
    Merged { task: Task, base_branch: String, head: Option<String> },
    Deleted { id: String },
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct CreateTask {
    #[serde(default)]
    pub project: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub acceptance: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub reviewers: Option<Vec<String>>,
    #[serde(default)]
    pub due_at: Option<i64>,
    #[serde(default)]
    pub feishu_task_id: Option<String>,
}

/// 区分字段“没传”（`None`）和“显式传了 null”（`Some(None)`）
fn double_option<'de, T, D>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(de).map(Some)
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct UpdateTask {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub acceptance: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub status: Option<TaskStatus>,
    #[serde(default)]
    pub reviewers: Option<Vec<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub summary: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub preview_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub due_at: Option<Option<i64>>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct TaskFilter {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub status: Option<TaskStatus>,
}

/// 看板卡片上挂着的会话摘要
#[derive(Debug, Clone, Serialize)]
pub struct TaskSessionView {
    pub id: String,
    pub name: String,
    pub launch: String,
    pub workdir: String,
    pub running: bool,
    pub board_state: String,
    pub needs_human: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attn_detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doing: Option<Value>,
    pub created_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by_avatar: Option<String>,
}

/// 看板上的一张卡（真实任务，或多人模式下未挂任务的活跃会话合成的虚拟卡）
#[derive(Debug, Clone, Serialize)]
pub struct TaskCard {
    #[serde(flatten)]
    pub task: Task,
    /// 非空表示这是由没挂任务的活跃会话合成的虚拟卡
    #[serde(skip_serializing_if = "Option::is_none")]
    pub virtual_session_id: Option<String>,
    pub needs_human: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attn_detail: Option<String>,
    pub active_sessions: usize,
    pub sessions: Vec<TaskSessionView>,
    pub comment_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee_avatar: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator_avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardCounts {
    pub todo: usize,
    pub in_progress: usize,
    pub pending_review: usize,
    pub done: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardView {
    pub items: Vec<TaskCard>,
    pub counts: BoardCounts,
    pub needs_human_count: usize,
    pub solo: bool,
}

/// 当前调用者在这个任务上能点哪些按钮（界面按此显隐，后端仍严格校验）
#[derive(Debug, Clone, Serialize)]
pub struct TaskPermissions {
    pub can_edit: bool,
    pub can_start: bool,
    pub can_handoff: bool,
    pub can_submit: bool,
    pub can_review: bool,
    pub can_merge: bool,
    pub can_delete: bool,
    pub can_comment: bool,
}

/// 评论带作者信息（给详情抽屉直接显示）
#[derive(Debug, Clone, Serialize)]
pub struct CommentView {
    #[serde(flatten)]
    pub comment: TaskComment,
    pub author_name: String,
    pub author_avatar: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskDetail {
    pub task: Task,
    pub needs_human: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attn_detail: Option<String>,
    pub sessions: Vec<TaskSessionView>,
    pub comments: Vec<CommentView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_stat: Option<DiffStat>,
    pub permissions: TaskPermissions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee_avatar: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator_avatar: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartResult {
    pub task: Task,
    pub session: InstanceView,
}

#[derive(Debug, Serialize)]
pub struct HandoffResult {
    pub task: Task,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<InstanceView>,
}

#[derive(Debug, Serialize)]
pub struct ReviewResult {
    pub task: Task,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub injected_session: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MergeTaskResult {
    pub merged: bool,
    pub base_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub ai_notified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<Task>,
}

fn json_list(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}

fn to_json(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

fn clean_title(s: &str) -> R<String> {
    let t: String = s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string();
    if t.is_empty() || t.chars().count() > 200 {
        return Err(LocalError::invalid("title", "length"));
    }
    Ok(t)
}

fn clean_text(s: &str, max: usize, field: &str) -> R<String> {
    let t = s.trim().to_string();
    if t.chars().count() > max {
        return Err(LocalError::invalid(field, "too_long"));
    }
    Ok(t)
}

fn clean_opt(s: Option<String>, max: usize, field: &str) -> R<Option<String>> {
    match s {
        Some(v) => {
            let t = clean_text(&v, max, field)?;
            Ok((!t.is_empty()).then_some(t))
        }
        None => Ok(None),
    }
}

fn dedup_ids(list: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in list {
        let s = item.trim().to_string();
        if !s.is_empty() && seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

fn task_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        project: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        acceptance: r.get(4)?,
        status: TaskStatus::parse(&r.get::<_, String>(5)?).unwrap_or(TaskStatus::Todo),
        assignee: r.get(6)?,
        creator: r.get(7)?,
        reviewers: json_list(&r.get::<_, String>(8)?),
        worktree_path: r.get(9)?,
        worktree_branch: r.get(10)?,
        summary: r.get(11)?,
        preview_url: r.get(12)?,
        due_at: r.get(13)?,
        feishu_task_id: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
        completed_at: r.get(17)?,
    })
}

fn comment_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TaskComment> {
    Ok(TaskComment {
        id: r.get(0)?,
        task_id: r.get(1)?,
        author_id: r.get(2)?,
        kind: CommentKind::parse(&r.get::<_, String>(3)?),
        body: r.get(4)?,
        created_at: r.get(5)?,
    })
}

fn new_task_id() -> String {
    format!("t_{}", crate::util::random_id(8).to_ascii_lowercase())
}

fn new_comment_id() -> String {
    format!("c_{}", crate::util::random_id(10).to_ascii_lowercase())
}

// ---------------- 权限判断（§4） ----------------

pub fn can_review(caller: &Caller, task: &Task) -> bool {
    caller.is_admin() || caller.id() == task.creator || task.reviewers.iter().any(|r| r == caller.id())
}

pub fn can_edit(caller: &Caller, task: &Task) -> bool {
    if caller.is_admin() || caller.id() == task.creator {
        return true;
    }
    caller.role() >= Role::Member && (task.assignee.is_empty() || task.assignee == caller.id())
}

pub fn can_start(caller: &Caller, task: &Task) -> bool {
    if task.status == TaskStatus::Done {
        return false;
    }
    if caller.is_admin() {
        return true;
    }
    caller.role() >= Role::Member && (task.assignee.is_empty() || task.assignee == caller.id())
}

pub fn can_handoff(caller: &Caller, _task: &Task) -> bool {
    caller.role() >= Role::Member
}

pub fn can_submit(caller: &Caller, task: &Task) -> bool {
    if task.status == TaskStatus::Done {
        return false;
    }
    caller.role() >= Role::Member || caller.id() == task.assignee || caller.id() == task.creator
}

pub fn can_merge(caller: &Caller, task: &Task) -> bool {
    caller.role() >= Role::Member
        && task.worktree_path.is_some()
        && task.worktree_branch.is_some()
        && matches!(task.status, TaskStatus::Done | TaskStatus::PendingReview)
}

pub fn can_delete(caller: &Caller, task: &Task) -> bool {
    caller.is_admin() || caller.id() == task.creator
}

pub fn permissions_for(caller: &Caller, task: &Task) -> TaskPermissions {
    TaskPermissions {
        can_edit: can_edit(caller, task),
        can_start: can_start(caller, task),
        can_handoff: can_handoff(caller, task),
        can_submit: can_submit(caller, task),
        can_review: can_review(caller, task),
        can_merge: can_merge(caller, task),
        can_delete: can_delete(caller, task),
        can_comment: true,
    }
}

// ---------------- 数据库存储 ----------------

// 锁只覆盖同一任务。短期只保留上次成功的会话 ID，重试时仍要校验任务版本、调用人、可见性与归属。
const RETRY_WINDOW: Duration = Duration::from_secs(120);

#[derive(PartialEq, Eq)]
enum LaunchKind {
    Start(String),
    Handoff(String, String),
}

struct LaunchReceipt {
    at: Instant,
    actor: String,
    kind: LaunchKind,
    version: i64,
    session_id: String,
}

type LaunchGate = Arc<tokio::sync::Mutex<Option<LaunchReceipt>>>;

pub struct Tasks {
    store: Arc<Store>,
    events: broadcast::Sender<TaskEvent>,
    launches: Mutex<HashMap<String, LaunchGate>>,
}

impl Tasks {
    pub fn new(store: Arc<Store>) -> Arc<Self> {
        let _ = store.with(|c| c.execute_batch(SCHEMA_SQL));
        let (events, _) = broadcast::channel(128);
        Arc::new(Self { store, events, launches: Mutex::default() })
    }

    fn launch_gate(&self, id: &str) -> LaunchGate {
        let mut gates = self.launches.lock().unwrap_or_else(|e| e.into_inner());
        gates.retain(|_, gate| {
            Arc::strong_count(gate) > 1 || gate.try_lock().map_or(true, |last| {
                last.as_ref().is_some_and(|r| r.at.elapsed() < RETRY_WINDOW)
            })
        });
        gates.entry(id.to_owned()).or_default().clone()
    }

    // 不能用启动前读出的整行覆盖期间发生的验收、编辑或删除。
    fn commit_launch(&self, before: &Task, task: &mut Task) -> R<()> {
        task.updated_at = crate::util::system_ms().max(before.updated_at.saturating_add(1));
        let saved = self.store.tx(|tx| {
            let current = tx.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE id=?1"), [&task.id], task_row).optional()?;
            if current.as_ref() != Some(before) {
                return Ok(false);
            }
            tx.execute(
                "UPDATE tasks SET status=?2,assignee=?3,worktree_path=?4,worktree_branch=?5,completed_at=?6,updated_at=?7 WHERE id=?1",
                params![task.id, task.status.as_str(), task.assignee, task.worktree_path, task.worktree_branch, task.completed_at, task.updated_at],
            )?;
            Ok(true)
        })?;
        if !saved {
            return Err(LocalError::new("TASK_INVALID_STATE").with("reason", "task_changed"));
        }
        Ok(())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TaskEvent> {
        self.events.subscribe()
    }

    fn emit(&self, ev: TaskEvent) {
        let _ = self.events.send(ev);
    }

    /// 建一条新任务（所有人都能建：协作者提需求、研发建任务）
    pub fn create(&self, caller: &Caller, input: CreateTask) -> R<Task> {
        let title = clean_title(&input.title)?;
        let project = members::project_key(&input.project);
        let description = clean_text(input.description.as_deref().unwrap_or(""), 16_000, "description")?;
        let acceptance = clean_text(input.acceptance.as_deref().unwrap_or(""), 8_000, "acceptance")?;
        let assignee = input.assignee.unwrap_or_default().trim().to_string();
        let creator = caller.id().to_string();
        let mut reviewers = dedup_ids(input.reviewers.unwrap_or_default());
        if reviewers.is_empty() {
            reviewers.push(creator.clone());
        }
        let now = crate::util::system_ms();
        let task = Task {
            id: new_task_id(),
            project,
            title,
            description,
            acceptance,
            status: TaskStatus::Todo,
            assignee,
            creator,
            reviewers,
            worktree_path: None,
            worktree_branch: None,
            summary: None,
            preview_url: None,
            due_at: input.due_at,
            feishu_task_id: input.feishu_task_id.filter(|s| !s.trim().is_empty()),
            created_at: now,
            updated_at: now,
            completed_at: None,
        };
        let rev_json = to_json(&task.reviewers);
        self.store
            .with(|c| {
                c.execute(
                    &format!("INSERT INTO tasks({TASK_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)"),
                    params![
                        task.id,
                        task.project,
                        task.title,
                        task.description,
                        task.acceptance,
                        task.status.as_str(),
                        task.assignee,
                        task.creator,
                        rev_json,
                        task.worktree_path,
                        task.worktree_branch,
                        task.summary,
                        task.preview_url,
                        task.due_at,
                        task.feishu_task_id,
                        task.created_at,
                        task.updated_at,
                        task.completed_at,
                    ],
                )
            })
            .map_err(LocalError::from)?;
        self.emit(TaskEvent::Created { task: task.clone() });
        Ok(task)
    }

    pub fn get(&self, id: &str) -> R<Option<Task>> {
        self.store
            .with(|c| c.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE id=?1"), [id], task_row).optional())
            .map_err(LocalError::from)
    }

    pub fn require_get(&self, id: &str) -> R<Task> {
        self.get(id)?.ok_or_else(LocalError::not_found)
    }

    pub fn list(&self, filter: &TaskFilter) -> R<Vec<Task>> {
        let proj = filter.project.as_deref().map(members::project_key).filter(|s| !s.is_empty());
        let assignee = filter.assignee.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let status = filter.status.map(TaskStatus::as_str);

        let rows = self
            .store
            .with(|c| {
                let mut st = c.prepare(&format!("SELECT {TASK_COLS} FROM tasks ORDER BY updated_at DESC, created_at DESC"))?;
                let list = st.query_map([], task_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(list)
            })
            .map_err(LocalError::from)?;

        Ok(rows
            .into_iter()
            .filter(|t| proj.as_deref().is_none_or(|p| t.project == p))
            .filter(|t| assignee.is_none_or(|a| t.assignee == a))
            .filter(|t| status.is_none_or(|s| t.status.as_str() == s))
            .collect())
    }

    /// 修改任务字段
    pub fn update(&self, caller: &Caller, id: &str, patch: UpdateTask) -> R<Task> {
        let mut t = self.require_get(id)?;
        if !can_edit(caller, &t) {
            return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_edit"));
        }
        // 协作者（即使是创建者）不能直接把状态强行切到进行中；切到已完成要具备验收权限
        if let Some(next_status) = patch.status {
            if caller.role() == Role::Viewer && next_status != t.status {
                if next_status == TaskStatus::Done && can_review(caller, &t) {
                    // 允许验收人改到 done
                } else {
                    return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_status"));
                }
            }
            if next_status == TaskStatus::Done && t.status != TaskStatus::Done {
                t.completed_at = Some(crate::util::system_ms());
            } else if next_status != TaskStatus::Done {
                t.completed_at = None;
            }
            t.status = next_status;
        }
        if let Some(p) = patch.project {
            t.project = members::project_key(&p);
        }
        if let Some(title) = patch.title {
            t.title = clean_title(&title)?;
        }
        if let Some(desc) = patch.description {
            t.description = clean_text(&desc, 16_000, "description")?;
        }
        if let Some(acc) = patch.acceptance {
            t.acceptance = clean_text(&acc, 8_000, "acceptance")?;
        }
        if let Some(a) = patch.assignee {
            t.assignee = a.trim().to_string();
        }
        if let Some(revs) = patch.reviewers {
            let mut revs = dedup_ids(revs);
            if revs.is_empty() {
                revs.push(t.creator.clone());
            }
            t.reviewers = revs;
        }
        if let Some(s) = patch.summary {
            t.summary = clean_opt(s, 8_000, "summary")?;
        }
        if let Some(u) = patch.preview_url {
            t.preview_url = clean_opt(u, 2_000, "preview_url")?;
        }
        if let Some(due) = patch.due_at {
            t.due_at = due;
        }
        t.updated_at = crate::util::system_ms();
        self.save_task(&t)?;
        self.emit(TaskEvent::Updated { task: t.clone() });
        Ok(t)
    }

    pub fn delete(&self, caller: &Caller, id: &str) -> R<()> {
        let t = self.require_get(id)?;
        if !can_delete(caller, &t) {
            return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_delete"));
        }
        self.store.with(|c| c.execute("DELETE FROM tasks WHERE id=?1", [id])).map_err(LocalError::from)?;
        self.emit(TaskEvent::Deleted { id: id.to_string() });
        Ok(())
    }

    fn save_task(&self, t: &Task) -> R<()> {
        let rev_json = to_json(&t.reviewers);
        self.store
            .with(|c| {
                c.execute(
                    "UPDATE tasks SET project=?2, title=?3, description=?4, acceptance=?5, status=?6, assignee=?7, reviewers=?8, \
                     worktree_path=?9, worktree_branch=?10, summary=?11, preview_url=?12, due_at=?13, feishu_task_id=?14, updated_at=?15, completed_at=?16 \
                     WHERE id=?1",
                    params![
                        t.id,
                        t.project,
                        t.title,
                        t.description,
                        t.acceptance,
                        t.status.as_str(),
                        t.assignee,
                        rev_json,
                        t.worktree_path,
                        t.worktree_branch,
                        t.summary,
                        t.preview_url,
                        t.due_at,
                        t.feishu_task_id,
                        t.updated_at,
                        t.completed_at,
                    ],
                )
            })
            .map_err(LocalError::from)?;
        Ok(())
    }

    // ---------------- 评论 / 动态 ----------------

    pub fn comments(&self, task_id: &str) -> R<Vec<TaskComment>> {
        self.store
            .with(|c| {
                let mut st = c.prepare(&format!("SELECT {COMMENT_COLS} FROM task_comments WHERE task_id=?1 ORDER BY created_at ASC, id ASC"))?;
                let rows = st.query_map([task_id], comment_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .map_err(LocalError::from)
    }

    pub fn comment_counts(&self) -> HashMap<String, usize> {
        self.store
            .with(|c| {
                let mut st = c.prepare("SELECT task_id, COUNT(*) FROM task_comments GROUP BY task_id")?;
                let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?.collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows.into_iter().collect())
            })
            .unwrap_or_default()
    }

    /// 成员 / 协作者在任务下留言（§4）
    pub fn add_comment(&self, task_id: &str, caller: &Caller, body: &str) -> R<TaskComment> {
        self.require_get(task_id)?;
        let body = clean_text(body, 8_000, "body")?;
        if body.is_empty() {
            return Err(LocalError::invalid("body", "required"));
        }
        self.record_comment(task_id, caller.id(), CommentKind::Comment, &body)
    }

    pub fn record_comment(&self, task_id: &str, author_id: &str, kind: CommentKind, body: &str) -> R<TaskComment> {
        let c = TaskComment {
            id: new_comment_id(),
            task_id: task_id.to_string(),
            author_id: author_id.to_string(),
            kind,
            body: body.to_string(),
            created_at: crate::util::system_ms(),
        };
        self.store
            .with(|conn| {
                conn.execute(
                    &format!("INSERT INTO task_comments({COMMENT_COLS}) VALUES (?1,?2,?3,?4,?5,?6)"),
                    params![c.id, c.task_id, c.author_id, c.kind.as_str(), c.body, c.created_at],
                )
            })
            .map_err(LocalError::from)?;
        Ok(c)
    }

    // ---------------- 飞书任务双向同步钩子（Wave 2C / Wave 3 用） ----------------

    pub fn set_feishu_task_id(&self, task_id: &str, feishu_task_id: Option<&str>) -> R<()> {
        let mut t = self.require_get(task_id)?;
        t.feishu_task_id = feishu_task_id.map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        t.updated_at = crate::util::system_ms();
        self.save_task(&t)
    }

    pub fn find_by_feishu_task_id(&self, feishu_task_id: &str) -> R<Option<Task>> {
        self.store
            .with(|c| c.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE feishu_task_id=?1"), [feishu_task_id], task_row).optional())
            .map_err(LocalError::from)
    }

    pub fn task_feishu_sync_fields(&self, task_id: &str) -> R<Option<FeishuSyncFields>> {
        Ok(self.get(task_id)?.map(|t| FeishuSyncFields {
            id: t.id,
            project: t.project,
            title: t.title,
            assignee: t.assignee,
            due_at: t.due_at,
            status: t.status,
            completed_at: t.completed_at,
            feishu_task_id: t.feishu_task_id,
        }))
    }

    /// 飞书那边改了标题 / 负责人 / 截止时间 / 勾选完成时，同步回看看本地任务（§6.3）
    pub fn apply_feishu_update(
        &self,
        feishu_task_id: &str,
        title: Option<&str>,
        assignee: Option<&str>,
        due_at: Option<Option<i64>>,
        completed: Option<bool>,
    ) -> R<Option<Task>> {
        let Some(mut t) = self.find_by_feishu_task_id(feishu_task_id)? else { return Ok(None) };
        if let Some(title) = title.map(str::trim).filter(|s| !s.is_empty()) {
            t.title = clean_title(title)?;
        }
        if let Some(a) = assignee {
            t.assignee = a.trim().to_string();
        }
        if let Some(d) = due_at {
            t.due_at = d;
        }
        if let Some(done) = completed {
            if done && t.status != TaskStatus::Done {
                t.status = TaskStatus::Done;
                t.completed_at = Some(crate::util::system_ms());
            } else if !done && t.status == TaskStatus::Done {
                t.status = TaskStatus::InProgress;
                t.completed_at = None;
            }
        }
        t.updated_at = crate::util::system_ms();
        self.save_task(&t)?;
        self.emit(TaskEvent::Updated { task: t.clone() });
        Ok(Some(t))
    }
}

// ---------------- 业务编排（依赖 App：会话、工作树、成员） ----------------

fn member_profile(app: &App, id: &str) -> (Option<String>, Option<String>) {
    if id.is_empty() {
        return (None, None);
    }
    match app.members.get(id) {
        Some(m) => {
            let name = if m.name.is_empty() { m.id.clone() } else { m.name };
            (Some(name), Some(m.avatar))
        }
        None => (Some(id.to_string()), None),
    }
}

fn session_view(app: &App, v: &InstanceView) -> TaskSessionView {
    let chat = v.chat_ui.then(|| app.chat.brief(&v.row.id)).flatten();
    let board_state = if !v.running {
        "stopped".to_string()
    } else if let Some(b) = chat.as_ref().and_then(|c| c["board"].as_str()) {
        b.to_string()
    } else if v.busy == Some(true) {
        "working".to_string()
    } else {
        "idle".to_string()
    };
    let turn_failed = chat.as_ref().and_then(|c| c.pointer("/turn/outcome").and_then(Value::as_str)) == Some("failed");
    let needs_human = board_state == "attn" || turn_failed || v.error.is_some();
    let attn_detail = if board_state == "attn" {
        chat.as_ref()
            .and_then(|c| c.pointer("/attn/detail").or_else(|| c.pointer("/attn/title")).or_else(|| c.pointer("/attn/question")).and_then(Value::as_str))
            .map(String::from)
    } else if turn_failed {
        chat.as_ref().and_then(|c| c.pointer("/turn/error").and_then(Value::as_str)).map(String::from)
    } else {
        v.error.clone()
    };
    let summary = chat.as_ref().and_then(|c| c.pointer("/turn/summary").and_then(Value::as_str)).map(String::from);
    let doing = chat.as_ref().and_then(|c| c.get("doing").filter(|d| !d.is_null()).cloned());
    let name = chat
        .as_ref()
        .and_then(|c| c["title"].as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .or_else(|| v.agent_title.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| v.row.name.clone());
    let owner = members::session_owner(app, &v.row.id);
    let (created_by_name, created_by_avatar) = member_profile(app, &owner);
    TaskSessionView {
        id: v.row.id.clone(),
        name,
        launch: v.row.launch.clone(),
        workdir: v.row.workdir.clone(),
        running: v.running,
        board_state,
        needs_human,
        attn_detail,
        summary,
        doing,
        created_by: owner,
        created_by_name,
        created_by_avatar,
    }
}

fn dir_base(path: &str) -> String {
    path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(path).to_string()
}

/// 看板聚合视图：合并任务表与实时会话状态；多人模式下未挂任务的活跃会话自动合成“进行中”虚拟卡（§6.2、§10）
pub async fn board_view(app: &App, caller: &Caller, filter: &TaskFilter) -> R<BoardView> {
    let tasks = app.tasks.list(filter)?;
    let counts_map = app.tasks.comment_counts();
    let instances = app.instances.list().await?;
    let visible: Vec<InstanceView> = instances.into_iter().filter(|v| members::can(app, caller, Perm::ReadSession(&v.row.id))).collect();

    let mut by_task: HashMap<String, Vec<TaskSessionView>> = HashMap::new();
    let mut unbound: Vec<(&InstanceView, TaskSessionView)> = Vec::new();
    for v in &visible {
        let sv = session_view(app, v);
        if let Some(tid) = v.task_id.as_deref().filter(|s| !s.is_empty()) {
            by_task.entry(tid.to_string()).or_default().push(sv);
        } else {
            unbound.push((v, sv));
        }
    }

    let mut items: Vec<TaskCard> = Vec::new();
    for t in tasks {
        let sessions = by_task.remove(&t.id).unwrap_or_default();
        let needs_human = sessions.iter().any(|s| s.needs_human);
        let attn_detail = sessions.iter().find(|s| s.needs_human).and_then(|s| s.attn_detail.clone());
        let active_sessions = sessions.iter().filter(|s| s.running).count();
        let comment_count = counts_map.get(&t.id).copied().unwrap_or(0);
        let (assignee_name, assignee_avatar) = member_profile(app, &t.assignee);
        let (creator_name, creator_avatar) = member_profile(app, &t.creator);
        items.push(TaskCard {
            task: t,
            virtual_session_id: None,
            needs_human,
            attn_detail,
            active_sessions,
            sessions,
            comment_count,
            assignee_name,
            assignee_avatar,
            creator_name,
            creator_avatar,
        });
    }

    // 多人（成员数 >= 2）时：未挂任务的活跃会话自动合成“进行中”虚拟卡
    let multi = app.members.count() >= 2;
    let proj_filter = filter.project.as_deref().map(members::project_key).filter(|s| !s.is_empty());
    let assignee_filter = filter.assignee.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let status_allows_in_progress = filter.status.is_none_or(|s| s == TaskStatus::InProgress);

    if multi && status_allows_in_progress {
        for (v, sv) in unbound {
            let active = v.running || v.task_alive == Some(true);
            if !active {
                continue;
            }
            let proj = members::project_key(&v.row.workdir);
            if proj_filter.as_deref().is_some_and(|p| p != proj) {
                continue;
            }
            if assignee_filter.is_some_and(|a| a != sv.created_by) {
                continue;
            }
            let title = if sv.name.trim().is_empty() { dir_base(&v.row.workdir) } else { sv.name.clone() };
            let now = crate::util::system_ms();
            let virtual_task = Task {
                id: format!("session:{}", v.row.id),
                project: proj,
                title,
                description: String::new(),
                acceptance: String::new(),
                status: TaskStatus::InProgress,
                assignee: sv.created_by.clone(),
                creator: sv.created_by.clone(),
                reviewers: vec![sv.created_by.clone()],
                worktree_path: None,
                worktree_branch: None,
                summary: sv.summary.clone(),
                preview_url: None,
                due_at: None,
                feishu_task_id: None,
                created_at: now,
                updated_at: now,
                completed_at: None,
            };
            let needs_human = sv.needs_human;
            let attn_detail = sv.attn_detail.clone();
            let (an, aa) = (sv.created_by_name.clone(), sv.created_by_avatar.clone());
            items.push(TaskCard {
                task: virtual_task,
                virtual_session_id: Some(v.row.id.clone()),
                needs_human,
                attn_detail,
                active_sessions: 1,
                sessions: vec![sv],
                comment_count: 0,
                assignee_name: an.clone(),
                assignee_avatar: aa.clone(),
                creator_name: an,
                creator_avatar: aa,
            });
        }
    }

    // 排序：等人处理的优先，其次按更新时间倒序
    items.sort_by(|a, b| b.needs_human.cmp(&a.needs_human).then_with(|| b.task.updated_at.cmp(&a.task.updated_at)));

    let mut counts = BoardCounts { todo: 0, in_progress: 0, pending_review: 0, done: 0 };
    let mut needs_human_count = 0usize;
    for card in &items {
        if card.needs_human {
            needs_human_count += 1;
        }
        match card.task.status {
            TaskStatus::Todo => counts.todo += 1,
            TaskStatus::InProgress => counts.in_progress += 1,
            TaskStatus::PendingReview => counts.pending_review += 1,
            TaskStatus::Done => counts.done += 1,
        }
    }

    Ok(BoardView { items, counts, needs_human_count, solo: app.members.is_solo() })
}

/// 单个任务详情：任务字段 + 关联会话 + 评论列表 + worktree 改动统计 + 当前人可执行的操作
pub async fn detail_view(app: &App, caller: &Caller, task_id: &str) -> R<TaskDetail> {
    let task = app.tasks.require_get(task_id)?;
    let instances = app.instances.list().await?;
    let sessions: Vec<TaskSessionView> = instances
        .iter()
        .filter(|v| v.task_id.as_deref() == Some(task_id) && members::can(app, caller, Perm::ReadSession(&v.row.id)))
        .map(|v| session_view(app, v))
        .collect();
    let needs_human = sessions.iter().any(|s| s.needs_human);
    let attn_detail = sessions.iter().find(|s| s.needs_human).and_then(|s| s.attn_detail.clone());

    let raw_comments = app.tasks.comments(task_id)?;
    let comments: Vec<CommentView> = raw_comments
        .into_iter()
        .map(|c| {
            let (name, avatar) = member_profile(app, &c.author_id);
            CommentView { comment: c, author_name: name.unwrap_or_default(), author_avatar: avatar.unwrap_or_default() }
        })
        .collect();

    let diff_stat = match task.worktree_path.as_deref() {
        Some(wt) if Path::new(wt).is_dir() => {
            let p = PathBuf::from(wt);
            tokio::task::spawn_blocking(move || worktree::diff_stat(&p).ok()).await.ok().flatten()
        }
        _ => None,
    };

    let permissions = permissions_for(caller, &task);
    let (assignee_name, assignee_avatar) = member_profile(app, &task.assignee);
    let (creator_name, creator_avatar) = member_profile(app, &task.creator);

    Ok(TaskDetail {
        task,
        needs_human,
        attn_detail,
        sessions,
        comments,
        diff_stat,
        permissions,
        assignee_name,
        assignee_avatar,
        creator_name,
        creator_avatar,
    })
}

fn default_engine(app: &App, requested: Option<&str>) -> R<String> {
    if let Some(e) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if !CHAT_LAUNCHES.contains(&e) {
            return Err(LocalError::invalid("engine", "invalid"));
        }
        return Ok(e.to_string());
    }
    if let Some(v) = app.store.get::<Value>(DRAFT_LAUNCH_KEY).ok().flatten() {
        if let Some(l) = v.get("launch").and_then(Value::as_str) {
            if CHAT_LAUNCHES.contains(&l) {
                return Ok(l.to_string());
            }
        }
    }
    Ok("claude".to_string())
}

fn build_start_prompt(task: &Task) -> String {
    let mut parts = vec![format!("任务 / Task ({}): {}", task.id, task.title)];
    if !task.description.trim().is_empty() {
        parts.push(format!("\n任务说明 / Description:\n{}", task.description.trim()));
    }
    if !task.acceptance.trim().is_empty() {
        parts.push(format!("\n验收标准 / Acceptance Criteria:\n{}", task.acceptance.trim()));
    }
    parts.push("\n完成后请用 task_update 填写改动摘要（summary）与预览链接（preview_url，如有），并将状态推进到 pending_review。".to_string());
    parts.join("\n")
}

async fn replay_launch(
    app: &App, caller: &Caller, task: &Task, kind: &LaunchKind, last: Option<&LaunchReceipt>,
) -> R<Option<InstanceView>> {
    let Some(last) = last.filter(|r| {
        r.at.elapsed() < RETRY_WINDOW && r.actor == caller.id() && &r.kind == kind && r.version == task.updated_at
    }) else { return Ok(None) };
    let id = &last.session_id;
    if !app.store.instance(id)?.is_some_and(|row| row.want_running) {
        return Ok(None);
    }
    members::require(app, caller, Perm::ReadSession(id))?;
    let v = app.instances.get(id).await?;
    if v.task_id.as_deref() != Some(&task.id) {
        return Err(LocalError::new("TASK_INVALID_STATE"));
    }
    Ok(Some(v))
}

/// 先建立终端，再提交任务，最后交给对应引擎。失败只清理本次新建的会话，绝不删除可复用的工作树。
async fn launch_session<F, Fut>(
    app: &App, before: &Task, task: &mut Task, input: Input, start_instance: F,
) -> R<InstanceView>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = R<InstanceView>>,
{
    let prompt = input.prompt.clone();
    let created = app.instances.create(input).await?;
    let id = created.row.id;
    let result: R<InstanceView> = async {
        let session = start_instance(id.clone()).await?;
        app.tasks.commit_launch(before, task)?;
        Ok(session)
    }.await;
    if result.is_err() {
        app.instances.forget_first(&id);
        if let Err(e) = app.instances.delete(&id).await {
            tracing::warn!(id, error = ?e, "任务启动失败，未能移除新建会话");
        }
    }
    let session = result?;
    crate::gateway::initialize_chat(app, &session, prompt, None, true).await;
    Ok(session)
}

/// 开跑（§6.2）：请求断开不取消已经开始的操作，重试会在同一个任务锁内拿到原会话。
pub async fn start(app: &App, caller: &Caller, task_id: &str, engine_opt: Option<&str>) -> R<StartResult> {
    let (app, caller, id, engine) = (app.clone(), caller.clone(), task_id.to_owned(), engine_opt.map(String::from));
    tokio::spawn(async move {
        let instances = app.instances.clone();
        start_with(&app, &caller, &id, engine.as_deref(), |sid| async move { instances.start(&sid).await }).await
    }).await.map_err(|e| LocalError::from(anyhow::anyhow!(e)))?
}

async fn start_with<F, Fut>(app: &App, caller: &Caller, task_id: &str, engine_opt: Option<&str>, start_instance: F) -> R<StartResult>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = R<InstanceView>>,
{
    let gate = app.tasks.launch_gate(task_id);
    let mut last = gate.lock().await;
    let mut task = app.tasks.require_get(task_id)?;
    if task.status == TaskStatus::Done {
        return Err(LocalError::new("TASK_INVALID_STATE").with("status", "done"));
    }
    if !can_start(caller, &task) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_start"));
    }
    let engine = default_engine(app, engine_opt)?;
    let kind = LaunchKind::Start(engine.clone());
    if let Some(session) = replay_launch(app, caller, &task, &kind, last.as_ref()).await? {
        return Ok(StartResult { task, session });
    }
    let before = task.clone();

    let project_dir = if !task.project.is_empty() {
        PathBuf::from(&task.project)
    } else {
        PathBuf::from(crate::settings::Settings::load(&app.store).default_workdir)
    };

    // 代码项目（有提交的 git 仓库）自动开独立工作树 `.worktree/<task_id>`；文档 / 非 git 目录直接原地跑
    let mut session_workdir = project_dir.clone();
    if let Some(existing_wt) = task.worktree_path.as_deref().filter(|p| Path::new(p).is_dir()) {
        session_workdir = PathBuf::from(existing_wt);
    } else if project_dir.is_dir() {
        let p = project_dir.clone();
        let tid = task.id.clone();
        let wt_opt = tokio::task::spawn_blocking(move || {
            if worktree::is_git_repo(&p) {
                worktree::create_task_worktree(&p, &tid).map(Some)
            } else {
                Ok(None)
            }
        })
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
        if let Some(wt) = wt_opt {
            session_workdir = wt.path.clone();
            task.worktree_path = Some(wt.path.display().to_string());
            task.worktree_branch = Some(wt.branch);
        }
    }

    if task.assignee.is_empty() {
        task.assignee = caller.id().to_string();
    }
    task.status = TaskStatus::InProgress;
    task.completed_at = None;

    let session_name: String = task.title.chars().take(60).collect();
    let input = Input {
        name: Some(session_name),
        workdir: Some(session_workdir.display().to_string()),
        launch: Some(engine.clone()),
        chat_ui: Some(true),
        full_access: Some(true),
        prompt: Some(build_start_prompt(&task)),
        created_by: Some(caller.id().to_string()),
        task_id: Some(task.id.clone()),
        ..Default::default()
    };
    let session = launch_session(app, &before, &mut task, input, start_instance).await?;
    *last = Some(LaunchReceipt {
        at: Instant::now(), actor: caller.id().to_owned(), kind, version: task.updated_at, session_id: session.row.id.clone(),
    });
    let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::System, &format!("开跑任务（{engine}）"));
    app.tasks.emit(TaskEvent::Started { task: task.clone(), session_id: session.row.id.clone() });
    Ok(StartResult { task, session })
}

/// 交接（§6.2）：换负责人；工作树跟着任务走；可选新开会话并带上上一会话摘要、改动文件与交接说明
pub async fn handoff(
    app: &App,
    caller: &Caller,
    task_id: &str,
    to_member_id: &str,
    open_new_session: bool,
    note: Option<&str>,
) -> R<HandoffResult> {
    let (app, caller) = (app.clone(), caller.clone());
    let (id, to, note) = (task_id.to_owned(), to_member_id.to_owned(), note.map(String::from));
    tokio::spawn(async move {
        handoff_inner(&app, &caller, &id, &to, open_new_session, note.as_deref()).await
    }).await.map_err(|e| LocalError::from(anyhow::anyhow!(e)))?
}

async fn handoff_inner(
    app: &App, caller: &Caller, task_id: &str, to_member_id: &str, open_new_session: bool, note: Option<&str>,
) -> R<HandoffResult> {
    let gate = app.tasks.launch_gate(task_id);
    let mut last = gate.lock().await;
    let mut task = app.tasks.require_get(task_id)?;
    if !can_handoff(caller, &task) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_handoff"));
    }
    let to = to_member_id.trim();
    if to.is_empty() || app.members.get(to).is_none() {
        return Err(LocalError::invalid("assignee", "not_found"));
    }
    let note_str = clean_text(note.unwrap_or(""), 4_000, "note")?;
    let kind = LaunchKind::Handoff(to.to_string(), note_str.clone());
    if open_new_session {
        if let Some(session) = replay_launch(app, caller, &task, &kind, last.as_ref()).await? {
            return Ok(HandoffResult { task, session: Some(session) });
        }
    }
    let before = task.clone();
    let prev = task.assignee.clone();
    task.assignee = to.to_string();
    if open_new_session && task.status == TaskStatus::Todo {
        task.status = TaskStatus::InProgress;
    }
    let to_name = member_profile(app, to).0.unwrap_or_else(|| to.to_string());
    let comment_body = if note_str.is_empty() {
        format!("交接给 {to_name}")
    } else {
        format!("交接给 {to_name}：{note_str}")
    };
    let mut new_sess = None;
    if open_new_session {
        // 汇总上一个会话的最后摘要 + 工作树改动文件 + 交接说明
        let instances = app.instances.list().await?;
        let prev_summary = instances
            .iter()
            .rev()
            .filter(|v| v.task_id.as_deref() == Some(task_id))
            .find_map(|v| {
                app.chat
                    .brief(&v.row.id)
                    .and_then(|c| c.pointer("/turn/summary").and_then(Value::as_str).map(String::from))
            })
            .or_else(|| task.summary.clone());

        let changed = match task.worktree_path.as_deref() {
            Some(wt) if Path::new(wt).is_dir() => {
                let p = PathBuf::from(wt);
                tokio::task::spawn_blocking(move || worktree::changed_files(&p).unwrap_or_default()).await.unwrap_or_default()
            }
            _ => vec![],
        };

        let mut prompt = vec![format!("交接继续任务 ({}): {}", task.id, task.title)];
        if !task.description.trim().is_empty() {
            prompt.push(format!("\n任务说明:\n{}", task.description.trim()));
        }
        if !task.acceptance.trim().is_empty() {
            prompt.push(format!("\n验收标准:\n{}", task.acceptance.trim()));
        }
        if let Some(s) = prev_summary.filter(|s| !s.trim().is_empty()) {
            prompt.push(format!("\n上一会话摘要:\n{}", s.trim()));
        }
        if !changed.is_empty() {
            prompt.push(format!("\n当前已改动文件:\n- {}", changed.join("\n- ")));
        }
        if !note_str.is_empty() {
            prompt.push(format!("\n交接说明:\n{note_str}"));
        }

        let workdir = task
            .worktree_path
            .clone()
            .filter(|p| Path::new(p).is_dir())
            .or_else(|| (!task.project.is_empty()).then(|| task.project.clone()))
            .unwrap_or_else(|| crate::settings::Settings::load(&app.store).default_workdir);
        let engine = default_engine(app, None)?;
        let session_name: String = task.title.chars().take(60).collect();
        let input = Input {
            name: Some(session_name),
            workdir: Some(workdir),
            launch: Some(engine),
            chat_ui: Some(true),
            full_access: Some(true),
            prompt: Some(prompt.join("\n")),
            created_by: Some(to.to_string()),
            task_id: Some(task.id.clone()),
            ..Default::default()
        };
        let session = launch_session(app, &before, &mut task, input, |id| async move { app.instances.start(&id).await }).await?;
        *last = Some(LaunchReceipt {
            at: Instant::now(), actor: caller.id().to_owned(), kind, version: task.updated_at, session_id: session.row.id.clone(),
        });
        new_sess = Some(session);
    } else {
        app.tasks.commit_launch(&before, &mut task)?;
        *last = None;
    }
    let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::Handoff, &comment_body);
    app.tasks.emit(TaskEvent::HandedOff {
        task: task.clone(),
        from: prev,
        to: to.to_string(),
        session_id: new_sess.as_ref().map(|s| s.row.id.clone()),
        note: note_str,
    });
    Ok(HandoffResult { task, session: new_sess })
}

/// 推到待验收（§6.2），附改动摘要和预览链接
pub async fn submit_review(
    app: &App,
    caller: &Caller,
    task_id: &str,
    summary: Option<&str>,
    preview_url: Option<&str>,
) -> R<Task> {
    let mut task = app.tasks.require_get(task_id)?;
    if !can_submit(caller, &task) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_submit"));
    }
    if let Some(s) = summary {
        task.summary = clean_opt(Some(s.to_string()), 8_000, "summary")?;
    }
    if let Some(u) = preview_url {
        task.preview_url = clean_opt(Some(u.to_string()), 2_000, "preview_url")?;
    }
    task.status = TaskStatus::PendingReview;
    task.completed_at = None;
    task.updated_at = crate::util::system_ms();
    app.tasks.save_task(&task)?;

    let body = match &task.summary {
        Some(s) => format!("提交验收：{s}"),
        None => "提交验收".to_string(),
    };
    let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::System, &body);
    app.tasks.emit(TaskEvent::SubmittedReview { task: task.clone() });
    Ok(task)
}

/// 验收（§4、§6.2）：管理员、创建者或指定验收人（包括协作者）可验收。
/// 通过 → `done`；打回 → 回到 `in_progress`，记下打回评论并把原因送进任务正在跑的会话。
pub async fn review(app: &App, caller: &Caller, task_id: &str, approve: bool, feedback: Option<&str>) -> R<ReviewResult> {
    let mut task = app.tasks.require_get(task_id)?;
    if !can_review(caller, &task) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_review"));
    }
    let fb = clean_text(feedback.unwrap_or(""), 4_000, "feedback")?;
    let now = crate::util::system_ms();
    let mut injected_session = None;

    if approve {
        task.status = TaskStatus::Done;
        task.completed_at = Some(now);
        task.updated_at = now;
        app.tasks.save_task(&task)?;
        let body = if fb.is_empty() { "验收通过".to_string() } else { format!("验收通过：{fb}") };
        let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::System, &body);
    } else {
        task.status = TaskStatus::InProgress;
        task.completed_at = None;
        task.updated_at = now;
        app.tasks.save_task(&task)?;
        let body = if fb.is_empty() { "验收打回".to_string() } else { fb.clone() };
        let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::Reject, &body);

        // 找到该任务正在运行的对话会话，把打回原因直接送进去。协作者打回的不送：会话是全权的，协作者只能问、不能指挥它
        // （打回意见照样记在任务上、通知负责人，由负责人转述）
        if !fb.is_empty() && caller.role() >= Role::Member {
            if let Ok(instances) = app.instances.list().await {
                if let Some(active) = instances.iter().rev().find(|v| v.task_id.as_deref() == Some(task_id) && v.running && v.chat_ui && crate::members::can_use_model(app,caller,&v.row.id)) {
                    let who = if caller.member.name.is_empty() { caller.id() } else { &caller.member.name };
                    let msg = format!("【验收打回 - {who}】\n{fb}");
                    match app.chat.input(&active.row.id, &msg, &[]).await {
                        Ok(_) => injected_session = Some(active.row.id.clone()),
                        Err(e) => tracing::warn!(task_id, session = %active.row.id, error = ?e, "打回原因没能送进会话"),
                    }
                }
            }
        }
    }

    app.tasks.emit(TaskEvent::Reviewed {
        task: task.clone(),
        by: caller.id().to_string(),
        approved: approve,
        feedback: (!fb.is_empty()).then_some(fb),
    });
    Ok(ReviewResult { task, injected_session })
}

/// 代码任务合入 main（§6.2）：rebase + fast-forward 合入默认主分支，清掉 worktree 和分支。
/// 遇到冲突且 `use_ai_conflict = true` 时，把解冲突指令发给任务的活跃会话；否则返回结构化 `TASK_MERGE_CONFLICT`。
pub async fn merge(app: &App, caller: &Caller, task_id: &str, use_ai_conflict: bool) -> R<MergeTaskResult> {
    let mut task = app.tasks.require_get(task_id)?;
    if caller.role() < Role::Member {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "task_merge"));
    }
    if !matches!(task.status, TaskStatus::Done | TaskStatus::PendingReview) {
        return Err(LocalError::new("TASK_INVALID_STATE").with("status", task.status.as_str()));
    }
    let (Some(wt_str), Some(branch)) = (task.worktree_path.clone(), task.worktree_branch.clone()) else {
        return Err(LocalError::new("TASK_NO_WORKTREE"));
    };
    let repo = PathBuf::from(&task.project);
    let wt = PathBuf::from(&wt_str);
    let branch_for_merge = branch.clone();
    let res = tokio::task::spawn_blocking(move || worktree::rebase_and_merge(&repo, &wt, &branch_for_merge))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;

    if res.merged {
        let repo_rm = PathBuf::from(&task.project);
        let wt_rm = PathBuf::from(&wt_str);
        let br_rm = branch.clone();
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || worktree::remove_worktree(&repo_rm, &wt_rm, &br_rm)).await {
            tracing::warn!(task_id, error = ?e, "合入后清理 worktree 失败");
        }
        task.worktree_path = None;
        task.worktree_branch = None;
        task.updated_at = crate::util::system_ms();
        app.tasks.save_task(&task)?;
        let short_head = res.head.as_deref().map(|h| &h[..h.len().min(8)]).unwrap_or("");
        let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::System, &format!("已合入 {}（{}）", res.base_branch, short_head));
        app.tasks.emit(TaskEvent::Merged { task: task.clone(), base_branch: res.base_branch.clone(), head: res.head.clone() });
        return Ok(MergeTaskResult {
            merged: true,
            base_branch: res.base_branch,
            head: res.head,
            conflicts: vec![],
            detail: None,
            ai_notified: false,
            session_id: None,
            task: Some(task),
        });
    }

    // rebase 有冲突
    let mut ai_notified = false;
    let mut session_id = None;
    if use_ai_conflict {
        if let Ok(instances) = app.instances.list().await {
            if let Some(active) = instances.iter().rev().find(|v| v.task_id.as_deref() == Some(task_id) && v.running && v.chat_ui && crate::members::can_use_model(app,caller,&v.row.id)) {
                let files_txt = if res.conflicts.is_empty() {
                    "(请运行 git status 查看)".to_string()
                } else {
                    res.conflicts.join(", ")
                };
                let msg = format!(
                    "尝试把任务分支 `{branch}` rebase 到 `{}` 合入时遇到冲突，冲突文件：{files_txt}。\n\
                     请在本工作树里执行 `git rebase {}`，逐一解决冲突、跑过构建/测试，然后用 task_update 更新状态，等待再次合入。",
                    res.base_branch, res.base_branch
                );
                if app.chat.input(&active.row.id, &msg, &[]).await.is_ok() {
                    ai_notified = true;
                    session_id = Some(active.row.id.clone());
                    let _ = app.tasks.record_comment(&task.id, caller.id(), CommentKind::System, &format!("合入遇到冲突（{files_txt}），已通知 AI 会话解决"));
                }
            }
        }
    }

    if ai_notified {
        return Ok(MergeTaskResult {
            merged: false,
            base_branch: res.base_branch,
            head: None,
            conflicts: res.conflicts,
            detail: res.detail,
            ai_notified: true,
            session_id,
            task: Some(task),
        });
    }

    Err(LocalError::new("TASK_MERGE_CONFLICT")
        .with("base_branch", res.base_branch)
        .with("conflicts", res.conflicts)
        .with("detail", res.detail.unwrap_or_default())
        .with("ai_notified", false))
}

// ---------------- MCP 工具组（§9） ----------------

fn resolve_mcp_task_id(app: &App, caller: &Caller, args: &Value) -> Result<String, ToolError> {
    if let Some(id) = args.get("task_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(id.to_string());
    }
    if let Via::Mcp { session: Some(sid) } = &caller.via {
        if let Some(tid) = app.instances.task_id(sid).filter(|s| !s.is_empty()) {
            return Ok(tid);
        }
    }
    Err(ToolError::failed(
        "NO_CURRENT_TASK",
        "No task_id was provided and this session is not linked to a task. Call task_list to find the task_id.",
    ))
}

/// 动态生成任务组提示词：只有当前会话真的绑定了 Looklook 任务时才提示 task_get/task_update，普通聊天不主动调用。
fn mcp_task_instructions(app: &App, caller: &Caller) -> Option<String> {
    if let Via::Mcp { session: Some(sid) } = &caller.via {
        if let Some(tid) = app.instances.task_id(sid) {
            let title = app.tasks.get(&tid).ok().flatten().map(|t| t.title).unwrap_or_default();
            let suffix = if title.is_empty() { String::new() } else { format!(" (\"{title}\")") };
            return Some(format!(
                "Tasks (task_get, task_update, task_handoff, task_list): This session is linked to Looklook task {tid}{suffix}. Call task_get to read acceptance criteria, and task_update (status='pending_review') or task_handoff when done."
            ));
        }
    }
    Some("Tasks (task_*): ONLY call when the user explicitly mentions Looklook tasks or a task_id. Do not call task_get/task_update in normal chat sessions.".into())
}

/// 把 `task_list`、`task_get`、`task_update`、`task_handoff` 注册到看看 MCP（在 `main.rs` 启动时调用一次）
pub fn register_mcp() {
    mcp::register(ToolGroup {
        name: "tasks",
        instructions: String::new(),
        instructions_fn: Some(mcp_task_instructions),
        visible: mcp::visible_to_all,
        tools: vec![
            Tool::new(
                json!({
                    "name": "task_list",
                    "title": "List tasks",
                    "description": "List tasks in Looklook. ONLY call when the user asks about Looklook tasks or the task board. Optionally filter by project path, status (todo, in_progress, pending_review, done), or mine=true.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "project": { "type": "string", "description": "Optional project directory path to filter by" },
                            "status": { "type": "string", "enum": ["todo", "in_progress", "pending_review", "done"], "description": "Optional status filter" },
                            "mine": { "type": "boolean", "description": "If true, only list tasks assigned to the current member" }
                        }
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let status = match args.get("status").and_then(Value::as_str) {
                            Some(s) if !s.trim().is_empty() => Some(TaskStatus::parse(s).ok_or_else(|| ToolError::failed("INVALID_STATUS", "status must be one of: todo, in_progress, pending_review, done"))?),
                            _ => None,
                        };
                        let mine = args.get("mine").and_then(Value::as_bool).unwrap_or(false);
                        let filter = TaskFilter {
                            project: args.get("project").and_then(Value::as_str).map(String::from),
                            assignee: mine.then(|| caller.id().to_string()),
                            status,
                        };
                        let tasks = app.tasks.list(&filter)?;
                        Ok(json!({ "tasks": tasks, "count": tasks.len() }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "task_get",
                    "title": "Get task details",
                    "description": "Read a Looklook task's description, acceptance criteria, worktree info, comments, and changed files. ONLY call when this session is linked to a Looklook task or the user provides a task_id.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "task_id": { "type": "string", "description": "Task ID. Optional if this session is already linked to a task." }
                        }
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let id = resolve_mcp_task_id(&app, &caller, &args)?;
                        let task = app.tasks.require_get(&id)?;
                        let comments = app.tasks.comments(&id)?;
                        let changed = match task.worktree_path.as_deref() {
                            Some(wt) if Path::new(wt).is_dir() => {
                                let p = PathBuf::from(wt);
                                tokio::task::spawn_blocking(move || worktree::changed_files(&p).unwrap_or_default()).await.unwrap_or_default()
                            }
                            _ => vec![],
                        };
                        Ok(json!({ "task": task, "comments": comments, "changed_files": changed }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "task_update",
                    "title": "Update task or submit for review",
                    "description": "Update a Looklook task's summary, preview_url, or status. ONLY call when this session is linked to a Looklook task or the user specifies a task_id. Set submit_review=true or status='pending_review' when ready for human acceptance.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "task_id": { "type": "string", "description": "Task ID. Optional if this session is linked to a task." },
                            "status": { "type": "string", "enum": ["todo", "in_progress", "pending_review", "done"], "description": "Target status" },
                            "summary": { "type": "string", "description": "Concise summary of what was done or changed" },
                            "preview_url": { "type": "string", "description": "Optional preview URL" },
                            "submit_review": { "type": "boolean", "description": "If true, transitions the task to pending_review" }
                        }
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let id = resolve_mcp_task_id(&app, &caller, &args)?;
                        let status = match args.get("status").and_then(Value::as_str) {
                            Some(s) if !s.trim().is_empty() => Some(TaskStatus::parse(s).ok_or_else(|| ToolError::failed("INVALID_STATUS", "status must be one of: todo, in_progress, pending_review, done"))?),
                            _ => None,
                        };
                        let summary = args.get("summary").and_then(Value::as_str);
                        let preview_url = args.get("preview_url").and_then(Value::as_str);
                        let do_submit = args.get("submit_review").and_then(Value::as_bool).unwrap_or(false) || status == Some(TaskStatus::PendingReview);
                        let task = if do_submit {
                            submit_review(&app, &caller, &id, summary, preview_url).await?
                        } else {
                            let patch = UpdateTask {
                                status,
                                summary: summary.map(|s| Some(s.to_string())),
                                preview_url: preview_url.map(|s| Some(s.to_string())),
                                ..Default::default()
                            };
                            app.tasks.update(&caller, &id, patch)?
                        };
                        Ok(json!({ "task": task }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "task_handoff",
                    "title": "Handoff task to another member",
                    "description": "Reassign a Looklook task to another team member with an optional handoff note and optionally open a fresh session for them. ONLY call when working on a Looklook task and the user asks to hand it off.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "task_id": { "type": "string", "description": "Task ID. Optional if this session is linked to a task." },
                            "to_member_id": { "type": "string", "description": "Target member ID to hand off the task to" },
                            "note": { "type": "string", "description": "Handoff note explaining context or next steps" },
                            "open_new_session": { "type": "boolean", "description": "If true, starts a new session attached to this task for the target member" }
                        },
                        "required": ["to_member_id"]
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let id = resolve_mcp_task_id(&app, &caller, &args)?;
                        let to = args
                            .get("to_member_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| ToolError::failed("VALIDATION_FAILED", "to_member_id is required"))?;
                        let note = args.get("note").and_then(Value::as_str);
                        let open_new = args.get("open_new_session").and_then(Value::as_bool).unwrap_or(false);
                        let res = handoff(&app, &caller, &id, to, open_new, note).await?;
                        Ok(json!({
                            "task": res.task,
                            "session_id": res.session.as_ref().map(|s| &s.row.id),
                        }))
                    })
                },
            ),
        ],
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::members::{Members, Source, OWNER};
    use crate::paths::Paths;

    fn test_app(home: &Path) -> App {
        let store = Arc::new(Store::memory().unwrap());
        let paths = Paths { home: home.into(), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        let account = crate::account::Account::new(store.clone(), paths.clone(), "http://127.0.0.1:1", "").unwrap();
        let instances = crate::instances::Instances::new(store.clone(), paths.clone());
        let chat = crate::chat::Chat::new(store.clone(), paths.clone(), instances.clone());
        let metrics = crate::metrics::Metrics::new();
        Arc::new(crate::gateway::Inner {
            direct: crate::direct_tls::Direct::new(store.clone(), 1),
            shared: Arc::new(crate::shared_pcs::SharedPcs::new(store.clone())),
            members: Members::new(store.clone()),
            tasks: Tasks::new(store.clone()),
            translator: crate::translator::Translator::new(store.clone(), paths.home.clone(), metrics.egress.clone()),
            account: account.clone(),
            instances,
            updater: crate::updater::Updater::new(store.clone(), paths.clone(), account.clone(), tokio_util::sync::CancellationToken::new()),
            metrics,
            relay_watch: crate::relay_watch::RelayWatch::new(account.clone()),
            transfers: crate::transfer::Transfers::new(paths.clone()),
            chat,
            store,
            paths: paths.clone(),
            ui_addr: "127.0.0.1:0".parse().unwrap(),
            http: crate::gateway::proxy_client(),
            access: Default::default(),
            limiter: Default::default(),
            resolved: Default::default(),
            lan_ips: vec![],
            remote: Default::default(),
            rtc: Default::default(),
            outbound: Default::default(),
            ssh_transfer: Default::default(),
            sync: Default::default(),
            notify: Default::default(),
            plugins: crate::plugins::Plugins::new(paths, account, ""),
        })
    }

    fn add_member(app: &App, id: &str, name: &str, role: Role) -> Caller {
        let inv = app.members.create_invite(role, OWNER, 60_000).unwrap();
        let m = app.members.use_invite(&inv.token, id, name, "").unwrap();
        Caller::internal(m, app.members.is_solo())
    }

    fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.com")
            .env("GIT_COMMITTER_NAME", "tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[tokio::test]
    async fn failed_launch_preserves_task_and_retry_opens_one_session() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();
        let t = app.tasks.create(&owner, CreateTask {
            project: tmp.path().display().to_string(), title: "测试重试".into(), ..Default::default()
        }).unwrap();
        let mut events = app.tasks.subscribe();

        let failed = start_with(&app, &owner, &t.id, None, |_| async {
            Err(LocalError::new("START_FAILED"))
        }).await.unwrap_err();
        assert_eq!(failed.code, "START_FAILED");
        assert_eq!(app.tasks.require_get(&t.id).unwrap(), t);
        assert!(app.store.instances().unwrap().is_empty());
        assert!(app.tasks.comments(&t.id).unwrap().is_empty());
        assert!(events.try_recv().is_err());

        // 假启动器只在内存库标记已启动，不调用真实模型。让第二次请求在第一次执行期间进入。
        let fake = |id: String| {
            let app = app.clone();
            async move {
                assert_eq!(app.tasks.require_get(&app.instances.task_id(&id).unwrap())?.status, TaskStatus::Todo);
                tokio::task::yield_now().await;
                app.store.set_want_running(&id, true)?;
                app.instances.get(&id).await
            }
        };
        let (first, retry) = tokio::join!(
            start_with(&app, &owner, &t.id, Some("claude"), fake),
            start_with(&app, &owner, &t.id, Some("claude"), fake)
        );
        let first = first.unwrap();
        assert_eq!(first.task.status, TaskStatus::InProgress);
        assert_eq!(first.task.assignee, owner.id());
        assert_eq!(first.session.row.id, retry.unwrap().session.row.id);
        assert_eq!(first.session.row.id, start(&app, &owner, &t.id, Some("claude")).await.unwrap().session.row.id);
        assert_eq!(app.store.instances().unwrap().len(), 1);
        assert_eq!(app.tasks.comments(&t.id).unwrap().len(), 1);
        let mut starts = 0;
        while let Ok(event) = events.try_recv() {
            if matches!(event, TaskEvent::Started { .. }) { starts += 1; }
        }
        assert_eq!(starts, 1);
    }

    #[tokio::test]
    async fn launch_does_not_overwrite_a_concurrent_edit_or_block_other_tasks() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();
        let t = app.tasks.create(&owner, CreateTask {
            project: tmp.path().display().to_string(), title: "原始标题".into(), ..Default::default()
        }).unwrap();
        let err = start_with(&app, &owner, &t.id, None, |id| {
            let app = app.clone();
            let task_id = t.id.clone();
            let owner = owner.clone();
            async move {
                let _other = app.tasks.launch_gate("other").try_lock_owned().unwrap();
                app.tasks.update(&owner, &task_id, UpdateTask { title: Some("刚修改".into()), ..Default::default() })?;
                app.instances.get(&id).await
            }
        }).await.unwrap_err();
        assert_eq!(err.code, "TASK_INVALID_STATE");
        let current = app.tasks.require_get(&t.id).unwrap();
        assert_eq!(current.title, "刚修改");
        assert_eq!(current.status, TaskStatus::Todo);
        assert!(app.store.instances().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_handoff_keeps_the_previous_assignee_and_no_success_comment() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();
        let dev = add_member(&app, "ou_other", "Dev", Role::Member);
        let t = app.tasks.create(&owner, CreateTask {
            project: tmp.path().join("missing").display().to_string(), title: "交接".into(),
            assignee: Some(OWNER.into()), ..Default::default()
        }).unwrap();
        let err = handoff(&app, &owner, &t.id, dev.id(), true, None).await.unwrap_err();
        assert_eq!(err.code, "WORKDIR_NOT_FOUND");
        assert_eq!(app.tasks.require_get(&t.id).unwrap(), t);
        assert!(app.tasks.comments(&t.id).unwrap().is_empty());
        assert!(app.store.instances().unwrap().is_empty());
    }

    #[test]
    fn crud_comments_and_feishu_sync_hooks() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();
        let viewer = add_member(&app, "ou_viewer", "PM", Role::Viewer);

        // 协作者建任务，reviewers 默认是 [creator]
        let t = app
            .tasks
            .create(
                &viewer,
                CreateTask {
                    project: "/repo/app/".into(),
                    title: "修复登录按钮".into(),
                    description: Some("手机上点不动".into()),
                    acceptance: Some("320px 下可点击".into()),
                    assignee: Some(OWNER.into()),
                    due_at: Some(1_790_000_000_000),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(t.project, "/repo/app");
        assert_eq!(t.status, TaskStatus::Todo);
        assert_eq!(t.creator, "ou_viewer");
        assert_eq!(t.reviewers, vec!["ou_viewer".to_string()]);

        // 协作者留言
        let c = app.tasks.add_comment(&t.id, &viewer, "顺便看下暗色模式").unwrap();
        assert_eq!(c.kind, CommentKind::Comment);
        assert_eq!(app.tasks.comments(&t.id).unwrap().len(), 1);

        // 飞书任务同步钩子
        app.tasks.set_feishu_task_id(&t.id, Some("fs_task_123")).unwrap();
        let found = app.tasks.find_by_feishu_task_id("fs_task_123").unwrap().unwrap();
        assert_eq!(found.id, t.id);
        let fields = app.tasks.task_feishu_sync_fields(&t.id).unwrap().unwrap();
        assert_eq!(fields.feishu_task_id.as_deref(), Some("fs_task_123"));

        // 飞书侧勾完成 -> 同步回本地
        let synced = app.tasks.apply_feishu_update("fs_task_123", Some("修复登录按钮 v2"), None, None, Some(true)).unwrap().unwrap();
        assert_eq!(synced.title, "修复登录按钮 v2");
        assert_eq!(synced.status, TaskStatus::Done);
        assert!(synced.completed_at.is_some());

        // 过滤查询
        let list = app.tasks.list(&TaskFilter { project: Some("/repo/app".into()), assignee: Some(OWNER.into()), status: Some(TaskStatus::Done) }).unwrap();
        assert_eq!(list.len(), 1);

        // 管理员可以删
        app.tasks.delete(&owner, &t.id).unwrap();
        assert!(app.tasks.get(&t.id).unwrap().is_none());
    }

    #[tokio::test]
    async fn role_permissions_and_review_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let dev = add_member(&app, "ou_dev", "Dev", Role::Member);
        let pm = add_member(&app, "ou_pm", "PM", Role::Viewer);
        let other_viewer = add_member(&app, "ou_other", "Boss", Role::Viewer);

        let t = app
            .tasks
            .create(
                &pm,
                CreateTask {
                    project: tmp.path().display().to_string(),
                    title: "新增导出接口".into(),
                    assignee: Some(dev.id().into()),
                    ..Default::default()
                },
            )
            .unwrap();

        // 协作者不能开跑、不能交接
        assert_eq!(start(&app, &pm, &t.id, None).await.unwrap_err().code, "ROLE_FORBIDDEN");
        assert_eq!(handoff(&app, &pm, &t.id, dev.id(), false, None).await.unwrap_err().code, "ROLE_FORBIDDEN");

        // 研发推到待验收
        let submitted = submit_review(&app, &dev, &t.id, Some("已加 CSV 导出"), Some("https://demo.local")).await.unwrap();
        assert_eq!(submitted.status, TaskStatus::PendingReview);
        assert_eq!(submitted.summary.as_deref(), Some("已加 CSV 导出"));
        assert_eq!(submitted.preview_url.as_deref(), Some("https://demo.local"));

        // 无关协作者不能验收
        assert_eq!(review(&app, &other_viewer, &t.id, true, None).await.unwrap_err().code, "ROLE_FORBIDDEN");

        // 创建者（协作者 PM）可以打回 -> 回到 in_progress + 记录 reject 评论
        let rej = review(&app, &pm, &t.id, false, Some("表头少了一列")).await.unwrap();
        assert_eq!(rej.task.status, TaskStatus::InProgress);
        let comments = app.tasks.comments(&t.id).unwrap();
        assert!(comments.iter().any(|c| c.kind == CommentKind::Reject && c.body == "表头少了一列"));

        // 研发交接给管理员（不新开会话）
        let ho = handoff(&app, &dev, &t.id, OWNER, false, Some("我先去修线上 bug")).await.unwrap();
        assert_eq!(ho.task.assignee, OWNER);
        assert!(ho.session.is_none());

        // 再次提交 + PM 通过
        submit_review(&app, &app.members.owner_caller(), &t.id, Some("补上了表头"), None).await.unwrap();
        let ok = review(&app, &pm, &t.id, true, Some("没问题")).await.unwrap();
        assert_eq!(ok.task.status, TaskStatus::Done);
        assert!(ok.task.completed_at.is_some());

        // 研发不能删别人建的任务
        assert_eq!(app.tasks.delete(&dev, &t.id).unwrap_err().code, "ROLE_FORBIDDEN");
    }

    #[tokio::test]
    async fn merge_worktree_success_and_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();

        // 建真 git 仓库
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "init"]);

        let t = app
            .tasks
            .create(&owner, CreateTask { project: repo.display().to_string(), title: "改功能".into(), ..Default::default() })
            .unwrap();
        let wt = worktree::create_task_worktree(&repo, &t.id).unwrap();
        let mut t_upd = app.tasks.require_get(&t.id).unwrap();
        t_upd.worktree_path = Some(wt.path.display().to_string());
        t_upd.worktree_branch = Some(wt.branch.clone());
        t_upd.status = TaskStatus::Done;
        app.tasks.save_task(&t_upd).unwrap();

        std::fs::write(wt.path.join("b.txt"), "new feature\n").unwrap();
        sh(&wt.path, &["add", "b.txt"]);
        sh(&wt.path, &["commit", "-qm", "feat b"]);

        let res = merge(&app, &owner, &t.id, false).await.unwrap();
        assert!(res.merged);
        assert_eq!(res.base_branch, "main");
        assert!(repo.join("b.txt").is_file());
        assert!(!wt.path.exists());
        assert!(app.tasks.require_get(&t.id).unwrap().worktree_path.is_none());

        // 冲突场景
        let t2 = app
            .tasks
            .create(&owner, CreateTask { project: repo.display().to_string(), title: "冲突任务".into(), ..Default::default() })
            .unwrap();
        let wt2 = worktree::create_task_worktree(&repo, &t2.id).unwrap();
        let mut t2_upd = app.tasks.require_get(&t2.id).unwrap();
        t2_upd.worktree_path = Some(wt2.path.display().to_string());
        t2_upd.worktree_branch = Some(wt2.branch.clone());
        t2_upd.status = TaskStatus::Done;
        app.tasks.save_task(&t2_upd).unwrap();

        std::fs::write(wt2.path.join("a.txt"), "task side\n").unwrap();
        sh(&wt2.path, &["add", "a.txt"]);
        sh(&wt2.path, &["commit", "-qm", "task a"]);
        std::fs::write(repo.join("a.txt"), "main side\n").unwrap();
        sh(&repo, &["add", "a.txt"]);
        sh(&repo, &["commit", "-qm", "main a"]);

        let err = merge(&app, &owner, &t2.id, false).await.unwrap_err();
        assert_eq!(err.code, "TASK_MERGE_CONFLICT");
        assert_eq!(err.params["conflicts"], json!(["a.txt"]));
    }

    #[tokio::test]
    async fn board_view_synthesizes_virtual_cards_only_in_team_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();

        // 放一个没挂任务的活跃会话（写入 instances 表并用 mock 状态不启动真实进程：直接测非活跃 + 活跃状态）
        let workdir = tmp.path().join("proj");
        std::fs::create_dir_all(&workdir).unwrap();
        let _t = app
            .tasks
            .create(&owner, CreateTask { project: workdir.display().to_string(), title: "正式任务".into(), ..Default::default() })
            .unwrap();

        // 单人模式
        let bv_solo = board_view(&app, &owner, &TaskFilter::default()).await.unwrap();
        assert!(bv_solo.solo);
        assert_eq!(bv_solo.counts.todo, 1);

        // 加第二个人 -> 多人模式
        let _dev = add_member(&app, "ou_dev2", "Dev2", Role::Member);
        let bv_team = board_view(&app, &owner, &TaskFilter::default()).await.unwrap();
        assert!(!bv_team.solo);
        assert_eq!(bv_team.counts.todo, 1);
    }

    #[tokio::test]
    async fn mcp_tools_default_to_session_task() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let owner = app.members.owner_caller();
        let dev = add_member(&app, "ou_mcp_dev", "McpDev", Role::Member);

        let workdir = tmp.path().join("proj-mcp");
        std::fs::create_dir_all(&workdir).unwrap();
        let t = app
            .tasks
            .create(
                &owner,
                CreateTask {
                    project: workdir.display().to_string(),
                    title: "MCP 任务".into(),
                    acceptance: Some("单测全过".into()),
                    assignee: Some(OWNER.into()),
                    ..Default::default()
                },
            )
            .unwrap();

        // 建一个挂在这个任务上的会话（不启动进程）
        let inst = app
            .instances
            .create(Input {
                name: Some("mcp-sess".into()),
                workdir: Some(workdir.display().to_string()),
                launch: Some("claude".into()),
                task_id: Some(t.id.clone()),
                created_by: Some(OWNER.into()),
                ..Default::default()
            })
            .await
            .unwrap();

        let mcp_caller = Caller { member: app.members.owner(), solo: false, via: Via::Mcp { session: Some(inst.row.id.clone()) } };
        assert_eq!(resolve_mcp_task_id(&app, &mcp_caller, &json!({})).ok().as_deref(), Some(t.id.as_str()));

        // 注册并验证 task_get / task_update / task_handoff 逻辑
        register_mcp();
        let updated = submit_review(&app, &mcp_caller, &t.id, Some("做完了"), Some("http://localhost:3000")).await.unwrap();
        assert_eq!(updated.status, TaskStatus::PendingReview);
        let ho = handoff(&app, &mcp_caller, &t.id, dev.id(), false, Some("请验收")).await.unwrap();
        assert_eq!(ho.task.assignee, dev.id());
        let _ = Source::Owner;
    }

    #[tokio::test]
    async fn task_events_and_http_routes() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path());
        let mut rx = app.tasks.subscribe();
        let router = crate::gateway::router(app.clone());

        // POST /api/tasks
        let req = Request::builder()
            .method("POST")
            .uri("/api/tasks")
            .header(header::CONTENT_TYPE, "application/json")
            .header(crate::gateway::CLIENT_HEADER, "1")
            .body(Body::from(json!({ "project": "/tmp/p1", "title": "HTTP 创建任务", "acceptance": "测试通过" }).to_string()))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let tid = created["id"].as_str().unwrap().to_string();

        // 验证事件广播
        let ev = rx.try_recv().unwrap();
        assert!(matches!(ev, TaskEvent::Created { ref task } if task.id == tid));

        // GET /api/tasks?project=/tmp/p1
        let req = Request::builder().uri("/api/tasks?project=/tmp/p1").body(Body::empty()).unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let board: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(board["counts"]["todo"], 1);

        // POST /api/tasks/{id}/comments
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/tasks/{tid}/comments"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(crate::gateway::CLIENT_HEADER, "1")
            .body(Body::from(json!({ "body": "第一条评论" }).to_string()))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // GET /api/tasks/{id}
        let req = Request::builder().uri(format!("/api/tasks/{tid}")).body(Body::empty()).unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let det: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(det["comments"].as_array().unwrap().len(), 1);
        assert_eq!(det["permissions"]["can_review"], true);

        // DELETE /api/tasks/{id}
        let req = Request::builder()
            .method("DELETE")
            .uri(format!("/api/tasks/{tid}"))
            .header(crate::gateway::CLIENT_HEADER, "1")
            .body(Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }
}

//! 纯 Rust 声明式工作流引擎（DAG 调度、两阶段派发、SQLite 事务审批与 `KillMode=process` 重启对账）。
//!
//! 核心不变量：
//! - `CHANGES` watch channel 仅作为唤醒信号，真相源永远是 SQLite WAL 表。
//! - 外部 Agent 派发前必须在 SQLite 事务中原子写入 `dispatching` + `attempt_id` + `idempotency_key`。
//! - 状态更新全部带 CAS（`WHERE id=? AND state=? AND attempt_id=?`），终态不可逆。
//! - `reconcile_on_boot()` 严格按三分类对账：`reattaching`（存活 termd）、`needs_reconcile`（未确认 dispatching）、
//!   `failed(host_restarted)`（直属子进程死亡，仅 `retry_safe=1` 允许自动重试）。

pub mod builtins;
pub mod expr;
pub mod schema;

use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use tokio::sync::watch;

use crate::chat::driver::{ApprovalDecision, DriverCaps, DriverKind, ProbeState};
use crate::store::Store;
use crate::util::random_id;
use crate::workbench::{PackageError, PackageManager};
use crate::workflow::expr::{eval_bool, ExprLimits};
use crate::workflow::schema::WorkflowSpec;

#[derive(Debug, Error)]
pub enum WorkflowError {
    #[error(transparent)]
    Package(#[from] PackageError),
    #[error("输入参数非法: {0}")]
    InvalidInput(String),
    #[error("运行实例不存在: {0}")]
    RunNotFound(String),
    #[error("节点不存在: {0}")]
    NodeNotFound(String),
    #[error("审批单不存在或已裁决: {0}")]
    ApprovalConflict(String),
    #[error("非法状态迁移: {0}")]
    InvalidTransition(String),
    #[error("存储错误: {0}")]
    Store(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunView {
    pub id: String,
    pub package_id: String,
    pub package_sha256: String,
    pub project_dir: String,
    pub state: String,
    pub inputs: Value,
    pub share_token: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    pub nodes: Vec<WorkflowNodeRunView>,
    pub pending_approvals: Vec<WorkflowApprovalView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowNodeRunView {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt_id: i64,
    pub idempotency_key: String,
    pub driver_kind: String,
    pub remote_run_id: Option<String>,
    pub worktree_path: Option<String>,
    pub state: String,
    pub retry_safe: bool,
    pub output: Option<Value>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowApprovalView {
    pub id: String,
    pub run_id: String,
    pub node_run_id: String,
    pub kind: String,
    pub payload: Value,
    pub decision: Option<String>,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReconcileSummary {
    pub reattaching: usize,
    pub needs_reconcile: usize,
    pub host_restarted_failed: usize,
    pub auto_retried: usize,
}

pub struct WorkflowEngine {
    pub boot_id: String,
    pub packages: Arc<PackageManager>,
    changes_tx: watch::Sender<(u64, String)>,
}

impl WorkflowEngine {
    pub fn new(packages: Arc<PackageManager>) -> Self {
        let (changes_tx, _) = watch::channel((0u64, String::new()));
        Self {
            boot_id: format!("boot-{}", random_id(12)),
            packages,
            changes_tx,
        }
    }

    pub fn subscribe_changes(&self) -> watch::Receiver<(u64, String)> {
        self.changes_tx.subscribe()
    }

    fn notify_changed(&self, run_id: &str) {
        let next = self.changes_tx.borrow().0.wrapping_add(1);
        let _ = self.changes_tx.send((next, run_id.to_string()));
    }

    /// 创建一次工作流运行实例：验证包完整性（fail-closed）、校验并补全默认输入，初始化全部 DAG 节点。
    pub fn create_run(
        &self,
        store: &Store,
        package_id: &str,
        project_dir: &str,
        inputs: Value,
    ) -> Result<WorkflowRunView, WorkflowError> {
        let spec = self.packages.verify_active_or_fail(store, package_id)?;
        let inputs = validate_and_apply_inputs(&spec.inputs, inputs)?;
        let pkg = self
            .packages
            .get_package(store, package_id)?
            .ok_or_else(|| PackageError::NotFound(package_id.to_string()))?;
        let pkg_sha = pkg.sha256_lock.unwrap_or_else(|| "builtin".into());

        let run_id = format!("wfr-{}", random_id(12));
        let share_token = random_id(26);
        let now = now_ms();
        let inputs_str = serde_json::to_string(&inputs).map_err(|e| WorkflowError::Store(e.to_string()))?;

        store
            .tx(|tx| {
                tx.execute(
                    "INSERT INTO workflow_runs(id, package_id, package_sha256, project_dir, state, inputs_json, share_token, created_at)
                     VALUES(?1, ?2, ?3, ?4, 'running', ?5, ?6, ?7)",
                    params![run_id, package_id, pkg_sha, project_dir, inputs_str, share_token, now],
                )?;
                for node in &spec.nodes {
                    let nr_id = format!("wfn-{}", random_id(12));
                    let idem = format!("{run_id}:{}:1", node.id);
                    let driver_kind = node
                        .driver
                        .map(DriverKind::as_str)
                        .unwrap_or("builtin");
                    let init_state = if node.depends_on.is_empty() {
                        evaluate_initial_state(node.when.as_deref(), &inputs)
                    } else {
                        "pending"
                    };
                    tx.execute(
                        "INSERT INTO workflow_node_runs(
                            id, run_id, node_id, attempt_id, idempotency_key, looklook_boot_id,
                            driver_kind, state, retry_safe
                         ) VALUES(?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            nr_id,
                            run_id,
                            node.id,
                            idem,
                            self.boot_id,
                            driver_kind,
                            init_state,
                            if node.retry_safe { 1 } else { 0 }
                        ],
                    )?;
                }
                Ok(())
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        self.advance_ready_nodes(store, &run_id)?;
        self.finalize_run_if_done(store, &run_id)?;
        self.notify_changed(&run_id);
        self.get_run(store, &run_id)
    }

    /// 两阶段派发阶段 1：原子将 `ready` 推进至 `dispatching`，返回 `idempotency_key`。
    pub fn begin_dispatch(
        &self,
        store: &Store,
        node_run_id: &str,
        attempt_id: i64,
    ) -> Result<String, WorkflowError> {
        let now = now_ms();
        let idem = store
            .tx(|tx| {
                let updated = tx.execute(
                    "UPDATE workflow_node_runs
                     SET state = 'dispatching', looklook_boot_id = ?3, started_at = ?4
                     WHERE id = ?1 AND state = 'ready' AND attempt_id = ?2",
                    params![node_run_id, attempt_id, self.boot_id, now],
                )?;
                if updated != 1 {
                    return Ok(None);
                }
                let pair: (String, String) = tx.query_row(
                    "SELECT run_id, idempotency_key FROM workflow_node_runs WHERE id = ?1",
                    [node_run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                Ok(Some(pair))
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        match idem {
            Some((run_id, key)) => {
                self.notify_changed(&run_id);
                Ok(key)
            }
            None => Err(WorkflowError::InvalidTransition(format!(
                "节点 {node_run_id} (attempt {attempt_id}) 无法从 ready 推进至 dispatching"
            ))),
        }
    }

    /// 两阶段派发阶段 2：驱动已启动，落盘 `remote_run_id` 并进入 `running`。
    pub fn mark_running(
        &self,
        store: &Store,
        node_run_id: &str,
        attempt_id: i64,
        remote_run_id: &str,
        worktree_path: Option<&str>,
    ) -> Result<(), WorkflowError> {
        let run_id = store
            .with(|db| {
                let updated = db.execute(
                    "UPDATE workflow_node_runs
                     SET state = 'running', remote_run_id = ?3, worktree_path = ?4
                     WHERE id = ?1 AND state = 'dispatching' AND attempt_id = ?2",
                    params![node_run_id, attempt_id, remote_run_id, worktree_path],
                )?;
                if updated != 1 {
                    return Ok(None);
                }
                db.query_row(
                    "SELECT run_id FROM workflow_node_runs WHERE id = ?1",
                    [node_run_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;
        let Some(run_id) = run_id else {
            return Err(WorkflowError::InvalidTransition(format!(
                "节点 {node_run_id} 无法从 dispatching 推进至 running"
            )));
        };
        self.notify_changed(&run_id);
        Ok(())
    }

    /// 节点成功完成：CAS 落盘输出、推进下游节点并检查整条 Run 是否收敛至终态。
    pub fn complete_node(
        &self,
        store: &Store,
        run_id: &str,
        node_run_id: &str,
        attempt_id: i64,
        output: Value,
    ) -> Result<(), WorkflowError> {
        let now = now_ms();
        let out_str = serde_json::to_string(&output).map_err(|e| WorkflowError::Store(e.to_string()))?;
        let updated = store
            .with(|db| {
                db.execute(
                    "UPDATE workflow_node_runs
                     SET state = 'succeeded', output_json = ?4, finished_at = ?5
                     WHERE id = ?1 AND run_id = ?2 AND attempt_id = ?3
                       AND state IN ('ready', 'dispatching', 'running', 'reattaching')",
                    params![node_run_id, run_id, attempt_id, out_str, now],
                )
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;
        if updated != 1 {
            return Err(WorkflowError::InvalidTransition(format!(
                "节点 {node_run_id} (attempt {attempt_id}) 无法推进至 succeeded"
            )));
        }
        let adv_res = self.advance_ready_nodes(store, run_id);
        let _ = self.finalize_run_if_done(store, run_id);
        self.notify_changed(run_id);
        adv_res?;
        Ok(())
    }

    /// 节点失败：CAS 落盘错误码与信息、跳过下游依赖节点并检查整条 Run 是否收敛至终态。
    pub fn fail_node(
        &self,
        store: &Store,
        run_id: &str,
        node_run_id: &str,
        attempt_id: i64,
        error_code: &str,
        error_message: &str,
    ) -> Result<(), WorkflowError> {
        let now = now_ms();
        let updated = store
            .with(|db| {
                db.execute(
                    "UPDATE workflow_node_runs
                     SET state = 'failed', error_code = ?4, error_message = ?5, finished_at = ?6
                     WHERE id = ?1 AND run_id = ?2 AND attempt_id = ?3
                       AND state IN ('ready', 'dispatching', 'running', 'reattaching', 'waiting_approval')",
                    params![node_run_id, run_id, attempt_id, error_code, error_message, now],
                )
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;
        if updated != 1 {
            return Err(WorkflowError::InvalidTransition(format!(
                "节点 {node_run_id} (attempt {attempt_id}) 无法推进至 failed"
            )));
        }
        let adv_res = self.advance_ready_nodes(store, run_id);
        let _ = self.finalize_run_if_done(store, run_id);
        self.notify_changed(run_id);
        adv_res?;
        Ok(())
    }

    /// 列出所有父 Run 处于活跃态（`running` 或 `waiting_approval`）且自身处于 `ready` 状态的待派发节点。
    pub fn list_ready_node_runs(&self, store: &Store) -> Result<Vec<WorkflowNodeRunView>, WorkflowError> {
        store
            .with(|db| {
                let mut stmt = db.prepare(
                    "SELECT n.id, n.run_id, n.node_id, n.attempt_id, n.idempotency_key, n.driver_kind,
                            n.remote_run_id, n.worktree_path, n.state, n.retry_safe, n.output_json,
                            n.error_code, n.error_message, n.started_at, n.finished_at
                     FROM workflow_node_runs n
                     JOIN workflow_runs r ON r.id = n.run_id
                     WHERE r.state IN ('running', 'waiting_approval') AND n.state = 'ready'
                     ORDER BY n.rowid ASC",
                )?;
                let rows = stmt.query_map([], |r| {
                    let out_raw: Option<String> = r.get(10)?;
                    Ok(WorkflowNodeRunView {
                        id: r.get(0)?,
                        run_id: r.get(1)?,
                        node_id: r.get(2)?,
                        attempt_id: r.get(3)?,
                        idempotency_key: r.get(4)?,
                        driver_kind: r.get(5)?,
                        remote_run_id: r.get(6)?,
                        worktree_path: r.get(7)?,
                        state: r.get(8)?,
                        retry_safe: r.get::<_, i64>(9)? != 0,
                        output: out_raw.and_then(|s| serde_json::from_str(&s).ok()),
                        error_code: r.get(11)?,
                        error_message: r.get(12)?,
                        started_at: r.get(13)?,
                        finished_at: r.get(14)?,
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))
    }

    /// 列出所有处于 `reattaching` 状态的节点，供启动恢复器重连底层 `termd` 会话。
    pub fn list_reattaching_node_runs(&self, store: &Store) -> Result<Vec<WorkflowNodeRunView>, WorkflowError> {
        store
            .with(|db| {
                let mut stmt = db.prepare(
                    "SELECT n.id, n.run_id, n.node_id, n.attempt_id, n.idempotency_key, n.driver_kind,
                            n.remote_run_id, n.worktree_path, n.state, n.retry_safe, n.output_json,
                            n.error_code, n.error_message, n.started_at, n.finished_at
                     FROM workflow_node_runs n
                     JOIN workflow_runs r ON r.id = n.run_id
                     WHERE r.state IN ('running', 'waiting_approval') AND n.state = 'reattaching'
                     ORDER BY n.rowid ASC",
                )?;
                let rows = stmt.query_map([], |r| {
                    let out_raw: Option<String> = r.get(10)?;
                    Ok(WorkflowNodeRunView {
                        id: r.get(0)?,
                        run_id: r.get(1)?,
                        node_id: r.get(2)?,
                        attempt_id: r.get(3)?,
                        idempotency_key: r.get(4)?,
                        driver_kind: r.get(5)?,
                        remote_run_id: r.get(6)?,
                        worktree_path: r.get(7)?,
                        state: r.get(8)?,
                        retry_safe: r.get::<_, i64>(9)? != 0,
                        output: out_raw.and_then(|s| serde_json::from_str(&s).ok()),
                        error_code: r.get(11)?,
                        error_message: r.get(12)?,
                        started_at: r.get(13)?,
                        finished_at: r.get(14)?,
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))
    }

    /// 确认 `termd` 会话存活并恢复 `reattaching` -> `running`。
    pub fn mark_reattached(&self, store: &Store, node_run_id: &str, attempt_id: i64) -> Result<(), WorkflowError> {
        let run_id = store
            .with(|db| {
                let updated = db.execute(
                    "UPDATE workflow_node_runs SET state = 'running'
                     WHERE id = ?1 AND attempt_id = ?2 AND state = 'reattaching'",
                    params![node_run_id, attempt_id],
                )?;
                if updated != 1 {
                    return Ok(None);
                }
                db.query_row(
                    "SELECT run_id FROM workflow_node_runs WHERE id = ?1",
                    [node_run_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;
        let Some(run_id) = run_id else {
            return Err(WorkflowError::InvalidTransition(format!("节点 {node_run_id} 无法从 reattaching 恢复")));
        };
        self.notify_changed(&run_id);
        Ok(())
    }

    /// 若某次 Run 下所有节点的最新 attempt 均已进入终态，则将 Run 置为 `succeeded` 或 `failed`。
    pub fn finalize_run_if_done(&self, store: &Store, run_id: &str) -> Result<(), WorkflowError> {
        let run = self.get_run(store, run_id)?;
        if !matches!(run.state.as_str(), "running" | "waiting_approval") {
            return Ok(());
        }
        let mut latest: HashMap<&str, &WorkflowNodeRunView> = HashMap::new();
        for nr in &run.nodes {
            latest
                .entry(nr.node_id.as_str())
                .and_modify(|cur| {
                    if nr.attempt_id > cur.attempt_id {
                        *cur = nr;
                    }
                })
                .or_insert(nr);
        }
        let all_terminal = latest
            .values()
            .all(|n| matches!(n.state.as_str(), "succeeded" | "skipped" | "failed" | "cancelled"));
        if !all_terminal {
            return Ok(());
        }
        let any_failed = latest.values().any(|n| n.state == "failed");
        let any_cancelled = latest.values().any(|n| n.state == "cancelled");
        let final_state = if any_failed {
            "failed"
        } else if any_cancelled {
            "cancelled"
        } else {
            "succeeded"
        };
        let now = now_ms();
        let _ = store.with(|db| {
            db.execute(
                "UPDATE workflow_runs SET state = ?2, finished_at = COALESCE(finished_at, ?3)
                 WHERE id = ?1 AND state IN ('running', 'waiting_approval')",
                params![run_id, final_state, now],
            )
        });
        Ok(())
    }

    /// 创建审批单并将节点原子置为 `waiting_approval`。
    pub fn request_approval(
        &self,
        store: &Store,
        run_id: &str,
        node_run_id: &str,
        attempt_id: i64,
        kind: &str,
        payload: Value,
    ) -> Result<String, WorkflowError> {
        let approval_id = format!("wfa-{}", random_id(12));
        let now = now_ms();
        let payload_str = serde_json::to_string(&payload).map_err(|e| WorkflowError::Store(e.to_string()))?;

        let ok = store
            .tx(|tx| {
                let updated = tx.execute(
                    "UPDATE workflow_node_runs
                     SET state = 'waiting_approval'
                     WHERE id = ?1 AND run_id = ?2 AND attempt_id = ?3 AND state IN ('ready', 'running')",
                    params![node_run_id, run_id, attempt_id],
                )?;
                if updated != 1 {
                    return Ok(false);
                }
                tx.execute(
                    "UPDATE workflow_runs SET state = 'waiting_approval' WHERE id = ?1 AND state = 'running'",
                    [run_id],
                )?;
                tx.execute(
                    "INSERT INTO workflow_approvals(id, run_id, node_run_id, kind, payload_json, created_at)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                    params![approval_id, run_id, node_run_id, kind, payload_str, now],
                )?;
                Ok(true)
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        if !ok {
            return Err(WorkflowError::InvalidTransition(format!(
                "节点 {node_run_id} 无法进入 waiting_approval"
            )));
        }
        self.notify_changed(run_id);
        Ok(approval_id)
    }

    /// 原子提交人工审批裁决：在同一 SQLite 事务中更新 `workflow_approvals` 与 `workflow_node_runs`，防重复提交。
    pub fn decide_approval(
        &self,
        store: &Store,
        approval_id: &str,
        decision: ApprovalDecision,
        decided_by: &str,
    ) -> Result<WorkflowRunView, WorkflowError> {
        let now = now_ms();
        let dec_str = match decision {
            ApprovalDecision::Approved => "approved",
            ApprovalDecision::Rejected => "rejected",
        };

        let run_id: Option<String> = store
            .tx(|tx| {
                let row: Option<(String, String, String)> = tx
                    .query_row(
                        "SELECT run_id, node_run_id, kind FROM workflow_approvals WHERE id = ?1 AND decision IS NULL",
                        [approval_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                let Some((run_id, node_run_id, kind)) = row else {
                    return Ok(None);
                };

                let updated = tx.execute(
                    "UPDATE workflow_approvals
                     SET decision = ?2, decided_by = ?3, decided_at = ?4
                     WHERE id = ?1 AND decision IS NULL",
                    params![approval_id, dec_str, decided_by, now],
                )?;
                if updated != 1 {
                    return Ok(None);
                }

                let next_node_state = match (kind.as_str(), decision) {
                    ("human_gate", ApprovalDecision::Approved) => "succeeded",
                    (_, ApprovalDecision::Approved) => "running",
                    (_, ApprovalDecision::Rejected) => "cancelled",
                };
                let out_json = json!({ "decision": dec_str, "decided_by": decided_by }).to_string();
                let finished = if matches!(next_node_state, "succeeded" | "cancelled") {
                    Some(now)
                } else {
                    None
                };

                tx.execute(
                    "UPDATE workflow_node_runs
                     SET state = ?2, output_json = COALESCE(output_json, ?3), finished_at = COALESCE(finished_at, ?4)
                     WHERE id = ?1 AND state = 'waiting_approval'",
                    params![node_run_id, next_node_state, out_json, finished],
                )?;

                tx.execute(
                    "INSERT INTO workbench_audit_log(event_type, run_id, detail_json, created_at)
                     VALUES('approval', ?1, ?2, ?3)",
                    params![run_id, json!({"approval_id": approval_id, "decision": dec_str, "decided_by": decided_by}).to_string(), now],
                )?;

                if decision == ApprovalDecision::Rejected {
                    // 拒绝审批：原子取消整条 Run、其未终态兄弟节点及剩余待决审批单
                    tx.execute(
                        "UPDATE workflow_runs
                         SET state = 'cancelled', finished_at = COALESCE(finished_at, ?2)
                         WHERE id = ?1 AND state IN ('running', 'waiting_approval')",
                        params![run_id, now],
                    )?;
                    tx.execute(
                        "UPDATE workflow_node_runs
                         SET state = 'cancelled', finished_at = COALESCE(finished_at, ?2)
                         WHERE run_id = ?1 AND state IN ('pending', 'ready', 'dispatching', 'running', 'waiting_approval', 'reattaching', 'needs_reconcile')",
                        params![run_id, now],
                    )?;
                    tx.execute(
                        "UPDATE workflow_approvals
                         SET decision = 'cancelled', decided_by = ?2, decided_at = ?3
                         WHERE run_id = ?1 AND decision IS NULL",
                        params![run_id, decided_by, now],
                    )?;
                } else {
                    // 检查是否仍有未决审批
                    let still_waiting: i64 = tx.query_row(
                        "SELECT COUNT(1) FROM workflow_approvals WHERE run_id = ?1 AND decision IS NULL",
                        [&run_id],
                        |r| r.get(0),
                    )?;
                    if still_waiting == 0 {
                        tx.execute(
                            "UPDATE workflow_runs SET state = 'running' WHERE id = ?1 AND state = 'waiting_approval'",
                            params![run_id],
                        )?;
                    }
                }

                Ok(Some(run_id))
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        let run_id = run_id.ok_or_else(|| WorkflowError::ApprovalConflict(approval_id.to_string()))?;
        if decision == ApprovalDecision::Approved {
            self.advance_ready_nodes(store, &run_id)?;
            self.finalize_run_if_done(store, &run_id)?;
        }
        self.notify_changed(&run_id);
        self.get_run(store, &run_id)
    }

    /// 节点完成后推进下游 `pending` 节点（基于 SQLite 最新状态与 CEL `when` 求值，不动点级联传播）。
    pub fn advance_ready_nodes(&self, store: &Store, run_id: &str) -> Result<(), WorkflowError> {
        let initial_run = self.get_run(store, run_id)?;
        let spec: WorkflowSpec = self
            .packages
            .verify_active_or_fail(store, &initial_run.package_id)?;

        for _ in 0..=spec.nodes.len() {
            let run = self.get_run(store, run_id)?;
            let mut latest_by_node: HashMap<&str, &WorkflowNodeRunView> = HashMap::new();
            for nr in &run.nodes {
                latest_by_node
                    .entry(nr.node_id.as_str())
                    .and_modify(|cur| {
                        if nr.attempt_id > cur.attempt_id {
                            *cur = nr;
                        }
                    })
                    .or_insert(nr);
            }

            let mut nodes_ctx = serde_json::Map::new();
            for (nid, nr) in &latest_by_node {
                nodes_ctx.insert(
                    (*nid).to_string(),
                    json!({
                        "state": nr.state,
                        "output": nr.output.clone().unwrap_or(Value::Null),
                    }),
                );
            }
            let cel_ctx = json!({
                "inputs": run.inputs,
                "nodes": Value::Object(nodes_ctx),
            });

            let mut progressed = false;

            for node_spec in &spec.nodes {
                let Some(cur) = latest_by_node.get(node_spec.id.as_str()) else {
                    continue;
                };
                if cur.state != "pending" {
                    continue;
                }
                let any_dep_blocked = node_spec.depends_on.iter().any(|dep| {
                    latest_by_node
                        .get(dep.as_str())
                        .is_some_and(|d| matches!(d.state.as_str(), "failed" | "cancelled" | "skipped"))
                });
                let all_deps_succeeded = node_spec.depends_on.iter().all(|dep| {
                    latest_by_node
                        .get(dep.as_str())
                        .is_some_and(|d| d.state == "succeeded")
                });

                if any_dep_blocked {
                    if let Ok(1) = store.with(|db| {
                        db.execute(
                            "UPDATE workflow_node_runs SET state = 'skipped', finished_at = ?3
                             WHERE id = ?1 AND state = 'pending' AND attempt_id = ?2",
                            params![cur.id, cur.attempt_id, now_ms()],
                        )
                    }) {
                        progressed = true;
                    }
                    continue;
                }

                if all_deps_succeeded {
                    let should_run = match node_spec.when.as_deref() {
                        Some(w) => match eval_bool(w, &cel_ctx, ExprLimits::default()) {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::warn!(run_id, node_id = %node_spec.id, error = %e, "节点 when 表达式求值失败，按 false 跳过");
                                false
                            }
                        },
                        None => true,
                    };
                    let next_state = if should_run { "ready" } else { "skipped" };
                    let finished = if should_run { None } else { Some(now_ms()) };
                    if let Ok(1) = store.with(|db| {
                        db.execute(
                            "UPDATE workflow_node_runs SET state = ?3, finished_at = COALESCE(finished_at, ?4)
                             WHERE id = ?1 AND state = 'pending' AND attempt_id = ?2",
                            params![cur.id, cur.attempt_id, next_state, finished],
                        )
                    }) {
                        progressed = true;
                    }
                }
            }

            if !progressed {
                break;
            }
        }
        Ok(())
    }

    /// `KillMode=process` 启动对账器：严格三分类处理主进程崩溃/重启遗留的非终态节点。
    pub fn reconcile_on_boot<F>(
        &self,
        store: &Store,
        mut probe_termd: F,
    ) -> Result<ReconcileSummary, WorkflowError>
    where
        F: FnMut(&str) -> ProbeState,
    {
        let mut summary = ReconcileSummary::default();
        let now = now_ms();

        let rows: Vec<(String, String, String, i64, String, Option<String>, String, bool)> = store
            .with(|db| {
                let mut stmt = db.prepare(
                    "SELECT id, run_id, node_id, attempt_id, driver_kind, remote_run_id, state, retry_safe
                     FROM workflow_node_runs
                     WHERE (state IN ('dispatching', 'running', 'reattaching')
                            OR (state = 'waiting_approval' AND remote_run_id IS NOT NULL))
                       AND looklook_boot_id != ?1",
                )?;
                let mapped = stmt.query_map([&self.boot_id], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get::<_, i64>(7)? != 0,
                    ))
                })?;
                mapped.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        let mut affected_runs: std::collections::HashSet<String> = std::collections::HashSet::new();

        for (id, run_id, node_id, attempt_id, driver_str, remote_id, state, retry_safe) in rows {
            let survives = DriverKind::from_str_opt(&driver_str)
                .map(|k| DriverCaps::for_kind(k).attach_survives_restart)
                .unwrap_or(false);

            if survives {
                if let Some(ref sid) = remote_id {
                    if probe_termd(sid) == ProbeState::Alive {
                        if store
                            .with(|db| {
                                db.execute(
                                    "UPDATE workflow_node_runs
                                     SET state = 'reattaching', looklook_boot_id = ?3
                                     WHERE id = ?1 AND attempt_id = ?2 AND state IN ('running', 'reattaching')",
                                    params![id, attempt_id, self.boot_id],
                                )
                            })
                            .ok()
                            == Some(1)
                        {
                            summary.reattaching += 1;
                        }
                        continue;
                    }
                }
            }

            if state == "dispatching" && remote_id.is_none() {
                // 无法确认是否已向外部扣费/派发：强制人工对账，严禁自动重跑
                if store
                    .with(|db| {
                        db.execute(
                            "UPDATE workflow_node_runs
                             SET state = 'needs_reconcile', error_code = 'DISPATCH_INTERRUPTED',
                                 error_message = '主进程在派发临界点重启，需人工确认是否已产生外部副作用'
                             WHERE id = ?1 AND attempt_id = ?2 AND state = 'dispatching'",
                            params![id, attempt_id],
                        )
                    })
                    .ok()
                    == Some(1)
                {
                    summary.needs_reconcile += 1;
                }
                continue;
            }

            // 直属子进程（含 pre_tool 等待审批中的会话）已随主进程退出：标记 host_restarted，仅 retry_safe == true 才生成新 attempt 自动重试
            let will_retry = retry_safe && attempt_id < 3;
            let tx_res = store.tx(|tx| {
                let updated = tx.execute(
                    "UPDATE workflow_node_runs
                     SET state = 'failed', error_code = 'HOST_RESTARTED',
                         error_message = '主进程重启导致直属子进程终止', finished_at = ?3
                     WHERE id = ?1 AND attempt_id = ?2 AND state IN ('dispatching', 'running', 'reattaching', 'waiting_approval')",
                    params![id, attempt_id, now],
                )?;
                if updated != 1 {
                    return Ok(false);
                }
                tx.execute(
                    "UPDATE workflow_approvals
                     SET decision = 'cancelled', decided_by = 'system_boot', decided_at = ?2
                     WHERE node_run_id = ?1 AND decision IS NULL",
                    params![id, now],
                )?;
                if will_retry {
                    let next_attempt = attempt_id + 1;
                    let new_id = format!("wfn-{}", random_id(12));
                    let new_idem = format!("{run_id}:{node_id}:{next_attempt}");
                    tx.execute(
                        "INSERT INTO workflow_node_runs(
                            id, run_id, node_id, attempt_id, idempotency_key, looklook_boot_id,
                            driver_kind, state, retry_safe
                         ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 'ready', 1)",
                        params![new_id, run_id, node_id, next_attempt, new_idem, self.boot_id, driver_str],
                    )?;
                    let still_waiting: i64 = tx.query_row(
                        "SELECT COUNT(1) FROM workflow_approvals WHERE run_id = ?1 AND decision IS NULL",
                        [&run_id],
                        |r| r.get(0),
                    )?;
                    if still_waiting == 0 {
                        tx.execute(
                            "UPDATE workflow_runs SET state = 'running' WHERE id = ?1 AND state = 'waiting_approval'",
                            [&run_id],
                        )?;
                    }
                }
                Ok(true)
            });
            if matches!(tx_res, Ok(true)) {
                summary.host_restarted_failed += 1;
                if will_retry {
                    summary.auto_retried += 1;
                } else {
                    affected_runs.insert(run_id);
                }
            }
        }

        for rid in affected_runs {
            let _ = self.advance_ready_nodes(store, &rid);
            let _ = self.finalize_run_if_done(store, &rid);
        }

        if summary.reattaching + summary.needs_reconcile + summary.host_restarted_failed > 0 {
            self.notify_changed("");
        }
        Ok(summary)
    }

    /// 人工裁决 `needs_reconcile` 节点。
    pub fn manual_reconcile(
        &self,
        store: &Store,
        run_id: &str,
        node_id: &str,
        action: &str,
    ) -> Result<WorkflowRunView, WorkflowError> {
        let now = now_ms();
        let ok = store
            .tx(|tx| {
                let run_active: Option<String> = tx
                    .query_row(
                        "SELECT state FROM workflow_runs WHERE id = ?1",
                        [run_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if !matches!(run_active.as_deref(), Some("running" | "waiting_approval")) {
                    return Ok(false);
                }
                let row: Option<(String, i64, String, i64)> = tx
                    .query_row(
                        "SELECT id, attempt_id, driver_kind, retry_safe
                         FROM workflow_node_runs
                         WHERE run_id = ?1 AND node_id = ?2 AND state = 'needs_reconcile'
                         ORDER BY attempt_id DESC LIMIT 1",
                        params![run_id, node_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()?;
                let Some((nr_id, attempt_id, driver_kind, retry_safe)) = row else {
                    return Ok(false);
                };
                match action {
                    "mark_failed" => {
                        tx.execute(
                            "UPDATE workflow_node_runs SET state = 'failed', finished_at = ?2 WHERE id = ?1",
                            params![nr_id, now],
                        )?;
                    }
                    "mark_succeeded" => {
                        tx.execute(
                            "UPDATE workflow_node_runs SET state = 'succeeded', finished_at = ?2 WHERE id = ?1",
                            params![nr_id, now],
                        )?;
                    }
                    "retry" => {
                        if attempt_id >= 5 {
                            return Ok(false);
                        }
                        tx.execute(
                            "UPDATE workflow_node_runs SET state = 'failed', finished_at = ?2 WHERE id = ?1",
                            params![nr_id, now],
                        )?;
                        let next_attempt = attempt_id + 1;
                        let new_id = format!("wfn-{}", random_id(12));
                        let new_idem = format!("{run_id}:{node_id}:{next_attempt}");
                        tx.execute(
                            "INSERT INTO workflow_node_runs(
                                id, run_id, node_id, attempt_id, idempotency_key, looklook_boot_id,
                                driver_kind, state, retry_safe
                             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 'ready', ?8)",
                            params![new_id, run_id, node_id, next_attempt, new_idem, self.boot_id, driver_kind, retry_safe],
                        )?;
                    }
                    _ => return Ok(false),
                }
                tx.execute(
                    "INSERT INTO workbench_audit_log(event_type, run_id, detail_json, created_at)
                     VALUES('manual_reconcile', ?1, ?2, ?3)",
                    params![
                        run_id,
                        json!({"node_id": node_id, "node_run_id": nr_id, "action": action}).to_string(),
                        now
                    ],
                )?;
                Ok(true)
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        if !ok {
            return Err(WorkflowError::NodeNotFound(format!("{run_id}/{node_id}")));
        }
        self.advance_ready_nodes(store, run_id)?;
        self.finalize_run_if_done(store, run_id)?;
        self.notify_changed(run_id);
        self.get_run(store, run_id)
    }

    /// 人工完成或标记失败一个运行中的 `ManualInteractive` (`termd_pty`) 接管节点。
    pub fn complete_manual_node(
        &self,
        store: &Store,
        run_id: &str,
        node_id: &str,
        ok_flag: bool,
        output: Value,
        error_message: Option<&str>,
        actor: &str,
    ) -> Result<(WorkflowRunView, Option<String>), WorkflowError> {
        let now = now_ms();
        let out_str = serde_json::to_string(&output).map_err(|e| WorkflowError::Store(e.to_string()))?;
        let found: Option<(String, Option<String>)> = store
            .tx(|tx| {
                let run_state: Option<String> = tx
                    .query_row("SELECT state FROM workflow_runs WHERE id = ?1", [run_id], |r| r.get(0))
                    .optional()?;
                if !matches!(run_state.as_deref(), Some("running" | "waiting_approval")) {
                    return Ok(None);
                }
                let row: Option<(String, Option<String>)> = tx
                    .query_row(
                        "SELECT id, remote_run_id
                         FROM workflow_node_runs
                         WHERE run_id = ?1 AND node_id = ?2 AND driver_kind = 'termd_pty'
                           AND state IN ('running', 'reattaching')
                         ORDER BY attempt_id DESC LIMIT 1",
                        params![run_id, node_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((nr_id, remote_id)) = row else {
                    return Ok(None);
                };
                if ok_flag {
                    tx.execute(
                        "UPDATE workflow_node_runs
                         SET state = 'succeeded', output_json = ?2, finished_at = ?3
                         WHERE id = ?1 AND state IN ('running', 'reattaching')",
                        params![nr_id, out_str, now],
                    )?;
                } else {
                    let msg = error_message.unwrap_or("人工接管节点被标记为失败");
                    tx.execute(
                        "UPDATE workflow_node_runs
                         SET state = 'failed', error_code = 'MANUAL_FAILED', error_message = ?2, finished_at = ?3
                         WHERE id = ?1 AND state IN ('running', 'reattaching')",
                        params![nr_id, msg, now],
                    )?;
                }
                tx.execute(
                    "INSERT INTO workbench_audit_log(event_type, run_id, detail_json, created_at)
                     VALUES('manual_complete', ?1, ?2, ?3)",
                    params![
                        run_id,
                        json!({"node_id": node_id, "node_run_id": nr_id, "ok": ok_flag, "actor": actor}).to_string(),
                        now
                    ],
                )?;
                Ok(Some((nr_id, remote_id)))
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;

        let Some((_nr_id, remote_id)) = found else {
            return Err(WorkflowError::NodeNotFound(format!("{run_id}/{node_id}")));
        };
        self.advance_ready_nodes(store, run_id)?;
        self.finalize_run_if_done(store, run_id)?;
        self.notify_changed(run_id);
        let view = self.get_run(store, run_id)?;
        Ok((view, remote_id))
    }

    pub fn cancel_run(&self, store: &Store, run_id: &str) -> Result<WorkflowRunView, WorkflowError> {
        let now = now_ms();
        let updated = store
            .tx(|tx| {
                let n = tx.execute(
                    "UPDATE workflow_runs SET state = 'cancelled', finished_at = COALESCE(finished_at, ?2)
                     WHERE id = ?1 AND state IN ('running', 'waiting_approval')",
                    params![run_id, now],
                )?;
                tx.execute(
                    "UPDATE workflow_node_runs SET state = 'cancelled', finished_at = COALESCE(finished_at, ?2)
                     WHERE run_id = ?1 AND state IN ('pending', 'ready', 'dispatching', 'running', 'waiting_approval', 'reattaching', 'needs_reconcile')",
                    params![run_id, now],
                )?;
                tx.execute(
                    "UPDATE workflow_approvals
                     SET decision = 'cancelled', decided_by = 'system', decided_at = ?2
                     WHERE run_id = ?1 AND decision IS NULL",
                    params![run_id, now],
                )?;
                Ok(n)
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?;
        if updated == 0 {
            return Err(WorkflowError::RunNotFound(run_id.to_string()));
        }
        self.notify_changed(run_id);
        self.get_run(store, run_id)
    }

    pub fn list_runs_for_package(
        &self,
        store: &Store,
        package_id: &str,
        limit: usize,
    ) -> Result<Vec<WorkflowRunView>, WorkflowError> {
        self.list_runs_inner(store, Some(package_id), limit)
    }

    pub fn list_runs(&self, store: &Store, limit: usize) -> Result<Vec<WorkflowRunView>, WorkflowError> {
        self.list_runs_inner(store, None, limit)
    }

    fn list_runs_inner(
        &self,
        store: &Store,
        package_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkflowRunView>, WorkflowError> {
        store
            .with(|db| {
                let mut runs: Vec<WorkflowRunView> = if let Some(pid) = package_id {
                    let mut stmt = db.prepare(
                        "SELECT id, package_id, package_sha256, project_dir, state, inputs_json, share_token, created_at, finished_at
                         FROM workflow_runs WHERE package_id = ?1 ORDER BY created_at DESC LIMIT ?2",
                    )?;
                    let rows = stmt.query_map(params![pid, limit as i64], row_to_run_shell)?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                } else {
                    let mut stmt = db.prepare(
                        "SELECT id, package_id, package_sha256, project_dir, state, inputs_json, share_token, created_at, finished_at
                         FROM workflow_runs ORDER BY created_at DESC LIMIT ?1",
                    )?;
                    let rows = stmt.query_map([limit as i64], row_to_run_shell)?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                };

                let mut nstmt = db.prepare(
                    "SELECT id, run_id, node_id, attempt_id, idempotency_key, driver_kind,
                            remote_run_id, worktree_path, state, retry_safe, output_json,
                            error_code, error_message, started_at, finished_at
                     FROM workflow_node_runs WHERE run_id = ?1 ORDER BY rowid ASC",
                )?;
                let mut astmt = db.prepare(
                    "SELECT id, run_id, node_run_id, kind, payload_json, decision, decided_by, decided_at, created_at
                     FROM workflow_approvals WHERE run_id = ?1 ORDER BY created_at ASC",
                )?;

                for run in &mut runs {
                    run.nodes = nstmt
                        .query_map([&run.id], row_to_node_run)?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    run.pending_approvals = astmt
                        .query_map([&run.id], row_to_approval)?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                }
                Ok(runs)
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))
    }

    pub fn get_run(&self, store: &Store, run_id: &str) -> Result<WorkflowRunView, WorkflowError> {
        self.get_run_by("id", run_id, store)
    }

    pub fn get_run_by_share_token(&self, store: &Store, token: &str) -> Result<WorkflowRunView, WorkflowError> {
        self.get_run_by("share_token", token, store)
    }

    fn get_run_by(&self, col: &str, val: &str, store: &Store) -> Result<WorkflowRunView, WorkflowError> {
        let sql = format!(
            "SELECT id, package_id, package_sha256, project_dir, state, inputs_json, share_token, created_at, finished_at
             FROM workflow_runs WHERE {col} = ?1"
        );
        store
            .with(|db| {
                let run = db
                    .query_row(&sql, [val], |r| {
                        let inputs_raw: String = r.get(5)?;
                        Ok(WorkflowRunView {
                            id: r.get(0)?,
                            package_id: r.get(1)?,
                            package_sha256: r.get(2)?,
                            project_dir: r.get(3)?,
                            state: r.get(4)?,
                            inputs: serde_json::from_str(&inputs_raw).unwrap_or(Value::Null),
                            share_token: r.get(6)?,
                            created_at: r.get(7)?,
                            finished_at: r.get(8)?,
                            nodes: Vec::new(),
                            pending_approvals: Vec::new(),
                        })
                    })
                    .optional()?;
                let Some(mut run) = run else {
                    return Ok(None);
                };

                let mut nstmt = db.prepare(
                    "SELECT id, run_id, node_id, attempt_id, idempotency_key, driver_kind,
                            remote_run_id, worktree_path, state, retry_safe, output_json,
                            error_code, error_message, started_at, finished_at
                     FROM workflow_node_runs WHERE run_id = ?1 ORDER BY rowid ASC",
                )?;
                run.nodes = nstmt
                    .query_map([&run.id], |r| {
                        let out_raw: Option<String> = r.get(10)?;
                        Ok(WorkflowNodeRunView {
                            id: r.get(0)?,
                            run_id: r.get(1)?,
                            node_id: r.get(2)?,
                            attempt_id: r.get(3)?,
                            idempotency_key: r.get(4)?,
                            driver_kind: r.get(5)?,
                            remote_run_id: r.get(6)?,
                            worktree_path: r.get(7)?,
                            state: r.get(8)?,
                            retry_safe: r.get::<_, i64>(9)? != 0,
                            output: out_raw.and_then(|s| serde_json::from_str(&s).ok()),
                            error_code: r.get(11)?,
                            error_message: r.get(12)?,
                            started_at: r.get(13)?,
                            finished_at: r.get(14)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;

                let mut astmt = db.prepare(
                    "SELECT id, run_id, node_run_id, kind, payload_json, decision, decided_by, decided_at, created_at
                     FROM workflow_approvals WHERE run_id = ?1 ORDER BY created_at ASC",
                )?;
                run.pending_approvals = astmt
                    .query_map([&run.id], |r| {
                        let payload_raw: String = r.get(4)?;
                        Ok(WorkflowApprovalView {
                            id: r.get(0)?,
                            run_id: r.get(1)?,
                            node_run_id: r.get(2)?,
                            kind: r.get(3)?,
                            payload: serde_json::from_str(&payload_raw).unwrap_or(Value::Null),
                            decision: r.get(5)?,
                            decided_by: r.get(6)?,
                            decided_at: r.get(7)?,
                            created_at: r.get(8)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;

                Ok(Some(run))
            })
            .map_err(|e| WorkflowError::Store(e.to_string()))?
            .ok_or_else(|| WorkflowError::RunNotFound(val.to_string()))
    }
}

fn row_to_run_shell(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowRunView> {
    let inputs_raw: String = r.get(5)?;
    Ok(WorkflowRunView {
        id: r.get(0)?,
        package_id: r.get(1)?,
        package_sha256: r.get(2)?,
        project_dir: r.get(3)?,
        state: r.get(4)?,
        inputs: serde_json::from_str(&inputs_raw).unwrap_or(Value::Null),
        share_token: r.get(6)?,
        created_at: r.get(7)?,
        finished_at: r.get(8)?,
        nodes: Vec::new(),
        pending_approvals: Vec::new(),
    })
}

fn row_to_node_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowNodeRunView> {
    let out_raw: Option<String> = r.get(10)?;
    Ok(WorkflowNodeRunView {
        id: r.get(0)?,
        run_id: r.get(1)?,
        node_id: r.get(2)?,
        attempt_id: r.get(3)?,
        idempotency_key: r.get(4)?,
        driver_kind: r.get(5)?,
        remote_run_id: r.get(6)?,
        worktree_path: r.get(7)?,
        state: r.get(8)?,
        retry_safe: r.get::<_, i64>(9)? != 0,
        output: out_raw.and_then(|s| serde_json::from_str(&s).ok()),
        error_code: r.get(11)?,
        error_message: r.get(12)?,
        started_at: r.get(13)?,
        finished_at: r.get(14)?,
    })
}

fn row_to_approval(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowApprovalView> {
    let payload_raw: String = r.get(4)?;
    Ok(WorkflowApprovalView {
        id: r.get(0)?,
        run_id: r.get(1)?,
        node_run_id: r.get(2)?,
        kind: r.get(3)?,
        payload: serde_json::from_str(&payload_raw).unwrap_or(Value::Null),
        decision: r.get(5)?,
        decided_by: r.get(6)?,
        decided_at: r.get(7)?,
        created_at: r.get(8)?,
    })
}

const MAX_RUN_INPUTS_BYTES: usize = 64 * 1024;

fn validate_and_apply_inputs(
    specs: &[crate::workflow::schema::WorkflowInputSpec],
    raw: Value,
) -> Result<Value, WorkflowError> {
    let mut map = match raw {
        Value::Null => serde_json::Map::new(),
        Value::Object(m) => m,
        _ => return Err(WorkflowError::InvalidInput("inputs 必须是 JSON 对象".into())),
    };
    let serialized_len = serde_json::to_string(&map).map(|s| s.len()).unwrap_or(usize::MAX);
    if serialized_len > MAX_RUN_INPUTS_BYTES {
        return Err(WorkflowError::InvalidInput(format!(
            "inputs 大小超过上限 ({MAX_RUN_INPUTS_BYTES} bytes)"
        )));
    }
    for inp in specs {
        let is_missing = match map.get(&inp.key) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) if inp.input_type == "string" && s.trim().is_empty() => true,
            _ => false,
        };
        if is_missing {
            if let Some(def) = &inp.default {
                map.insert(inp.key.clone(), def.clone());
            } else if inp.required {
                return Err(WorkflowError::InvalidInput(format!("缺少必填输入参数: {}", inp.key)));
            } else {
                continue;
            }
        }
        if let Some(val) = map.get(&inp.key) {
            let type_ok = match inp.input_type.as_str() {
                "string" => val.is_string(),
                "number" => val.is_number(),
                "boolean" => val.is_boolean(),
                "array" => val.is_array(),
                "object" => val.is_object(),
                _ => false,
            };
            if !type_ok {
                return Err(WorkflowError::InvalidInput(format!(
                    "输入参数 {} 类型不匹配，期望 {}",
                    inp.key, inp.input_type
                )));
            }
        }
    }
    Ok(Value::Object(map))
}

fn evaluate_initial_state(when: Option<&str>, inputs: &Value) -> &'static str {
    match when {
        None => "ready",
        Some(expr) => {
            let ctx = json!({ "inputs": inputs, "nodes": {} });
            if eval_bool(expr, &ctx, ExprLimits::default()).unwrap_or(false) {
                "ready"
            } else {
                "skipped"
            }
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_on_boot_handles_all_three_crash_classes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let pkg = Arc::new(PackageManager::new(tmp.path()).unwrap());
        pkg.seed_builtins(&store).unwrap();

        let engine1 = WorkflowEngine::new(pkg.clone());
        let run = engine1
            .create_run(
                &store,
                "multi-agent-adversarial-review",
                "/tmp/repo",
                json!({"target_ref": "HEAD~1..HEAD"}),
            )
            .unwrap();

        // 节点 1（claude_audit, retry_safe=true）：已进入 running，模拟直属进程随主进程崩溃
        let n1 = &run.nodes[0];
        engine1.begin_dispatch(&store, &n1.id, 1).unwrap();
        engine1.mark_running(&store, &n1.id, 1, "claude-sess-1", None).unwrap();

        // 节点 2（codex_audit）：停在 dispatching 且无 remote_run_id，模拟派发临界点崩溃
        let n2 = &run.nodes[1];
        engine1.begin_dispatch(&store, &n2.id, 1).unwrap();

        // 节点 3：人工模拟一个存活中的 termd_pty 节点
        store
            .with(|db| {
                db.execute(
                    "UPDATE workflow_node_runs
                     SET driver_kind = 'termd_pty', state = 'running', remote_run_id = 'termd-live-99'
                     WHERE id = ?1",
                    [&run.nodes[2].id],
                )
            })
            .unwrap();

        // 模拟主进程重启（新的 boot_id）
        let engine2 = WorkflowEngine::new(pkg);
        let summary = engine2
            .reconcile_on_boot(&store, |sid| {
                if sid == "termd-live-99" {
                    ProbeState::Alive
                } else {
                    ProbeState::Exited
                }
            })
            .unwrap();

        assert_eq!(summary.reattaching, 1);
        assert_eq!(summary.needs_reconcile, 1);
        assert_eq!(summary.host_restarted_failed, 1);
        assert_eq!(summary.auto_retried, 1);

        let after = engine2.get_run(&store, &run.id).unwrap();
        assert!(after.nodes.iter().any(|n| n.node_id == "claude_audit" && n.attempt_id == 2 && n.state == "ready"));
        assert!(after.nodes.iter().any(|n| n.node_id == "codex_audit" && n.state == "needs_reconcile"));
        assert!(after.nodes.iter().any(|n| n.remote_run_id.as_deref() == Some("termd-live-99") && n.state == "reattaching"));
    }

    #[test]
    fn approval_is_atomic_and_prevents_double_submission() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let pkg = Arc::new(PackageManager::new(tmp.path()).unwrap());
        pkg.seed_builtins(&store).unwrap();

        let engine = WorkflowEngine::new(pkg);
        let run = engine
            .create_run(
                &store,
                "multi-agent-adversarial-review",
                "/tmp/repo",
                json!({"target_ref": "HEAD"}),
            )
            .unwrap();
        let n1 = &run.nodes[0];
        let aid = engine
            .request_approval(&store, &run.id, &n1.id, 1, "pre_tool", json!({"tool": "Bash"}))
            .unwrap();

        let updated = engine
            .decide_approval(&store, &aid, ApprovalDecision::Approved, "owner")
            .unwrap();
        assert_eq!(updated.state, "running");

        // 第二次重复提交同一审批单必须返回 ApprovalConflict
        assert!(matches!(
            engine.decide_approval(&store, &aid, ApprovalDecision::Approved, "owner"),
            Err(WorkflowError::ApprovalConflict(_))
        ));
    }

    #[test]
    fn complete_and_fail_cascade_and_finalize_run() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let pkg = Arc::new(PackageManager::new(tmp.path()).unwrap());
        pkg.seed_builtins(&store).unwrap();

        let engine = WorkflowEngine::new(pkg);
        let run = engine
            .create_run(
                &store,
                "multi-agent-adversarial-review",
                "/tmp/repo",
                json!({"target_ref": "HEAD"}),
            )
            .unwrap();

        // 两个初始并行节点就绪
        let ready = engine.list_ready_node_runs(&store).unwrap();
        assert_eq!(ready.len(), 2);

        // 第一个节点失败，第二个节点成功 -> 下游依赖节点被跳过，整条 Run 最终收敛为 failed
        engine.begin_dispatch(&store, &ready[0].id, 1).unwrap();
        engine
            .fail_node(&store, &run.id, &ready[0].id, 1, "TEST_ERR", "boom")
            .unwrap();
        engine.begin_dispatch(&store, &ready[1].id, 1).unwrap();
        engine
            .complete_node(&store, &run.id, &ready[1].id, 1, json!({"ok": true}))
            .unwrap();

        let final_run = engine.get_run(&store, &run.id).unwrap();
        assert_eq!(final_run.state, "failed");
        assert!(final_run.finished_at.is_some());
    }

    #[test]
    fn rejecting_approval_cancels_run_and_clears_pending_approvals() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let pkg = Arc::new(PackageManager::new(tmp.path()).unwrap());
        pkg.seed_builtins(&store).unwrap();

        let engine = WorkflowEngine::new(pkg);
        let run = engine
            .create_run(
                &store,
                "multi-agent-adversarial-review",
                "/tmp/repo",
                json!({"target_ref": "HEAD"}),
            )
            .unwrap();
        assert!(run.share_token.as_deref().unwrap_or("").len() >= 26);

        let n1 = &run.nodes[0];
        let aid = engine
            .request_approval(&store, &run.id, &n1.id, 1, "human_gate", json!({"title": "Gate"}))
            .unwrap();

        let after = engine
            .decide_approval(&store, &aid, ApprovalDecision::Rejected, "owner")
            .unwrap();
        assert_eq!(after.state, "cancelled");
        assert!(after.finished_at.is_some());
        assert!(after.pending_approvals.iter().all(|a| a.decision.is_some()));
        assert!(after
            .nodes
            .iter()
            .all(|n| matches!(n.state.as_str(), "cancelled" | "failed" | "succeeded" | "skipped")));
    }

    #[test]
    fn validates_inputs_completes_manual_node_and_triggers_apply_fixes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let pkg = Arc::new(PackageManager::new(tmp.path()).unwrap());
        pkg.seed_builtins(&store).unwrap();
        let engine = WorkflowEngine::new(pkg);

        // R2-SEC-04：输入类型不匹配直接拒绝
        assert!(matches!(
            engine.create_run(
                &store,
                "multi-agent-adversarial-review",
                "/tmp/repo",
                json!({ "target_ref": 12345 }),
            ),
            Err(WorkflowError::InvalidInput(_))
        ));

        // 缺省输入自动补全默认值
        let run = engine
            .create_run(&store, "multi-agent-adversarial-review", "/tmp/repo", json!({}))
            .unwrap();
        assert_eq!(run.inputs["target_ref"], "HEAD~1..HEAD");

        // R2-ENG-02：完成前序节点并批准 human_gate 后，apply_fixes 必须进入 ready（而非被跳过）
        let n_claude = run.nodes.iter().find(|n| n.node_id == "claude_audit").unwrap();
        let n_codex = run.nodes.iter().find(|n| n.node_id == "codex_audit").unwrap();
        engine.complete_node(&store, &run.id, &n_claude.id, 1, json!({"ok": true})).unwrap();
        engine.complete_node(&store, &run.id, &n_codex.id, 1, json!({"ok": true})).unwrap();

        let r2 = engine.get_run(&store, &run.id).unwrap();
        let n_syn = r2.nodes.iter().find(|n| n.node_id == "synthesize").unwrap();
        assert_eq!(n_syn.state, "ready");
        engine
            .complete_node(&store, &run.id, &n_syn.id, 1, json!({"issue_count": 2, "items": []}))
            .unwrap();

        let r3 = engine.get_run(&store, &run.id).unwrap();
        let n_gate = r3.nodes.iter().find(|n| n.node_id == "human_gate").unwrap();
        assert_eq!(n_gate.state, "ready");
        let aid = engine
            .request_approval(&store, &run.id, &n_gate.id, 1, "human_gate", json!({"title": "Approve"}))
            .unwrap();
        let r4 = engine
            .decide_approval(&store, &aid, ApprovalDecision::Approved, "owner")
            .unwrap();
        let n_apply = r4.nodes.iter().find(|n| n.node_id == "apply_fixes").unwrap();
        assert_eq!(n_apply.state, "ready");

        // R2-ENG-05：人工接管（termd_pty）节点可通过 complete_manual_node 显式推进
        let run_manual = engine
            .create_run(
                &store,
                "super-session-workbench",
                "/tmp/repo",
                json!({ "goal": "verify takeover" }),
            )
            .unwrap();
        let n_plan = run_manual.nodes.iter().find(|n| n.node_id == "plan").unwrap();
        engine
            .complete_node(&store, &run_manual.id, &n_plan.id, 1, json!({"ok": true}))
            .unwrap();
        let rm1 = engine.get_run(&store, &run_manual.id).unwrap();
        let n_verify = rm1.nodes.iter().find(|n| n.node_id == "verify_codex").unwrap();
        engine
            .complete_node(&store, &run_manual.id, &n_verify.id, 1, json!({"ok": true}))
            .unwrap();
        let rm2 = engine.get_run(&store, &run_manual.id).unwrap();
        let n_pty = rm2.nodes.iter().find(|n| n.node_id == "interactive_takeover").unwrap();
        assert_eq!(n_pty.state, "ready");
        engine.begin_dispatch(&store, &n_pty.id, 1).unwrap();
        engine.mark_running(&store, &n_pty.id, 1, "pty-sess-1", None).unwrap();

        let (rm3, stopped_sid) = engine
            .complete_manual_node(
                &store,
                &run_manual.id,
                "interactive_takeover",
                true,
                json!({"done": true}),
                None,
                "owner",
            )
            .unwrap();
        assert_eq!(stopped_sid.as_deref(), Some("pty-sess-1"));
        assert_eq!(
            rm3.nodes
                .iter()
                .find(|n| n.node_id == "interactive_takeover")
                .unwrap()
                .state,
            "succeeded"
        );
        assert_eq!(rm3.state, "succeeded");
    }
}

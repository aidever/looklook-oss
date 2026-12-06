//! 飞书任务（Task v2）双向同步（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §6.3）：
//!
//! - 看看是主：同步标题、负责人（`members`）、截止时间（`due`）、完成状态（`completed_at`），飞书任务描述里附回看看的链接；
//! - 飞书侧改了负责人或勾完成 → 收到 `task.task.updated_v1` 事件后拉取最新状态，交由 Wave 3 钩子 [`apply_feishu_task_update`] 写回 `src/tasks.rs`。

use std::collections::HashMap;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Api;
use crate::gateway::App;
use crate::notify::load_feishu;
use crate::store::Store;

/// 本机存 task_id ↔ feishu_guid 的映射表
const SYNC_MAP_KEY: &str = "feishu.task_sync_map";

/// 一条任务的同步记录（Wave 3 `src/tasks.rs` 直接传进来）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSyncRecord {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_guid: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_open_id: Option<String>,
    /// 截止时间戳（毫秒）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<i64>,
    pub completed: bool,
    /// 回看看任务页的链接（放进飞书任务描述里）
    pub looklook_url: String,
}

/// 从飞书任务更新事件拉回来的变更（交给 Wave 3 更新本机任务）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskUpdateEvent {
    pub feishu_guid: String,
    pub task_id: Option<String>,
    pub title: String,
    pub assignee_open_id: Option<String>,
    pub due_ms: Option<i64>,
    pub completed: bool,
}

fn load_map(store: &Store) -> HashMap<String, String> {
    store.get(SYNC_MAP_KEY).ok().flatten().unwrap_or_default()
}

/// 记下 task_id → feishu_guid 映射
pub fn save_mapping(store: &Store, task_id: &str, feishu_guid: &str) {
    let mut m = load_map(store);
    m.insert(task_id.to_string(), feishu_guid.to_string());
    let _ = store.set(SYNC_MAP_KEY, &m);
}

pub fn guid_for_task(store: &Store, task_id: &str) -> Option<String> {
    load_map(store).get(task_id).cloned()
}

pub fn task_for_guid(store: &Store, feishu_guid: &str) -> Option<String> {
    load_map(store).into_iter().find(|(_, g)| g == feishu_guid).map(|(k, _)| k)
}

fn description_with_link(url: &str) -> String {
    if url.trim().is_empty() {
        String::new()
    } else {
        format!("LookLook: {}", url.trim())
    }
}

fn extract_looklook_url(desc: &str) -> String {
    desc.lines()
        .find_map(|l| l.trim().strip_prefix("LookLook:").map(|s| s.trim().to_string()))
        .unwrap_or_default()
}

fn completed_at_str(completed: bool) -> String {
    if completed { crate::util::system_ms().to_string() } else { "0".to_string() }
}

fn parse_feishu_task(v: &Value, task_id: &str) -> Result<TaskSyncRecord> {
    let guid = v["guid"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("飞书任务缺少 guid"))?.to_string();
    let title = v["summary"].as_str().unwrap_or_default().to_string();
    let desc = v["description"].as_str().unwrap_or_default();
    let due_ms = v["due"]["timestamp"].as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v["due"]["timestamp"].as_i64()).filter(|&n| n > 0);
    let completed = v["completed_at"].as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v["completed_at"].as_i64()).is_some_and(|n| n > 0);
    let assignee_open_id = v["members"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|m| m["role"].as_str().unwrap_or("assignee") == "assignee")
                .or_else(|| arr.first())
                .and_then(|m| m["id"].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    Ok(TaskSyncRecord {
        task_id: task_id.to_string(),
        feishu_guid: Some(guid),
        title,
        assignee_open_id,
        due_ms,
        completed,
        looklook_url: extract_looklook_url(desc),
    })
}

impl Api {
    /// 建一条飞书任务（`POST /open-apis/task/v2/tasks`），返回 `guid`
    pub async fn create_feishu_task(&self, record: &TaskSyncRecord) -> Result<String> {
        let mut body = json!({
            "summary": record.title,
            "description": description_with_link(&record.looklook_url),
            "completed_at": completed_at_str(record.completed),
        });
        if let Some(due) = record.due_ms.filter(|&d| d > 0) {
            body["due"] = json!({ "timestamp": due.to_string(), "is_all_day": false });
        }
        if let Some(oid) = record.assignee_open_id.as_deref().filter(|s| !s.is_empty()) {
            body["members"] = json!([{ "id": oid, "type": "user", "role": "assignee" }]);
        }
        let d = self.call(reqwest::Method::POST, "/open-apis/task/v2/tasks?user_id_type=open_id", &body).await?;
        d["task"]["guid"].as_str().filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| anyhow!("创建飞书任务没有返回 guid"))
    }

    /// 更新飞书任务（`PATCH /open-apis/task/v2/tasks/{guid}`）
    pub async fn update_feishu_task(&self, guid: &str, record: &TaskSyncRecord) -> Result<()> {
        let mut task = json!({
            "summary": record.title,
            "description": description_with_link(&record.looklook_url),
            "completed_at": completed_at_str(record.completed),
        });
        let mut fields = vec!["summary", "description", "completed_at"];
        if let Some(due) = record.due_ms.filter(|&d| d > 0) {
            task["due"] = json!({ "timestamp": due.to_string(), "is_all_day": false });
            fields.push("due");
        }
        let body = json!({ "task": task, "update_fields": fields });
        self.call(reqwest::Method::PATCH, &format!("/open-apis/task/v2/tasks/{guid}?user_id_type=open_id"), &body).await?;
        if let Some(oid) = record.assignee_open_id.as_deref().filter(|s| !s.is_empty()) {
            let mbody = json!({ "members": [{ "id": oid, "type": "user", "role": "assignee" }] });
            let _ = self.call(reqwest::Method::POST, &format!("/open-apis/task/v2/tasks/{guid}/add_members?user_id_type=open_id"), &mbody).await;
        }
        Ok(())
    }

    /// 取一条飞书任务（`GET /open-apis/task/v2/tasks/{guid}`）
    pub async fn get_feishu_task(&self, guid: &str) -> Result<Value> {
        let d = self.call(reqwest::Method::GET, &format!("/open-apis/task/v2/tasks/{guid}?user_id_type=open_id"), &Value::Null).await?;
        if d["task"].is_object() { Ok(d["task"].clone()) } else { Err(anyhow!("飞书任务返回为空")) }
    }
}

/// 推一条看看任务到飞书（新建或更新），并回填 `record.feishu_guid`
pub async fn push_task_to_feishu(api: &Api, record: &mut TaskSyncRecord) -> Result<String> {
    if let Some(guid) = record.feishu_guid.clone().filter(|s| !s.is_empty()) {
        api.update_feishu_task(&guid, record).await?;
        Ok(guid)
    } else {
        let guid = api.create_feishu_task(record).await?;
        record.feishu_guid = Some(guid.clone());
        Ok(guid)
    }
}

/// 从飞书拉取一条任务的最新字段
pub async fn pull_task_from_feishu(api: &Api, guid: &str, task_id: &str) -> Result<TaskSyncRecord> {
    let raw = api.get_feishu_task(guid).await?;
    parse_feishu_task(&raw, task_id)
}

/// 解析飞书任务更新事件，拉最新状态并返回 [`TaskUpdateEvent`]
pub async fn handle_task_event(store: &Store, api: &Api, ev: &Value) -> Result<Option<TaskUpdateEvent>> {
    let guid = ev["task_id"]
        .as_str()
        .or(ev["task_guid"].as_str())
        .or(ev["object_id"].as_str())
        .or(ev["task"]["guid"].as_str())
        .filter(|s| !s.is_empty());
    let Some(guid) = guid else { return Ok(None) };
    let task_id = task_for_guid(store, guid);
    let rec = pull_task_from_feishu(api, guid, task_id.as_deref().unwrap_or("")).await?;
    Ok(Some(TaskUpdateEvent {
        feishu_guid: guid.to_string(),
        task_id,
        title: rec.title,
        assignee_open_id: rec.assignee_open_id,
        due_ms: rec.due_ms,
        completed: rec.completed,
    }))
}

/// 收到飞书 `task.task.updated_v1` / `task.task.update_tenant_v1` 事件的入口
pub async fn on_task_updated(app: &App, ev: &Value) {
    let Some(f) = load_feishu(&app.store) else { return };
    let api = app.notify.api(&f);
    match handle_task_event(&app.store, &api, ev).await {
        Ok(Some(update)) => apply_feishu_task_update(app, update).await,
        Ok(None) => {}
        Err(e) => tracing::debug!(error = %e, "飞书任务更新事件处理失败"),
    }
}

/// 把飞书侧的任务变更（负责人 / 完成状态 / 标题 / 截止时间）同步回本机 `src/tasks.rs`（§6.3）
pub async fn apply_feishu_task_update(app: &App, update: TaskUpdateEvent) {
    let assignee_id = update.assignee_open_id.as_deref().map(|oid| {
        app.members
            .by_open_id(oid)
            .map(|m| m.id)
            .unwrap_or_else(|| oid.to_string())
    });
    let title = (!update.title.trim().is_empty()).then_some(update.title.as_str());
    match app.tasks.apply_feishu_update(
        &update.feishu_guid,
        title,
        assignee_id.as_deref(),
        update.due_ms.map(Some),
        Some(update.completed),
    ) {
        Ok(Some(task)) => {
            tracing::info!(
                task_id = %task.id,
                feishu_guid = %update.feishu_guid,
                completed = update.completed,
                assignee = ?assignee_id,
                "飞书任务变更已同步回本地看板"
            );
        }
        Ok(None) => {
            tracing::debug!(feishu_guid = %update.feishu_guid, "飞书任务未绑定本地任务，忽略");
        }
        Err(e) => {
            tracing::warn!(feishu_guid = %update.feishu_guid, error = ?e, "飞书任务变更写回本地失败");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feishu::fake::Fake;

    #[tokio::test]
    async fn push_and_pull_feishu_task() {
        let fake = Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let mut rec = TaskSyncRecord {
            task_id: "t_01".into(),
            feishu_guid: None,
            title: "接入飞书任务双向同步".into(),
            assignee_open_id: Some("ou_dev1".into()),
            due_ms: Some(1_765_000_000_000),
            completed: false,
            looklook_url: "https://u.r1.looklook.app/project?w=%2Frepo#t_01".into(),
        };

        let guid = push_task_to_feishu(&api, &mut rec).await.unwrap();
        assert_eq!(rec.feishu_guid.as_deref(), Some(guid.as_str()));

        let pulled = pull_task_from_feishu(&api, &guid, "t_01").await.unwrap();
        assert_eq!(pulled.title, "接入飞书任务双向同步");
        assert_eq!(pulled.assignee_open_id.as_deref(), Some("ou_dev1"));
        assert_eq!(pulled.due_ms, Some(1_765_000_000_000));
        assert!(!pulled.completed);
        assert_eq!(pulled.looklook_url, "https://u.r1.looklook.app/project?w=%2Frepo#t_01");

        // 更新：改负责人 + 标已完成
        rec.title = "接入飞书任务双向同步（已完成）".into();
        rec.assignee_open_id = Some("ou_dev2".into());
        rec.completed = true;
        push_task_to_feishu(&api, &mut rec).await.unwrap();

        let pulled2 = pull_task_from_feishu(&api, &guid, "t_01").await.unwrap();
        assert_eq!(pulled2.title, "接入飞书任务双向同步（已完成）");
        assert_eq!(pulled2.assignee_open_id.as_deref(), Some("ou_dev2"));
        assert!(pulled2.completed);
    }

    #[tokio::test]
    async fn handle_task_event_maps_store_guid() {
        let fake = Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let store = Store::memory().unwrap();
        let mut rec = TaskSyncRecord {
            task_id: "t_99".into(),
            feishu_guid: None,
            title: "验收卡片".into(),
            assignee_open_id: Some("ou_pm".into()),
            due_ms: None,
            completed: true,
            looklook_url: "https://u.test/tasks/t_99".into(),
        };
        let guid = push_task_to_feishu(&api, &mut rec).await.unwrap();
        save_mapping(&store, "t_99", &guid);
        assert_eq!(guid_for_task(&store, "t_99").as_deref(), Some(guid.as_str()));

        let ev = json!({ "task_guid": guid, "obj_type": 1 });
        let upd = handle_task_event(&store, &api, &ev).await.unwrap().unwrap();
        assert_eq!(upd.task_id.as_deref(), Some("t_99"));
        assert_eq!(upd.feishu_guid, guid);
        assert_eq!(upd.assignee_open_id.as_deref(), Some("ou_pm"));
        assert!(upd.completed);
    }
}

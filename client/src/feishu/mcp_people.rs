//! 找人 MCP 工具组（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §9）：
//!
//! - `notify_member`：给某个团队成员（单人模式下 = 自己 / 主人）发飞书私聊通知（没配飞书时记成本地通知）；
//! - `ask_human`：遇到业务歧义或需要选方案时，发飞书卡片问人并在内存里挂起等待（同时暴露 `GET /api/ask-human`
//!   和 `POST /api/ask-human/{id}/reply` 给网页端回答），默认最多等 30 分钟，超时返回 `"no_reply"`。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::card::{self, Act};
use crate::error::LocalError;
use crate::gateway::mcp::{self, Tool, ToolError, ToolGroup};
use crate::gateway::App;
use crate::members::{Caller, Member, OWNER};
use crate::notify::{load_feishu, load_rules, page_url};

/// `ask_human` 默认超时（30 分钟）
pub const DEFAULT_TIMEOUT_SECS: u64 = 1800;
/// `ask_human` 最长允许等 1 小时
pub const MAX_TIMEOUT_SECS: u64 = 3600;
/// 本地通知最多保留条数（单人/无飞书时记录）
const LOCAL_NOTICES_MAX: usize = 50;

/// 一个正在等回答的业务问题
#[derive(Debug, Clone, Serialize)]
pub struct PendingQuestion {
    pub id: String,
    pub question: String,
    pub options: Vec<String>,
    pub target_member_id: Option<String>,
    pub asked_by: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// 人的回答
#[derive(Debug, Clone)]
pub struct AskHumanReply {
    pub answer: String,
    pub answered_by: String,
}

struct Entry {
    info: PendingQuestion,
    tx: oneshot::Sender<AskHumanReply>,
}

/// 本地通知记录（单人未配飞书时落在这里）
#[derive(Debug, Clone, Serialize)]
pub struct LocalNotice {
    pub member_id: String,
    pub title: String,
    pub message: String,
    pub url: Option<String>,
    pub at: i64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 挂在 `Notifier` 上的待回答问题中心（每个 `App` 独立一份，方便并发测试隔离）
#[derive(Default)]
pub struct AskHumanHub {
    pending: Mutex<HashMap<String, Entry>>,
    local_notices: Mutex<Vec<LocalNotice>>,
}

impl AskHumanHub {
    /// 创建一个待回答问题，返回元信息和等待回答的 oneshot
    pub fn create(
        &self,
        question: String,
        options: Vec<String>,
        target_member_id: Option<String>,
        asked_by: String,
        timeout_secs: u64,
    ) -> (PendingQuestion, oneshot::Receiver<AskHumanReply>) {
        let now = crate::util::system_ms();
        let id = format!("ask_{}", crate::util::random_id(10));
        let info = PendingQuestion {
            id: id.clone(),
            question,
            options,
            target_member_id,
            asked_by,
            created_at: now,
            expires_at: now + (timeout_secs as i64) * 1000,
        };
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, Entry { info: info.clone(), tx });
        (info, rx)
    }

    /// 当前还在等回答的问题（顺手清掉已过期的）
    pub fn list(&self) -> Vec<PendingQuestion> {
        let now = crate::util::system_ms();
        let mut g = lock(&self.pending);
        g.retain(|_, e| e.info.expires_at > now);
        let mut out: Vec<PendingQuestion> = g.values().map(|e| e.info.clone()).collect();
        out.sort_by_key(|q| q.created_at);
        out
    }

    /// 查单个待回答问题（用来按选项序号取选项文本）
    pub fn get(&self, id: &str) -> Option<PendingQuestion> {
        lock(&self.pending).get(id).map(|e| e.info.clone())
    }

    /// 回答一个问题（网页端或飞书卡片回调调用）
    pub fn reply(&self, id: &str, answer: String, answered_by: String) -> Result<PendingQuestion, LocalError> {
        let answer = answer.trim().to_string();
        if answer.is_empty() {
            return Err(LocalError::invalid("answer", "required"));
        }
        let entry = lock(&self.pending).remove(id).ok_or_else(LocalError::not_found)?;
        let info = entry.info.clone();
        let _ = entry.tx.send(AskHumanReply { answer, answered_by });
        Ok(info)
    }

    /// 超时清理
    pub fn remove(&self, id: &str) {
        lock(&self.pending).remove(id);
    }

    /// 记一条本地通知（未配飞书时兜底）
    pub fn push_local_notice(&self, n: LocalNotice) {
        let mut g = lock(&self.local_notices);
        g.push(n);
        if g.len() > LOCAL_NOTICES_MAX {
            let excess = g.len() - LOCAL_NOTICES_MAX;
            g.drain(..excess);
        }
    }

    pub fn local_notices(&self) -> Vec<LocalNotice> {
        lock(&self.local_notices).clone()
    }
}

/// 按 `member_id`（支持 `"owner"`、成员 id、飞书 `open_id`、成员名字）找人；单人模式下永远是主人
fn resolve_member(app: &App, raw: Option<&str>, fallback_caller: Option<&Caller>) -> Option<Member> {
    app.members.sync_owner_from_feishu();
    if app.members.is_solo() {
        return Some(app.members.owner());
    }
    let want = raw.map(str::trim).filter(|s| !s.is_empty());
    match want {
        None => Some(fallback_caller.map(|c| c.member.clone()).unwrap_or_else(|| app.members.owner())),
        Some(OWNER) => Some(app.members.owner()),
        Some(key) => app
            .members
            .get(key)
            .or_else(|| app.members.by_open_id(key))
            .or_else(|| {
                let low = key.to_lowercase();
                app.members.list().into_iter().find(|m| !m.name.is_empty() && m.name.to_lowercase() == low)
            }),
    }
}

/// `notify_member` 实现
pub async fn exec_notify_member(app: App, caller: Caller, args: Value) -> Result<Value, ToolError> {
    let title = args["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "title is required"))?;
    let message = args["message"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "message is required"))?;
    let url = args["url"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let target = resolve_member(&app, args["member_id"].as_str(), None)
        .ok_or_else(|| ToolError::failed("MEMBER_NOT_FOUND", "No member matched member_id. Use 'owner' or a valid member id/name."))?;
    let en = load_rules(&app.store).lang.starts_with("en");
    let from = if caller.member.name.is_empty() { caller.id().to_string() } else { caller.member.name.clone() };

    if let (Some(f), Some(open_id)) = (load_feishu(&app.store), target.feishu_id().map(str::to_string)) {
        let c = card::notify_member_card(en, title, message, &from, url);
        match app.notify.api(&f).send_card(&open_id, &c).await {
            Ok(msg_id) => {
                return Ok(json!({
                    "ok": true,
                    "delivered": "feishu",
                    "message_id": msg_id,
                    "member_id": target.id,
                    "member_name": target.name,
                }));
            }
            Err(e) => {
                tracing::warn!(error = %e, member = %target.id, "MCP notify_member：飞书发送失败，转记本地通知");
            }
        }
    }

    app.notify.ask_human.push_local_notice(LocalNotice {
        member_id: target.id.clone(),
        title: title.to_string(),
        message: message.to_string(),
        url: url.map(String::from),
        at: crate::util::system_ms(),
    });
    Ok(json!({
        "ok": true,
        "delivered": "local",
        "member_id": target.id,
        "member_name": target.name,
    }))
}

/// `ask_human` 实现
pub async fn exec_ask_human(app: App, caller: Caller, args: Value) -> Result<Value, ToolError> {
    let question = args["question"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "question is required"))?.to_string();
    let options: Vec<String> = args["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .take(6)
        .collect();
    let timeout_secs = args["timeout_secs"].as_u64().unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS);
    let target = resolve_member(&app, args["member_id"].as_str(), Some(&caller))
        .ok_or_else(|| ToolError::failed("MEMBER_NOT_FOUND", "No member matched member_id."))?;
    let asked_by = if caller.member.name.is_empty() { caller.id().to_string() } else { caller.member.name.clone() };
    let (info, rx) = app.notify.ask_human.create(question.clone(), options.clone(), Some(target.id.clone()), asked_by.clone(), timeout_secs);
    let ask_id = info.id.clone();

    let mut via_feishu = false;
    if let (Some(f), Some(open_id)) = (load_feishu(&app.store), target.feishu_id().map(str::to_string)) {
        let en = load_rules(&app.store).lang.starts_with("en");
        let url = page_url(&app, "");
        let base_act = Act { a: crate::feishu_bot::ASK_HUMAN_REPLY.into(), p: ask_id.clone(), ..Default::default() };
        let c = card::ask_human_card(en, &ask_id, &question, &options, &asked_by, &url, &base_act);
        if let Err(e) = app.notify.api(&f).send_card(&open_id, &c).await {
            tracing::warn!(error = %e, ask_id, "MCP ask_human：飞书卡片没发出去（仍可由网页端回答）");
        } else {
            via_feishu = true;
        }
    }

    match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
        Ok(Ok(reply)) => Ok(json!({
            "status": "answered",
            "id": ask_id,
            "answer": reply.answer,
            "answered_by": reply.answered_by,
            "via_feishu": via_feishu,
        })),
        _ => {
            app.notify.ask_human.remove(&ask_id);
            Ok(json!({
                "status": "no_reply",
                "id": ask_id,
                "answer": "no_reply",
                "via_feishu": via_feishu,
            }))
        }
    }
}

/// 在启动时向 `/mcp` 注册 `"people"` 工具组（`notify_member`、`ask_human`）
pub fn register_mcp() {
    mcp::register(ToolGroup {
        name: "people",
        instructions: "People (notify_member, ask_human): ONLY for unattended/background runs or explicitly notifying another teammate. When the user is actively chatting in this session, reply or ask directly in chat — NEVER call ask_human (it blocks up to 30 min on a Feishu card) or notify_member for routine replies.".into(),
        instructions_fn: None,
        visible: mcp::visible_to_all,
        tools: vec![
            Tool::new(
                json!({
                    "name": "notify_member",
                    "title": "Notify a team member",
                    "description": "Send an async notification (Feishu DM if configured, otherwise local notification) to a team member or 'owner'. ONLY use when explicitly asked to notify someone or at the end of an unattended/background run — do not call for normal interactive replies.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "member_id": { "type": "string", "description": "Target member id, Feishu open_id, name, or 'owner' (defaults to 'owner')" },
                            "title": { "type": "string", "description": "Short notification title" },
                            "message": { "type": "string", "description": "Notification body" },
                            "url": { "type": "string", "description": "Optional URL button to open" }
                        },
                        "required": ["title", "message"]
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| Box::pin(exec_notify_member(app, caller, args)),
            ),
            Tool::new(
                json!({
                    "name": "ask_human",
                    "title": "Ask a human a business question",
                    "description": "Ask a team member (or the owner) a business/product question via a Feishu interactive card and web UI, blocking up to 30 min until answered. ONLY use in unattended/background tasks or when asking a different teammate — NEVER use when the user is actively chatting with you (ask directly in chat instead) and never to ask permission to run commands.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "member_id": { "type": "string", "description": "Optional target member id, open_id, name, or 'owner'" },
                            "question": { "type": "string", "description": "Clear business question for the human" },
                            "options": { "type": "array", "items": { "type": "string" }, "description": "Optional quick-choice buttons (up to 6)" },
                            "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "description": "Seconds to wait for a reply (default 1800 = 30 min)" }
                        },
                        "required": ["question"]
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| Box::pin(exec_ask_human(app, caller, args)),
            ),
        ],
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feishu::fake::Fake;
    use crate::notify::{save_feishu, Feishu};

    fn test_app() -> App {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.keep();
        crate::ssh_transfer::e2e::app(&home, "http://127.0.0.1:9", "dev1", ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]))
    }

    #[tokio::test]
    async fn notify_member_solo_local_and_feishu() {
        let app = test_app();
        let caller = app.members.owner_caller();

        // 未配飞书 → 本地通知兜底
        let r = exec_notify_member(app.clone(), caller.clone(), json!({ "title": "构建完成", "message": "测试全绿" })).await.unwrap();
        assert_eq!(r["delivered"], "local");
        assert_eq!(app.notify.ask_human.local_notices().len(), 1);

        // 配了飞书（直连 Fake）→ 发飞书卡片
        let fake = Fake::start().await;
        let api = crate::feishu::Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_t", "sec");
        app.notify.set_test_api("feishu", "cli_t", "sec", std::sync::Arc::new(api));
        save_feishu(&app, Some(&Feishu { app_id: "cli_t".into(), app_secret: "sec".into(), domain: "feishu".into(), open_id: Some("ou_owner".into()), ..Default::default() })).unwrap();

        let r2 = exec_notify_member(app.clone(), caller, json!({ "member_id": "owner", "title": "里程碑", "message": "已上线", "url": "https://u.test" })).await.unwrap();
        assert_eq!(r2["delivered"], "feishu");
        assert!(fake.reqs().iter().any(|req| req.path.contains("receive_id_type=open_id") && req.text().contains("里程碑")));
    }

    #[tokio::test]
    async fn ask_human_answered_and_timeout() {
        let app = test_app();
        let caller = app.members.owner_caller();

        // 1. 网页端回答
        let app2 = app.clone();
        let caller2 = caller.clone();
        let fut = tokio::spawn(async move {
            exec_ask_human(app2, caller2, json!({ "question": "选哪个方案？", "options": ["A", "B"], "timeout_secs": 10 })).await
        });
        let ask_id = loop {
            if let Some(q) = app.notify.ask_human.list().into_iter().next() {
                break q.id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        app.notify.ask_human.reply(&ask_id, "A".into(), OWNER.into()).unwrap();
        let res = fut.await.unwrap().unwrap();
        assert_eq!(res["status"], "answered");
        assert_eq!(res["answer"], "A");

        // 2. 超时返回 no_reply
        let res_timeout = exec_ask_human(app.clone(), caller, json!({ "question": "没人回", "timeout_secs": 1 })).await.unwrap();
        assert_eq!(res_timeout["status"], "no_reply");
        assert_eq!(res_timeout["answer"], "no_reply");
        assert!(app.notify.ask_human.list().is_empty());
    }
}

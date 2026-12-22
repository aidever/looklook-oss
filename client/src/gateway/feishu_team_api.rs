//! 飞书群绑定项目与 `ask_human` 网页回答接口（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §8、§9）：
//!
//! - `GET /api/feishu/groups`（成员+）：列出机器人所在的群 + 已绑定的项目 + 开关与限流配置；
//! - `POST /api/feishu/groups/bind`（管理员）：绑群到项目 → 拉群成员自动入成员表 → 加群标签页；
//! - `POST /api/feishu/groups/unbind`（管理员）：删群标签页 → 解绑群；
//! - `PATCH /api/feishu/groups/{chat_id}`（管理员）：改 `auto_minutes` / `sync_feishu_tasks` / 限流；
//! - `GET /api/ask-human`、`POST /api/ask-human/{id}/reply`（已登录成员）：网页端查看并回答 MCP `ask_human` 挂起的业务问题。

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::App;
use crate::error::LocalError;
use crate::feishu_bot::{self, GroupBinding};
use crate::members::{self, Caller, Perm, Role};
use crate::notify::{load_feishu, page_url};

type R<T> = Result<T, LocalError>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/feishu/groups", get(list_groups))
        .route("/feishu/groups/bind", post(bind_group))
        .route("/feishu/groups/unbind", post(unbind_group))
        .route("/feishu/groups/{chat_id}", patch(patch_group))
        .route("/ask-human", get(list_ask_human))
        .route("/ask-human/{id}/reply", post(reply_ask_human))
}

#[derive(Default)]
struct GroupRow {
    chat_id: String,
    name: String,
    avatar: String,
    project: Option<String>,
    binding: Option<GroupBinding>,
}

/// `GET /api/feishu/groups`（成员+）：机器人加入的群 + 已绑定/最近见过的群合并返回
async fn list_groups(State(app): State<App>, caller: Caller) -> R<Json<Value>> {
    if caller.role() < Role::Member {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "feishu_groups"));
    }
    let f = load_feishu(&app.store);
    let configured = f.is_some();
    let bound_owner = f.as_ref().is_some_and(|x| x.open_id.is_some());
    let mut map: BTreeMap<String, GroupRow> = BTreeMap::new();
    let mut fetch_error: Option<String> = None;

    if let Some(f) = &f {
        match app.notify.api(f).bot_chats().await {
            Ok(chats) => {
                for c in chats {
                    map.insert(
                        c.chat_id.clone(),
                        GroupRow { chat_id: c.chat_id, name: c.name, avatar: c.avatar, project: None, binding: None },
                    );
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "飞书群列表拉取失败，回退到本地已绑定/见过的群");
                fetch_error = Some(e.to_string());
            }
        }
    }

    for g in feishu_bot::seen_groups(&app.store) {
        map.entry(g.chat_id.clone()).or_insert_with(|| GroupRow { chat_id: g.chat_id, ..Default::default() });
    }
    let bindings = feishu_bot::load_group_bindings(&app.store);
    for (chat_id, b) in bindings {
        let row = map.entry(chat_id.clone()).or_insert_with(|| GroupRow { chat_id, ..Default::default() });
        if row.name.is_empty() && !b.name.is_empty() {
            row.name = b.name.clone();
        }
        row.binding = Some(b);
    }
    for proj in app.members.projects() {
        for chat_id in proj.groups {
            let row = map.entry(chat_id.clone()).or_insert_with(|| GroupRow { chat_id, ..Default::default() });
            row.project = Some(proj.project.clone());
        }
    }

    let (def_user, def_group) = feishu_bot::default_rate_limits(&app.store);
    let mut groups: Vec<Value> = map
        .into_values()
        .map(|r| {
            let b = r.binding.unwrap_or_else(|| GroupBinding { chat_id: r.chat_id.clone(), per_user_hour: def_user, per_group_hour: def_group, ..Default::default() });
            json!({
                "chat_id": r.chat_id,
                "name": r.name,
                "avatar": r.avatar,
                "project": r.project,
                "auto_minutes": b.auto_minutes,
                "sync_feishu_tasks": b.sync_feishu_tasks,
                "tab_id": b.tab_id,
                "per_user_hour": b.per_user_hour,
                "per_group_hour": b.per_group_hour,
            })
        })
        .collect();
    // 已绑定的排前面
    groups.sort_by_key(|g| g["project"].is_null());
    Ok(Json(json!({
        "groups": groups,
        "configured": configured,
        "bound": bound_owner,
        "fetch_error": fetch_error,
    })))
}

#[derive(Deserialize)]
struct BindReq {
    chat_id: String,
    project: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    auto_minutes: Option<bool>,
    #[serde(default)]
    sync_feishu_tasks: Option<bool>,
    #[serde(default)]
    per_user_hour: Option<u32>,
    #[serde(default)]
    per_group_hour: Option<u32>,
}

/// `POST /api/feishu/groups/bind`（管理员）：
/// 1. 在 `app.members` 里把群绑到项目；
/// 2. 拉群成员并调用 `admit_from_groups` 自动加入成员表；
/// 3. 给群添加项目标签页（`tabs.rs`）并记下 `tab_id`。
async fn bind_group(State(app): State<App>, caller: Caller, Json(req): Json<BindReq>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let chat_id = req.chat_id.trim().to_string();
    let project = members::project_key(&req.project);
    if chat_id.is_empty() || chat_id.len() > 100 {
        return Err(LocalError::invalid("chat_id", "required"));
    }
    if project.is_empty() {
        return Err(LocalError::invalid("project", "required"));
    }

    let old = feishu_bot::get_group_binding(&app.store, &chat_id);
    app.members.bind_group(&project, &chat_id)?;

    let (def_user, def_group) = feishu_bot::default_rate_limits(&app.store);
    let mut binding = GroupBinding {
        chat_id: chat_id.clone(),
        name: req.name.or_else(|| old.as_ref().map(|o| o.name.clone())).unwrap_or_default(),
        auto_minutes: req.auto_minutes.unwrap_or_else(|| old.as_ref().is_some_and(|o| o.auto_minutes)),
        sync_feishu_tasks: req.sync_feishu_tasks.unwrap_or_else(|| old.as_ref().is_some_and(|o| o.sync_feishu_tasks)),
        tab_id: old.as_ref().and_then(|o| o.tab_id.clone()),
        per_user_hour: req.per_user_hour.unwrap_or_else(|| old.as_ref().map_or(def_user, |o| o.per_user_hour)),
        per_group_hour: req.per_group_hour.unwrap_or_else(|| old.as_ref().map_or(def_group, |o| o.per_group_hour)),
    };

    let mut admitted: usize = 0;
    let mut tab_error: Option<String> = None;
    if let Some(f) = load_feishu(&app.store) {
        let api = app.notify.api(&f);
        // 同步群成员到成员表
        match api.chat_member_ids(&chat_id).await {
            Ok(ids) => {
                for oid in ids {
                    let (name, avatar) = match api.get_user_info(&oid).await {
                        Ok(u) => (u.name, u.avatar),
                        Err(_) => (String::new(), String::new()),
                    };
                    if app.members.admit_from_groups(&oid, &name, &avatar, &[chat_id.clone()]).is_some() {
                        admitted += 1;
                    }
                }
            }
            Err(e) => tracing::warn!(chat = %chat_id, error = %e, "绑群：拉群成员失败"),
        }
        // 换绑项目时先把旧标签页删掉，再建新的
        if let Some(old_tab) = binding.tab_id.take() {
            let _ = api.delete_chat_tabs(&chat_id, &[old_tab.as_str()]).await;
        }
        let base_url = page_url(&app, "").trim_end_matches('/').to_string();
        match api.bind_project_tab(&chat_id, &base_url, &project, &super::members_api::own_device(&app)).await {
            Ok(tab) => binding.tab_id = Some(tab.tab_id),
            Err(e) => {
                tracing::warn!(chat = %chat_id, error = %e, "绑群：创建群标签页失败");
                tab_error = Some(e.to_string());
            }
        }
    }

    let saved = feishu_bot::save_group_binding(&app.store, binding);
    feishu_bot::note_seen_group(&app.store, &chat_id);
    Ok(Json(json!({
        "chat_id": saved.chat_id,
        "name": saved.name,
        "project": project,
        "auto_minutes": saved.auto_minutes,
        "sync_feishu_tasks": saved.sync_feishu_tasks,
        "tab_id": saved.tab_id,
        "per_user_hour": saved.per_user_hour,
        "per_group_hour": saved.per_group_hour,
        "admitted": admitted,
        "tab_error": tab_error,
    })))
}

#[derive(Deserialize)]
struct UnbindReq {
    chat_id: String,
}

/// `POST /api/feishu/groups/unbind`（管理员）：删除群标签页并解绑项目
async fn unbind_group(State(app): State<App>, caller: Caller, Json(req): Json<UnbindReq>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let chat_id = req.chat_id.trim();
    if chat_id.is_empty() {
        return Err(LocalError::invalid("chat_id", "required"));
    }
    let old = feishu_bot::remove_group_binding(&app.store, chat_id);
    if let (Some(f), Some(tab_id)) = (load_feishu(&app.store), old.and_then(|b| b.tab_id)) {
        if let Err(e) = app.notify.api(&f).delete_chat_tabs(chat_id, &[tab_id.as_str()]).await {
            tracing::warn!(chat = %chat_id, tab = %tab_id, error = %e, "解绑群：删群标签页失败");
        }
    }
    app.members.unbind_group(chat_id)?;
    Ok(Json(json!({ "ok": true, "chat_id": chat_id })))
}

#[derive(Deserialize)]
struct PatchReq {
    auto_minutes: Option<bool>,
    sync_feishu_tasks: Option<bool>,
    per_user_hour: Option<u32>,
    per_group_hour: Option<u32>,
}

/// `PATCH /api/feishu/groups/{chat_id}`（管理员）：改自动妙记、同步飞书任务和限流
async fn patch_group(State(app): State<App>, caller: Caller, Path(chat_id): Path<String>, Json(req): Json<PatchReq>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let proj = app.members.project_of_group(&chat_id).ok_or_else(LocalError::not_found)?;
    let (def_user, def_group) = feishu_bot::default_rate_limits(&app.store);
    let mut b = feishu_bot::get_group_binding(&app.store, &chat_id).unwrap_or_else(|| GroupBinding {
        chat_id: chat_id.clone(),
        per_user_hour: def_user,
        per_group_hour: def_group,
        ..Default::default()
    });
    if let Some(v) = req.auto_minutes {
        b.auto_minutes = v;
    }
    if let Some(v) = req.sync_feishu_tasks {
        b.sync_feishu_tasks = v;
    }
    if let Some(v) = req.per_user_hour {
        b.per_user_hour = v;
    }
    if let Some(v) = req.per_group_hour {
        b.per_group_hour = v;
    }
    let saved = feishu_bot::save_group_binding(&app.store, b);
    Ok(Json(json!({
        "chat_id": saved.chat_id,
        "name": saved.name,
        "project": proj.project,
        "auto_minutes": saved.auto_minutes,
        "sync_feishu_tasks": saved.sync_feishu_tasks,
        "tab_id": saved.tab_id,
        "per_user_hour": saved.per_user_hour,
        "per_group_hour": saved.per_group_hour,
    })))
}

// ---------------- MCP `ask_human` 网页端接口 ----------------

async fn list_ask_human(State(app): State<App>, caller: Caller) -> Json<Value> {
    let items: Vec<_> = app
        .notify
        .ask_human
        .list()
        .into_iter()
        .filter(|q| caller.is_admin() || q.target_member_id.as_deref() == Some(caller.id()))
        .collect();
    Json(json!({ "items": items }))
}

#[derive(Deserialize)]
struct AskReplyReq {
    answer: String,
}

async fn reply_ask_human(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<AskReplyReq>) -> R<Json<Value>> {
    let target = app.notify.ask_human.get(&id).ok_or_else(LocalError::not_found)?;
    if !caller.is_admin() && target.target_member_id.as_deref() != Some(caller.id()) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "ask_human"));
    }
    let q = app.notify.ask_human.reply(&id, req.answer, caller.id().to_string())?;
    Ok(Json(json!({ "ok": true, "id": q.id })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feishu::fake::Fake;
    use crate::notify::{save_feishu, Feishu};

    fn test_app() -> App {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.keep();
        crate::ssh_transfer::e2e::app(&home, "http://127.0.0.1:9", "dev1", ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]))
    }

    #[tokio::test]
    async fn bind_patch_list_and_unbind_group() {
        let app = test_app();
        let fake = Fake::start().await;
        let api = crate::feishu::Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_api", "sec");
        app.notify.set_test_api("feishu", "cli_api", "sec", std::sync::Arc::new(api));
        save_feishu(&app, Some(&Feishu { app_id: "cli_api".into(), app_secret: "sec".into(), domain: "feishu".into(), open_id: Some("ou_owner".into()), ..Default::default() })).unwrap();
        let admin = app.members.owner_caller();

        // 1. 绑定群 → 同步群成员 + 创建群标签页
        let bound = bind_group(
            State(app.clone()),
            admin.clone(),
            Json(BindReq {
                chat_id: "oc_group".into(),
                project: "/work/demo".into(),
                name: Some("产品研发群".into()),
                auto_minutes: Some(true),
                sync_feishu_tasks: Some(false),
                per_user_hour: Some(8),
                per_group_hour: Some(40),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(bound["project"], "/work/demo");
        assert_eq!(bound["auto_minutes"], true);
        let tab_id = bound["tab_id"].as_str().expect("应创建群标签页").to_string();
        assert!(app.members.by_open_id("ou_grp").is_some(), "应自动拉进群成员 ou_grp");
        assert!(app.members.by_open_id("ou_abc").is_some(), "应自动拉进群成员 ou_abc");
        assert_eq!(fake.tabs.lock().unwrap().get("oc_group").unwrap().len(), 1);

        // 2. PATCH 修改开关与限流
        let patched = patch_group(
            State(app.clone()),
            admin.clone(),
            Path("oc_group".into()),
            Json(PatchReq { auto_minutes: Some(false), sync_feishu_tasks: Some(true), per_user_hour: Some(12), per_group_hour: None }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(patched["auto_minutes"], false);
        assert_eq!(patched["sync_feishu_tasks"], true);
        assert_eq!(patched["per_user_hour"], 12);

        // 3. GET 列表包含绑定信息；协作者被拒
        let listed = list_groups(State(app.clone()), admin.clone()).await.unwrap().0;
        let g = listed["groups"].as_array().unwrap().iter().find(|x| x["chat_id"] == "oc_group").unwrap();
        assert_eq!(g["project"], "/work/demo");
        assert_eq!(g["tab_id"], tab_id);
        let viewer = Caller::internal(app.members.by_open_id("ou_grp").unwrap(), false);
        assert_eq!(list_groups(State(app.clone()), viewer).await.unwrap_err().code, "ROLE_FORBIDDEN");

        // 4. 解绑群 → 删掉群标签页 + 解绑项目
        let _ = unbind_group(State(app.clone()), admin, Json(UnbindReq { chat_id: "oc_group".into() })).await.unwrap();
        assert!(app.members.project_of_group("oc_group").is_none());
        assert!(fake.tabs.lock().unwrap().get("oc_group").unwrap().is_empty(), "解绑应删除群标签页");
    }

    #[tokio::test]
    async fn ask_human_http_list_and_reply() {
        let app = test_app();
        let caller = app.members.owner_caller();
        let (q, rx) = app.notify.ask_human.create("要保留旧字段吗？".into(), vec!["保留".into(), "删掉".into()], None, "Codex".into(), 60);

        let list = list_ask_human(State(app.clone()), caller.clone()).await.0;
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(list["items"][0]["id"], q.id);

        let _ = reply_ask_human(State(app.clone()), caller, Path(q.id.clone()), Json(AskReplyReq { answer: "保留".into() })).await.unwrap();
        assert_eq!(rx.await.unwrap().answer, "保留");
        assert!(app.notify.ask_human.list().is_empty());
    }
}

//! Message-boundary copies are private. Never replay a tool or send a turn at creation.
use super::App;
use crate::{actor::Actor, error::LocalError, instances::Input};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct CopyAt {
    session: String,
    key: String,
    operation: String,
    preview: Option<String>,
    #[serde(default)]
    edit: bool,
    #[serde(default)]
    isolated: bool,
    #[serde(default)]
    collaborate: bool,
    #[serde(default)]
    native: bool,
}

fn cut(items: &[Value], key: &str, edit: bool) -> Result<Value, LocalError> {
    let end = items
        .iter()
        .position(|i| i["key"] == key)
        .ok_or_else(|| LocalError::new("CHAT_EDIT_STALE"))?;
    let selected = &items[end];
    if !(selected["k"] == "user" || (!edit && selected["k"] == "assistant")) {
        return Err(LocalError::invalid("key", "invalid"));
    }
    let mut history = Vec::new();
    let mut size = 0;
    let mut partial = false;
    let mut images = 0;
    for i in items[..end + usize::from(!edit)].iter().rev() {
        let text = match i["k"].as_str() {
            Some("user") => {
                images += i["images"].as_u64().unwrap_or(0);
                i["text"].as_str().unwrap_or("").to_owned()
            }
            Some("assistant") => i["blocks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["t"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        partial |= i["truncated"] == true;
        if text.is_empty() {
            continue;
        }
        let row =
            json!({"role":i["k"],"text":crate::diag::redact(&crate::ssh::scrub(&text,None),&[])});
        size += row.to_string().len() + 1;
        if size > 120_000 {
            partial = true;
            break;
        }
        history.push(row);
    }
    if history.is_empty() && !edit {
        return Err(LocalError::invalid("text", "too_long"));
    }
    history.reverse();
    Ok(json!({"messages":history,"partial":partial,"images":images,"ts":selected["ts"]}))
}

pub fn load(app: &App, id: &str) -> Result<Option<Value>, LocalError> {
    let data: Option<String> = app.store.with(|db| {
        db.query_row("SELECT snapshot FROM chat_branches WHERE id=?", [id], |r| {
            r.get(0)
        })
        .optional()
    })?;
    Ok(data.and_then(|s| serde_json::from_str(&s).ok()))
}

// Only one first send or explicit recipient change can own the snapshot.
// Re-read after taking the guard, as another client may have just consumed it.
pub(super) async fn pending(
    app: &App,
    id: &str,
) -> Result<Option<(tokio::sync::OwnedMutexGuard<()>, Value)>, LocalError> {
    let pending = app.store.with(|db| db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_branches WHERE id=? AND json_extract(snapshot,'$.pending')=1)",
        [id], |row| row.get::<_, bool>(0)))?;
    if !pending {
        return Ok(None);
    }
    let guard = app.chat.branch_guard(id).await;
    Ok(load(app, id)?
        .filter(|v| v["pending"] == true)
        .map(|snapshot| (guard, snapshot)))
}

pub(super) fn save(app: &App, id: &str, snapshot: &Value) -> Result<(), LocalError> {
    app.store.with(|db| {
        db.execute(
            "UPDATE chat_branches SET snapshot=? WHERE id=?",
            params![snapshot.to_string(), id],
        )
    })?;
    Ok(())
}

// Keep an endpoint fingerprint, never a credential, in the private copy.
// A deleted profile must not silently send the copied history to the default.
pub(super) fn recipient(app: &App, id: &str, target: Option<&str>) -> Result<String, LocalError> {
    use crate::{agy_profiles as ag, claude_profiles as cl, codex_profiles as cx};
    let store = &app.store;
    let home = &app.paths.home;
    let changed = || LocalError::new("MODEL_ROUTE_CHANGED");
    let row = store.instance(id)?.ok_or_else(LocalError::not_found)?;
    let stamp = match row.launch.as_str() {
        "codex" => {
            let profile = target
                .map(str::to_owned)
                .or_else(|| cx::pinned(store, id))
                .unwrap_or_else(|| cx::default_id(store));
            let p = cx::get(store, &profile).ok_or_else(changed)?;
            if p.is_api() && !cx::usable(home, &p) {
                return Err(changed());
            }
            json!(["codex", profile, cx::provider_key(&p), p.proxy])
        }
        "claude" => {
            let profile = target
                .map(str::to_owned)
                .or_else(|| cl::pinned(store, id))
                .unwrap_or_else(|| cl::default_id(store));
            let p = cl::get(store, &profile).ok_or_else(changed)?;
            if p.kind == cl::Kind::Api && !cl::key_set(home, &profile) {
                return Err(changed());
            }
            json!(["claude", profile, cl::provider_key(&p), p.proxy])
        }
        "agy" => {
            let profile = target
                .map(str::to_owned)
                .or_else(|| ag::pinned(store, id))
                .unwrap_or_else(|| ag::default_id(store));
            ag::get(store, &profile).ok_or_else(changed)?;
            json!(["agy", profile])
        }
        _ => return Err(changed()),
    };
    Ok(crate::translator::sha256_hex(&stamp.to_string()))
}

pub(super) fn check_recipient(snapshot: &Value, actual: &str) -> Result<(), LocalError> {
    if snapshot["recipient"] == actual || snapshot["next_recipient"] == actual {
        return Ok(());
    }
    Err(LocalError::new("MODEL_ROUTE_CHANGED"))
}

#[derive(Deserialize)]
pub struct Preview {
    key: Option<String>,
    session: Option<String>,
    #[serde(default)]
    edit: bool,
}

fn preview(snapshot: &Value, native: bool) -> Value {
    let messages = snapshot["messages"].as_array().unwrap();
    let first = messages.first().and_then(|m| m["text"].as_str()).unwrap_or("");
    json!({
        "count": messages.len(), "first": first.chars().take(80).collect::<String>(),
        "partial": snapshot["partial"], "images": snapshot["images"], "native": native,
        "version": crate::translator::sha256_hex(&snapshot.to_string()),
    })
}

pub async fn get(
    State(app): State<App>,
    actor: Actor,
    Path(id): Path<String>,
    Query(query): Query<Preview>,
) -> Result<Json<Value>, LocalError> {
    if !actor.is_owner() {
        return Err(LocalError::not_found());
    }
    let Some(key) = query.key else {
        return Ok(Json(load(&app, &id)?.unwrap_or(Value::Null)));
    };
    app.controllers.require_write(&id, &actor)?;
    let source = app.instances.get(&id).await?;
    let (items, omitted, turn) = app.chat.branch_items(&id, &key).await?;
    if !crate::chat::binding(&app.store, &id).is_some_and(|b| Some(b.session_id) == query.session) {
        return Err(LocalError::new("CHAT_EDIT_STALE"));
    }
    let mut snapshot = cut(&items, &key, query.edit)?;
    if omitted { snapshot["partial"] = json!(true); }
    let native = turn.is_some() && source.row.launch == "codex" && app.instances.codex_app_mode(&source.row);
    Ok(Json(json!({"preview": preview(&snapshot, native)})))
}

pub async fn create(
    State(app): State<App>,
    actor: Actor,
    Path(id): Path<String>,
    Json(req): Json<CopyAt>,
) -> Result<Json<Value>, LocalError> {
    if !actor.is_owner() {
        return Err(LocalError::not_found());
    }
    app.controllers.require_write(&id, &actor)?;
    if !(12..=80).contains(&req.operation.len())
        || !req
            .operation
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err(LocalError::invalid("operation", "invalid"));
    }
    static CREATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = CREATE.lock().await;
    let op = format!("{}:{}", id, req.operation);
    let old: Option<String> = app.store.with(|db| {
        db.query_row(
            "SELECT id FROM chat_branches WHERE operation=?",
            [&op],
            |r| r.get(0),
        )
        .optional()
    })?;
    if let Some(old) = old {
        let mut prior = json!(app.instances.get(&old).await?);
        prior["branch"] = json!(true);
        prior["branch_native"] = json!(load(&app, &old)?.is_some_and(|s| s["native"] == true));
        prior["super_session"] = json!(super::orchestration::is_master(&app, &old));
        return Ok(Json(prior));
    }
    let source = app.instances.get(&id).await?;
    if !source.chat_ui || !matches!(source.row.launch.as_str(), "claude" | "codex" | "agy") {
        return Err(LocalError::new("CHAT_UNAVAILABLE"));
    }
    let check =
        || crate::chat::binding(&app.store, &id).is_some_and(|b| b.session_id == req.session);
    if !check() {
        return Err(LocalError::new("CHAT_EDIT_STALE"));
    }
    let (items, omitted, turn) = app.chat.branch_items(&id, &req.key).await?;
    let mut snapshot = cut(&items, &req.key, req.edit)?;
    if omitted {
        snapshot["partial"] = json!(true);
    }
    if !check() {
        return Err(LocalError::new("CHAT_EDIT_STALE"));
    }
    if req.preview.as_ref().is_some_and(|v| *v != crate::translator::sha256_hex(&snapshot.to_string())) {
        return Err(LocalError::new("CHAT_EDIT_STALE"));
    }
    snapshot["recipient"] = json!(recipient(&app, &id, None)?);
    let mut cwd = if source.row.launch == "codex" {
        app.chat.codex_current_cwd(&id)?
    } else {
        crate::instances::require_workdir(&source.row.workdir)?;
        source.row.workdir.clone()
    };
    if req.isolated {
        cwd = tokio::task::spawn_blocking(move || crate::chat::worktree::branch_directory(&cwd))
            .await
            .map_err(|_| LocalError::new("WORKTREE_FAILED"))??;
    }
    let input = Input {
        name: Some(format!(
            "{} · {}",
            if req.collaborate { "协作" } else { "副本" },
            source.row.name.chars().take(30).collect::<String>()
        )),
        project_parent: Some(id.clone()),
        workdir: Some(cwd),
        launch: Some(source.row.launch.clone()),
        chat_ui: Some(true),
        full_access: Some(false),
        private: Some(true),
        created_by: Some(actor.user_id().to_owned()),
        claude_profile: (source.row.launch == "claude")
            .then(|| crate::claude_profiles::for_instance(&app.store, &id).id),
        codex_profile: (source.row.launch == "codex")
            .then(|| crate::codex_profiles::for_instance(&app.store, &id).id),
        agy_profile: (source.row.launch == "agy")
            .then(|| crate::agy_profiles::for_instance(&app.store, &id).id),
        ..Default::default()
    };
    let v = app.instances.create(input).await?;
    let target = &v.row.id;
    snapshot["from"] = json!(id);
    snapshot["name"] = json!(source.row.name);
    snapshot["isolated"] = json!(req.isolated);
    snapshot["pending"] = json!(true);
    app.store.tx(|db| {
        db.execute(
            "INSERT INTO chat_branches(id,operation,snapshot) VALUES(?,?,?)",
            params![target, op, snapshot.to_string()],
        )?;
        if req.collaborate {
            db.execute("INSERT INTO super_sessions(id) VALUES(?)", [target])?;
        }
        Ok(())
    })?;
    app.controllers.register(target, actor.user_id());
    // Legacy or mid-turn copies keep the explicit text snapshot. Never fall
    // back to a whole-thread import when the endpoint lacks exact boundaries.
    if let Some(turn) = turn.filter(|_| {
        req.native
            && !req.edit
            && source.row.launch == "codex"
            && app.instances.codex_app_mode(&v.row)
    }) {
        if app
            .chat
            .fork_through(target, &req.session, &turn)
            .await
            .is_ok()
        {
            snapshot["pending"] = json!(false);
            snapshot["native"] = json!(true);
            snapshot["messages"] = json!([]);
            snapshot["partial"] = json!(false);
            snapshot["images"] = json!(0);
            save(&app, target, &snapshot)?;
        }
    }
    super::api::initialize_chat(&app, &v, None, None, true).await;
    let mut out = json!(app.instances.start(target).await?);
    out["super_session"] = json!(req.collaborate);
    out["branch"] = json!(true);
    out["branch_native"] = json!(snapshot["native"] == true);
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_send_requires_the_original_or_explicitly_selected_recipient() {
        let mut snapshot = json!({"recipient":"a"});
        assert!(check_recipient(&snapshot, "a").is_ok());
        assert!(check_recipient(&snapshot, "b").is_err());
        snapshot["next_recipient"] = json!("b");
        assert!(check_recipient(&snapshot, "b").is_ok());
        assert!(check_recipient(&snapshot, "c").is_err());
    }

    #[test]
    fn preview_reports_actual_cut_and_excludes_draft() {
        let items = json!([
            {"key":"1","k":"user","text":"x".repeat(120_000)},
            {"key":"2","k":"assistant","blocks":[{"t":"text","text":"kept"}]},
            {"key":"3","k":"user","text":"draft"}
        ]);
        let items = items.as_array().unwrap();
        let result = preview(&cut(items, "3", true).unwrap(), false);
        assert_eq!(result["partial"], true);
        assert_eq!(result["first"], "kept");
        assert_eq!(result["count"], 1);
        assert_ne!(result["version"], preview(&cut(items, "3", false).unwrap(), false)["version"]);
    }

    #[test]
    fn copy_stops_at_message_and_never_replays_tools() {
        let a = json!([{"k":"user","key":"1","text":"original"},{"k":"assistant","key":"2","blocks":[{"t":"text","text":"answer"},{"t":"tool_use","name":"forbidden"}]},{"k":"user","key":"3","text":"future"}]);
        let items = a.as_array().unwrap();
        let copy = cut(items, "2", false).unwrap();
        assert_eq!(copy["messages"].as_array().unwrap().len(), 2);
        assert!(!copy.to_string().contains("future"));
        assert!(!copy.to_string().contains("forbidden"));
        assert_eq!(cut(items, "3", true).unwrap()["messages"], copy["messages"]);
        assert!(cut(items, "missing", false).is_err());
    }
}

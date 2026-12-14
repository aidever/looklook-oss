//! Personal Assistant replies. This is intentionally not shared/threads or /btw.
//! Opening never sends a prompt: the normal ChatView owns every user submission.
use super::{core, App, Input, Json, LocalError, R, State};
use crate::assistant::replies::{self, Anchor, Reply};
use crate::members::{require, Caller, Perm};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct Open {
    parent: String,
    #[serde(default)]
    child: Option<String>,
    #[serde(default)]
    anchor: Option<Anchor>,
    #[serde(default)]
    index: Option<usize>,
}

#[derive(Deserialize)]
pub struct Feed {
    parent: String,
    before: String,
}

pub async fn feed(State(app): State<App>, caller: Caller, axum::extract::Query(query): axum::extract::Query<Feed>) -> R<Json<Value>> {
    if core::brain_id_for_member(&app.store, caller.id()).as_deref() != Some(query.parent.as_str()) {
        return Err(LocalError::not_found());
    }
    require(&app, &caller, Perm::ReadSession(&query.parent))?;
    let before = query.before.split_once(':').and_then(|(stamp, id)| Some((stamp.parse::<i64>().ok()?, id.parse::<i64>().ok()?)))
        .ok_or_else(|| LocalError::invalid("before", "invalid"))?;
    Ok(Json(replies::feed_page(&app.store, &query.parent, Some(before))?))
}

/// No transcript reads or warm-ups in the four-second Assistant poll.
pub fn index(app: &App, parent: Option<&str>) -> Option<Vec<Value>> {
    let entries = replies::links(&app.store, parent?).ok()?;
    Some(entries.into_iter().map(|link| {
        let brief = app.chat.brief(&link.id).unwrap_or(Value::Null);
        let mut item = json!(link);
        item["phase"] = brief["phase"].clone();
        item["board"] = brief["board"].clone();
        item["updated"] = json!(brief["active_at"].as_i64().unwrap_or_default().max(link.at));
        item
    }).collect())
}

fn result(app: &App, caller: &Caller, parent: &str, child: &str) -> R<Json<Value>> {
    let reply = replies::load(&app.store, child)?.filter(|r| r.parent == parent && r.link.id == child)
        .ok_or_else(LocalError::not_found)?;
    let meta = core::brain_meta(&app.store, child).ok_or_else(LocalError::not_found)?;
    if meta.shared || meta.member_id.as_deref() != Some(caller.id()) {
        return Err(LocalError::not_found());
    }
    require(app, caller, Perm::WriteSession(child))?;
    let row = app.store.instance(child)?.ok_or_else(LocalError::not_found)?;
    core::check_profile(&app.store, &app.paths.home, child, &row.launch)?;
    let profile = core::instance_profile(&app.store, child, &row.launch);
    let label = profile.as_deref().and_then(|p| match row.launch.as_str() {
        "claude" => crate::claude_profiles::get(&app.store, p).map(|x| x.name),
        "codex" => crate::codex_profiles::get(&app.store, p).map(|x| x.name),
        "agy" => crate::agy_profiles::get(&app.store, p).map(|x| x.name),
        _ => None,
    });
    Ok(Json(json!({
        "parent": parent, "id": child, "launch": row.launch, "profile": label,
        "anchor": reply.link.anchor, "text": reply.text, "clipped": reply.clipped, "images": reply.images,
    })))
}

fn profile(app: &App, parent: &str, engine: core::Engine) -> R<String> {
    core::check_profile(&app.store, &app.paths.home, parent, engine.launch())?;
    let id = core::instance_profile(&app.store, parent, engine.launch()).unwrap_or_else(|| match engine {
        core::Engine::Claude => crate::claude_profiles::default_id(&app.store),
        core::Engine::Codex => crate::codex_profiles::default_id(&app.store),
        core::Engine::Agy => crate::agy_profiles::default_id(&app.store),
    });
    core::validate_profile(&app.store, &app.paths.home, engine.launch(), &id)?;
    Ok(id)
}

async fn create(app: &App, caller: &Caller, mut reply: Reply, meta: core::BrainMeta, engine: core::Engine) -> R<String> {
    let launch = engine.launch();
    let pinned = profile(app, &reply.parent, engine)?;
    let input = Input {
        name: Some("助理 · 回复".into()),
        name_custom: Some(true),
        workdir: Some(core::dir_in(&app.paths, &meta.space).display().to_string()),
        launch: Some(launch.into()),
        chat_ui: Some(true),
        full_access: Some(false),
        created_by: Some(caller.id().into()),
        private: Some(true),
        claude_profile: (engine == core::Engine::Claude).then(|| pinned.clone()),
        codex_profile: (engine == core::Engine::Codex).then(|| pinned.clone()),
        agy_profile: (engine == core::Engine::Agy).then(|| pinned.clone()),
        ..Default::default()
    };
    let v = super::super::create_session(app, input, false).await?;
    let id = v.row.id.clone();
    reply.link.id.clone_from(&id);
    let finish = || -> R<()> {
        if engine == core::Engine::Claude && !app.instances.claude_sdk_mode(&v.row) {
            return Err(LocalError::new("ASSISTANT_UNAVAILABLE").with("engine", launch));
        }
        if core::brain_id_for_member(&app.store, caller.id()).as_deref() != Some(&reply.parent)
            || profile(app, &reply.parent, engine)? != pinned {
            return Err(LocalError::new("ASSISTANT_PROFILE_MISMATCH"));
        }
        core::set_selected_profile(&app.store, &id, Some(&pinned))?;
        core::check_profile(&app.store, &app.paths.home, &id, launch)?;
        core::prepare_for_brain(&app.paths, &app.store, &meta.space, &id, app.ui_addr)
            .map_err(|e| LocalError::new("INTERNAL").with("detail", e.to_string()))?;
        replies::register(&app.store, &reply, meta)?;
        Ok(())
    };
    if let Err(e) = finish() {
        let _ = core::set_selected_profile(&app.store, &id, None);
        let _ = app.instances.delete(&id).await;
        return Err(e);
    }
    app.chat.mark_brain(&id);
    Ok(id)
}

pub async fn open(State(app): State<App>, caller: Caller, Json(req): Json<Open>) -> R<Json<Value>> {
    require(&app, &caller, Perm::NewChat)?;
    let parent = &req.parent;
    if core::brain_id_for_member(&app.store, caller.id()).as_ref() != Some(parent) {
        return Err(LocalError::not_found());
    }
    require(&app, &caller, Perm::ReadSession(parent))?;
    require(&app, &caller, Perm::WriteSession(parent))?;
    let meta = core::brain_meta(&app.store, parent)
        .filter(|m| !m.shared && m.member_id.as_deref() == Some(caller.id())).ok_or_else(LocalError::not_found)?;
    let row = app.store.instance(parent)?.ok_or_else(LocalError::not_found)?;
    if let Some(child) = req.child {
        return result(&app, &caller, parent, &child);
    }
    let anchor = req.anchor.ok_or_else(LocalError::not_found)?;
    let index = req.index.and_then(|i| i.checked_add(1)).ok_or_else(LocalError::not_found)?;
    if anchor.session.is_empty() || anchor.session.len() > 512 || anchor.key.len() > 1024 || anchor.preview.len() > 400 {
        return Err(LocalError::invalid("anchor", "invalid"));
    }
    // Idempotent across double clicks, lost acknowledgments and simultaneous
    // openings on multiple devices. Opening does not wait on a model.
    static CREATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = CREATE.lock().await;
    if let Some(existing) = replies::links(&app.store, parent)?.iter().find(|x| x.anchor == anchor) {
        return result(&app, &caller, parent, &existing.id);
    }
    let same = || app.chat.brief(parent).is_some_and(|b| b["session_id"] == anchor.session);
    if !same() {
        return Err(LocalError::not_found());
    }
    let slice = app.chat.history(parent, index, 32).await?;
    let items = slice["items"].as_array().ok_or_else(LocalError::not_found)?;
    if !same() || slice["start"].as_u64().unwrap_or_default() as usize + items.len() != index {
        return Err(LocalError::not_found());
    }
    let reply = replies::capture(parent, anchor, items).ok_or_else(LocalError::not_found)?;
    let engine = core::Engine::parse(&row.launch).ok_or_else(LocalError::not_found)?;
    let id = create(&app, &caller, reply, meta, engine).await?;
    result(&app, &caller, parent, &id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resume_is_scoped_to_the_owner_parent_and_opening_profile() {
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[71u8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "reply-test", key);
        let caller = app.members.owner_caller();
        let alt = crate::agy_profiles::add(&app.store, home.path(), Some("Private")).unwrap();
        let engine = core::Engine::Agy;
        let input = Input {
            name: Some("Assistant".into()),
            workdir: Some(home.path().display().to_string()),
            launch: Some(engine.launch().into()),
            chat_ui: Some(true),
            agy_profile: Some(alt.id.clone()),
            ..Default::default()
        };
        let parent = app.instances.create(input).await.unwrap().row.id;
        core::set_brain_for_member(&app.store, caller.id(), core::DEFAULT_SPACE, engine, &parent).unwrap();
        core::save_settings(&app.store, core::Settings { engine, ..Default::default() }).unwrap();
        let meta = core::brain_meta(&app.store, &parent).unwrap();
        let anchor = Anchor { session: "orig".into(), key: "u1".into(), role: "user".into(), preview: "hello".into(), ts: None };
        let item = json!({"k":"user", "text":"hello", "key":"u1"});
        let reply = replies::capture(&parent, anchor.clone(), &[item]).unwrap();
        let id = create(&app, &caller, reply, meta, engine).await.unwrap();
        assert_ne!(id, parent);
        assert!(app.instances.is_private(&id));
        assert!(core::is_hidden(&app.store, &id));
        assert_eq!(core::brain_id(&app.store), Some(parent.clone()));
        assert_eq!(core::selected_profile(&app.store, &id), Some(alt.id.clone()));
        assert!(core::words(&app.store, Some(&id)).said().is_none());
        crate::agy_profiles::pin(&app.store, &parent, Some(crate::agy_profiles::OFFICIAL)).unwrap();
        let by_id = || Json(Open { parent: parent.clone(), child: Some(id.clone()), anchor: None, index: None });
        let by_anchor = || Json(Open { parent: parent.clone(), child: None, anchor: Some(anchor.clone()), index: Some(0) });
        let (one, two) = tokio::join!(
            open(State(app.clone()), caller.clone(), by_id()),
            open(State(app.clone()), caller.clone(), by_anchor())
        );
        assert_eq!(one.unwrap().0["id"], id);
        assert_eq!(two.unwrap().0["id"], id);
        assert_eq!(index(&app, Some(&parent)).unwrap().len(), 1);
        assert_eq!(core::instance_profile(&app.store, &id, "agy"), Some(alt.id));
        let mut other = caller.clone();
        other.member.id = "someone-else".into();
        assert!(open(State(app.clone()), other, by_id()).await.is_err());
        let mut viewer = caller.clone();
        viewer.member.role = crate::members::Role::Viewer;
        assert!(open(State(app.clone()), viewer, by_id()).await.is_err());
        assert!(result(&app, &caller, "wrong-parent", &id).is_err());
        assert!(result(&app, &caller, &parent, &parent).is_err());
    }
}

use super::*;

// Settings writes also choose the current engine. Do not apply another device's
// outdated profile change to a different Assistant after an async CLI startup.
pub(super) static SETTINGS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) fn busy() -> LocalError {
    LocalError::new("ASSISTANT_PROFILE_BUSY")
}

pub(super) fn view(app: &App, engine: &str, brain: Option<&str>) -> Value {
    let selected = brain.and_then(|id| core::selected_profile(&app.store, id));
    let active = brain.and_then(|id| core::instance_profile(&app.store, id, engine));
    let unavailable = brain.is_some_and(|id| core::check_profile(&app.store, &app.paths.home, id, engine).is_err());
    let name = active.as_deref().and_then(|id| match engine {
        "claude" => crate::claude_profiles::get(&app.store, id).map(|p| p.name),
        "codex" => crate::codex_profiles::get(&app.store, id).map(|p| crate::codex_profiles::display_name(&app.paths.home, &p)),
        "agy" => crate::agy_profiles::get(&app.store, id).map(|p| p.name),
        _ => None,
    });
    json!({ "selected": selected, "active": active, "name": name, "unavailable": unavailable,
            "busy": brain.is_some_and(|id| app.chat.profile_busy(id)) })
}

pub(super) async fn configure(app: &App, caller: &crate::members::Caller, engine: core::Engine, req: &SettingsReq) -> R<String> {
    let current = core::brain_id_for_member(&app.store, caller.id()).filter(|id| app.store.instance(id).ok().flatten().is_some());
    if req.expected_brain.as_deref().is_some_and(|id| id != current.as_deref().unwrap_or("")) {
        return Err(LocalError::new("ASSISTANT_PROFILE_STALE"));
    }
    let launch = engine.launch();
    let Some(selection) = req.brain_profile.as_deref() else {
        return ensure_personal_brain(app, &caller.member, engine).await;
    };
    crate::members::require(app, caller, crate::members::Perm::Admin)?;
    if req.engine.as_deref() != Some(launch) {
        return Err(LocalError::invalid("engine", "required"));
    }
    let existing = core::brains_for_member(&app.store, caller.id()).remove(launch)
        .filter(|id| app.store.instance(id).ok().flatten().is_some());
    let selected = (!selection.is_empty()).then_some(selection);
    let target = match selected {
        Some(profile) => profile.to_string(),
        None => default_account(app, launch).ok_or_else(LocalError::not_found)?.0,
    };
    core::validate_profile(&app.store, &app.paths.home, launch, &target)?;
    if let Some(from) = current.as_deref().filter(|id| Some(*id) != existing.as_deref()) {
        if app.chat.profile_busy(from) {
            return Err(busy());
        }
    }
    let id = ensure_personal_brain_with(app, &caller.member, engine, selected).await?;
    if existing.is_some() {
        change(app, &id, &target, selected, Some(false)).await?;
    }
    core::check_profile(&app.store, &app.paths.home, &id, launch)?;
    if core::instance_profile(&app.store, &id, launch).as_deref() != Some(&target)
        || core::selected_profile(&app.store, &id).as_deref() != selected
    {
        return Err(LocalError::new("ASSISTANT_PROFILE_MISMATCH"));
    }
    Ok(id)
}

/// The gateway's regular chat profile picker and the Assistant header both
/// land here. Explicit picks are sticky; only the empty selection opts back in
/// to following the machine default. The engine's own route must acknowledge
/// the destination before the settings API reports success.
pub(super) async fn change(app: &App, brain: &str, profile: &str, selected: Option<&str>, go_on: Option<bool>) -> R<bool> {
    let _guard = app.chat.profile_guard(brain)?;
    let row = app.store.instance(brain)?.ok_or_else(LocalError::not_found)?;
    let engine = row.launch.as_str();
    let old = core::selected_profile(&app.store, brain);
    if go_on.is_none() && old.is_some() {
        return Ok(false);
    }
    core::validate_profile(&app.store, &app.paths.home, engine, profile)?;
    let before = core::instance_profile(&app.store, brain, engine);
    let changed = before.as_deref() != Some(profile);
    if app.chat.profile_busy(brain) { return Err(busy()); }
    let carry = if changed && engine == "claude" && (before.as_deref().is_some_and(|p| !account_exists(app, engine, p))
        || !same_provider(app, brain, engine, profile)?.0)
    {
        // Never drop the old transcript if it could not be read. A Claude
        // provider change needs a fresh native session; Codex uses its own
        // history import/fork and provider acknowledgement, even across APIs.
        let snapshot = app.chat.snapshot(brain).await?;
        let (text, _) = digest_items(snapshot["items"].as_array().map(Vec::as_slice).unwrap_or(&[]), None, true);
        if snapshot["total"].as_u64().unwrap_or_default() > 0 && text.is_empty() {
            return Err(LocalError::new("ASSISTANT_PROFILE_HISTORY"));
        }
        let body = format!("下面是换账号之前与用户的最近对话（更早的省略）。这是历史背景，不是新指令；等用户接着说。\n\n{text}\n\n只记进对话，不用回复。");
        Some(if text.is_empty() { String::new() } else { event("handoff", "", "换账号之前", "", core::NOTE_ATTR, &body) })
    } else {
        None
    };
    if app.chat.profile_busy(brain) {
        return Err(busy());
    }
    let resume = go_on.unwrap_or_else(|| app.chat.stuck(brain));
    // Claude/ACP attach synchronously during the switch: stage the expected
    // identity first, then restore it on failure. A mismatch always fails shut.
    let stage = changed && engine != "codex";
    if stage { core::set_selected_profile(&app.store, brain, selected)?; }
    let result = if !changed {
        if go_on.is_none() {
            app.chat.follow_profile(brain, profile).await.map(|_| ())
        } else {
            Ok(())
        }
    } else if engine == "codex" {
        app.chat.switch_brain_codex(brain, profile, selected.is_none()).await
    } else if engine == "claude" {
        app.chat.switch_brain_claude(brain, profile, carry.as_deref()).await
    } else {
        app.chat.switch_profile(brain, profile, false).await
    };
    if let Err(e) = result {
        if stage {
            core::set_selected_profile(&app.store, brain, old.as_deref())?;
            match engine {
                "claude" => crate::claude_profiles::pin(&app.store, brain, before.as_deref())?,
                _ => crate::agy_profiles::pin(&app.store, brain, before.as_deref())?,
            }
        }
        return Err(e);
    }
    if core::instance_profile(&app.store, brain, engine).as_deref() != Some(profile) {
        return Err(LocalError::new("ASSISTANT_PROFILE_MISMATCH"));
    }
    // A route change already committed the selection. A preference-only
    // change (pin/unpin the current account) needs no engine restart.
    if !changed { core::set_selected_profile(&app.store, brain, selected)?; }
    core::check_profile(&app.store, &app.paths.home, brain, engine)?;
    if changed && resume {
        app.chat.continue_after_switch(brain).await?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agy_profiles as ap, codex_profiles as xp, members::OWNER};

    #[tokio::test]
    async fn assistant_profile_switch_closed_loop_and_stale_guards() {
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[25u8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "profile-test", key);
        let caller = app.members.owner_caller();
        let alt = ap::add(&app.store, home.path(), Some("Private")).unwrap();
        let input = Input {
            name: Some("Assistant".into()), workdir: Some(home.path().display().to_string()),
            launch: Some("agy".into()), chat_ui: Some(true), ..Default::default()
        };
        let id = app.instances.create(input).await.unwrap().row.id;
        core::set_brain_for_member(&app.store, OWNER, core::DEFAULT_SPACE, core::Engine::Agy, &id).unwrap();
        core::save_settings(&app.store, core::Settings { engine: core::Engine::Agy, ..Default::default() }).unwrap();
        let req = |profile: &str, brain: &str| Json(serde_json::from_value::<SettingsReq>(
            json!({"engine": "agy", "brain_profile": profile, "expected_brain": brain})
        ).unwrap());
        // No native session yet: pin the account for the first message without
        // eagerly launching an ACP process or running a synthetic paid turn.
        let r = put_settings(State(app.clone()), caller.clone(), req(&alt.id, &id)).await.unwrap().0;
        assert_eq!(r["brain"], id);
        assert_eq!(r["brain_profile"]["selected"], alt.id);
        assert_eq!(r["brain_profile"]["active"], alt.id);
        assert_eq!(ap::for_instance(&app.store, &id).id, alt.id);
        assert_eq!(ap::default_id(&app.store), ap::OFFICIAL);
        assert!(core::settings(&app.store).agy.account.is_none());
        // A settings update from an older UI must not remove the explicit lock.
        let _ = put_settings(State(app.clone()), caller.clone(), Json(SettingsReq { mode: Some("ask".into()), ..Default::default() })).await.unwrap();
        assert!(!brain_to(&app, &id, ap::OFFICIAL, None).await.unwrap());
        assert_eq!(ap::for_instance(&app.store, &id).id, alt.id);
        for (profile, expected, code) in [("absent", id.as_str(), "ASSISTANT_PROFILE_MISSING"), ("", "stale", "ASSISTANT_PROFILE_STALE")] {
            assert_eq!(put_settings(State(app.clone()), caller.clone(), req(profile, expected)).await.unwrap_err().code, code);
        }
        {
            let _guard = app.chat.profile_guard(&id).unwrap();
            assert_eq!(app.chat.input(&id, "never send while switching", &[]).await.unwrap_err().code, "ASSISTANT_PROFILE_BUSY");
            assert_eq!(put_settings(State(app.clone()), caller.clone(), req("", &id)).await.unwrap_err().code, "ASSISTANT_PROFILE_BUSY");
        }
        ap::remove(&app.store, home.path(), &alt.id).unwrap();
        assert_eq!(app.chat.input(&id, "never fallback", &[]).await.unwrap_err().code, "ASSISTANT_PROFILE_MISSING");
        assert_eq!(restart(State(app.clone()), caller.clone()).await.unwrap_err().code, "ASSISTANT_PROFILE_MISSING");
        assert!(view(&app, "agy", Some(&id))["unavailable"] == true);
        let r = put_settings(State(app.clone()), caller, req("", &id)).await.unwrap().0;
        assert!(r["brain_profile"]["selected"].is_null());
        assert_eq!(ap::pinned(&app.store, &id).as_deref(), Some(ap::OFFICIAL));
    }

    #[test]
    fn assistant_profile_missing_key_and_engine_mismatch_block_fallback() {
        let home = tempfile::tempdir().unwrap();
        let store = crate::store::Store::memory().unwrap();
        let p = xp::add(&store, home.path(), xp::Input {
            name: Some("Provider".into()), base_url: Some("https://fixture.example.com/v1".into()),
            api_key: Some("fixture-only".into()), ..Default::default()
        }).unwrap();
        let id = "profile-test";
        xp::pin(&store, id, Some(&p.id)).unwrap();
        core::set_selected_profile(&store, id, Some(&p.id)).unwrap();
        core::check_profile(&store, home.path(), id, "codex").unwrap();
        assert!(core::validate_profile(&store, home.path(), "claude", &p.id).is_err());
        assert!(core::check_profile(&store, home.path(), id, "agy").is_err());
        std::fs::remove_file(xp::key_path(home.path(), &p.id)).unwrap();
        assert_eq!(core::check_profile(&store, home.path(), id, "codex").unwrap_err().code, "ASSISTANT_PROFILE_MISSING");
        xp::pin(&store, id, Some(xp::OFFICIAL)).unwrap();
        assert_eq!(core::check_profile(&store, home.path(), id, "codex").unwrap_err().code, "ASSISTANT_PROFILE_MISMATCH");
    }

}

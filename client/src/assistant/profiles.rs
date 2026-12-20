//! An Assistant's explicit selection is independent of both the machine default
//! and settings.defaults (which are for newly dispatched work). The instance
//! pin is the actual runtime route; this second value records the user's intent
//! to keep that identity even when the default, quota or active engine changes.
use crate::{error::LocalError, store::Store};
use std::path::Path;

pub(crate) fn selected_profile_key(id: &str) -> String {
    format!("assistant.selected_profile.{id}")
}

pub fn selected_profile(store: &Store, id: &str) -> Option<String> {
    store.get(&selected_profile_key(id)).ok().flatten()
}

pub fn set_selected_profile(store: &Store, id: &str, profile: Option<&str>) -> Result<(), LocalError> {
    match profile {
        Some(p) => store.set(&selected_profile_key(id), &p)?,
        None => store.remove(&selected_profile_key(id))?,
    }
    Ok(())
}

pub fn instance_profile(store: &Store, id: &str, engine: &str) -> Option<String> {
    match engine {
        "claude" => crate::claude_profiles::pinned(store, id),
        "codex" => crate::codex_profiles::pinned(store, id),
        "agy" => crate::agy_profiles::pinned(store, id),
        _ => None,
    }
}

// Resolve by ID in the selected engine, never by name or the machine default.
// Profile launchers ordinarily fall back to an official account if a key is
// absent. A pinned assistant must stop instead, including after a restart.
pub fn validate_profile(store: &Store, home: &Path, engine: &str, profile: &str) -> Result<(), LocalError> {
    let missing = || LocalError::new("ASSISTANT_PROFILE_MISSING");
    let valid = match engine {
        "claude" => {
            use crate::claude_profiles as cp;
            let p = cp::get(store, profile).ok_or_else(missing)?;
            p.kind != cp::Kind::Api || cp::launch_env(home, &p).is_some()
        }
        "codex" => {
            use crate::codex_profiles as xp;
            let p = xp::get(store, profile).ok_or_else(missing)?;
            !p.is_api() || xp::usable(home, &p)
        }
        "agy" => crate::agy_profiles::get(store, profile).is_some(),
        _ => false,
    };
    if !valid {
        return Err(missing());
    }
    Ok(())
}

pub fn check_profile(store: &Store, home: &Path, id: &str, engine: &str) -> Result<(), LocalError> {
    if matches!(engine, "claude" | "codex" | "agy") && !id.is_empty() {
        let creator = store.get::<String>(&format!("instance_by.{id}"))?;
        if creator.is_some_and(|member| member != crate::members::OWNER)
            || super::is_shared_brain(store,id) || super::is_ask(store,id) {
            let pinned = instance_profile(store,id,engine).ok_or_else(||LocalError::new("MODEL_TEAM_REQUIRED"))?;
            team_profile(store,home,engine,Some(pinned))?;
        }
    }
    if let Some(profile) = store.get::<String>(&selected_profile_key(id))? {
        if instance_profile(store, id, engine).as_deref() != Some(&profile) {
            return Err(LocalError::new("ASSISTANT_PROFILE_MISMATCH"));
        }
        validate_profile(store, home, engine, &profile)?;
    } else if let Some(profile) = instance_profile(store, id, engine) {
        // A deleted pin is not consent to use the current default.
        validate_profile(store, home, engine, &profile)?;
    }
    Ok(())
}

/// Team use is a separate, explicit grant for a specific API configuration.
/// An admin role or a personal subscription is never an implicit grant.
fn team_stamp(store: &Store, home: &Path, engine: &str, id: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let raw = match engine {
        "codex" => {
            let p = crate::codex_profiles::get(store, id)?;
            if !p.is_api() || !crate::codex_profiles::usable(home, &p) { return None; }
            crate::codex_profiles::signature(home, &p)
        }
        "claude" => {
            let p = crate::claude_profiles::get(store, id)?;
            if p.kind != crate::claude_profiles::Kind::Api || crate::claude_profiles::launch_env(home, &p).is_none() { return None; }
            crate::claude_profiles::signature(home, &p)
        }
        _ => return None,
    };
    Some(format!("{:x}", Sha256::digest(raw.as_bytes())))
}

pub fn team_allowed(store: &Store, home: &Path, engine: &str, id: &str) -> bool {
    store.get::<String>(&format!("model.team.{engine}.{id}")).ok().flatten()
        .is_some_and(|stamp| team_stamp(store, home, engine, id).as_ref() == Some(&stamp))
}

pub fn set_team(store: &Store, home: &Path, engine: &str, id: &str, on: bool) -> Result<(), LocalError> {
    let key = format!("model.team.{engine}.{id}");
    if on {
        let stamp = team_stamp(store, home, engine, id).ok_or_else(|| LocalError::new("MODEL_TEAM_REQUIRED"))?;
        store.set(&key, &stamp)?;
    } else {
        store.remove(&key)?;
    }
    Ok(())
}

pub fn team_profile(store: &Store, home: &Path, engine: &str, selected: Option<String>) -> Result<String, LocalError> {
    let id = selected.unwrap_or_else(|| match engine {
        "claude" => crate::claude_profiles::default_id(store),
        "codex" => crate::codex_profiles::default_id(store),
        _ => String::new(),
    });
    if !team_allowed(store, home, engine, &id) { return Err(LocalError::new("MODEL_TEAM_REQUIRED")); }
    Ok(id)
}

#[cfg(test)]
mod grant_tests {
    use super::*;
    #[test]
    fn team_grant_is_bound_to_an_api_and_revocable() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        for engine in ["codex","claude","agy"] {
            assert!(set_team(&store,home.path(),engine,"official",true).is_err());
        }
        let p = crate::codex_profiles::add(&store,home.path(),crate::codex_profiles::Input{
            name:Some("team".into()),base_url:Some("https://example.test/v1".into()),
            api_key:Some("fixture".into()),model:Some("mock".into()),..Default::default()
        }).unwrap();
        assert!(!team_allowed(&store,home.path(),"codex",&p.id));
        set_team(&store,home.path(),"codex",&p.id,true).unwrap();
        assert!(team_allowed(&store,home.path(),"codex",&p.id));
        set_team(&store,home.path(),"codex",&p.id,false).unwrap();
        assert!(!team_allowed(&store,home.path(),"codex",&p.id));
        crate::codex_profiles::pin(&store,"inst",Some(&p.id)).unwrap();
        std::fs::remove_file(crate::codex_profiles::key_path(home.path(),&p.id)).unwrap();
        assert!(check_profile(&store,home.path(),"inst","codex").is_err());
    }
}

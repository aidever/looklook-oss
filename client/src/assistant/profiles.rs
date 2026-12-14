//! An Assistant's explicit selection is independent of both the machine default
//! and settings.defaults (which are for newly dispatched work). The instance
//! pin is the actual runtime route; this second value records the user's intent
//! to keep that identity even when the default, quota or active engine changes.
use crate::{error::LocalError, store::Store};
use std::path::Path;

fn key(id: &str) -> String {
    format!("assistant.selected_profile.{id}")
}

pub fn selected_profile(store: &Store, id: &str) -> Option<String> {
    store.get(&key(id)).ok().flatten()
}

pub fn set_selected_profile(store: &Store, id: &str, profile: Option<&str>) -> Result<(), LocalError> {
    match profile {
        Some(p) => store.set(&key(id), &p)?,
        None => store.remove(&key(id))?,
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
    if let Some(profile) = store.get::<String>(&key(id))? {
        if instance_profile(store, id, engine).as_deref() != Some(&profile) {
            return Err(LocalError::new("ASSISTANT_PROFILE_MISMATCH"));
        }
        validate_profile(store, home, engine, &profile)?;
    }
    Ok(())
}

//! A pending selection is consumed by the next ordinary send at an idle boundary.
//! The selection itself cannot resume a turn, cancel tools or send any text.
use super::{lock, Binding, Chat, Inst, LocalError, Phase};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Selection {
    pub(super) target: String,
    source: String,
    signature: String,
    binding: Option<Binding>,
}

pub(crate) fn revision(signature: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(signature.as_bytes()))
}

pub(super) fn key(id: &str) -> String {
    format!("chat.next_profile.{id}")
}

impl Chat {
    fn route_selection(&self, id: &str, target: &str) -> Result<Selection, LocalError> {
        use crate::{claude_profiles as cp, codex_profiles as xp};
        let home = &self.paths.home;
        let unavailable = || LocalError::new("MODEL_ROUTE_CHANGED");
        if self.instances.container(id).is_some() || crate::assistant::is_hidden(&self.store, id) {
            return Err(unavailable());
        }
        let (source, signature) = if self.is_codex(id) {
            let p = xp::get(&self.store, target).ok_or_else(unavailable)?;
            if p.is_api() && !xp::usable(home, &p) {
                return Err(LocalError::new("MODEL_KEY_REQUIRED"));
            }
            (
                xp::for_instance(&self.store, id).id,
                xp::signature(home, &p),
            )
        } else if self.is_sdk(id) {
            let p = cp::get(&self.store, target).ok_or_else(unavailable)?;
            if p.kind == cp::Kind::Api && !cp::key_set(home, target) {
                return Err(LocalError::new("MODEL_KEY_REQUIRED"));
            }
            (
                cp::for_instance(&self.store, id).id,
                cp::signature(home, &p),
            )
        } else {
            return Err(unavailable());
        };
        let binding = lock(&self.inst(id).st).binding.clone();
        Ok(Selection {
            target: target.into(),
            source,
            signature,
            binding,
        })
    }

    fn save_selection(&self, inst: &Inst, selection: Option<Selection>) -> Result<(), LocalError> {
        let key = key(&inst.id);
        match &selection {
            Some(s) => self.store.set(&key, s)?,
            None => self.store.remove(&key)?,
        }
        let mut st = lock(&inst.st);
        st.next_profile = selection;
        Self::emit_status(inst, &st);
        Ok(())
    }

    pub(crate) async fn select_route(
        self: &Arc<Self>,
        id: &str,
        target: &str,
        after: bool,
        cancel: bool,
        go_on: bool,
        expected_revision: Option<&str>,
    ) -> Result<(), LocalError> {
        self.require_unmanaged(id)?;
        self.require(id)?;
        let inst = self.inst(id);
        let _guard = self.profile_guard(id)?;
        if cancel {
            if lock(&inst.st)
                .next_profile
                .as_ref()
                .is_none_or(|s| s.target != target)
            {
                return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
            }
            return self.save_selection(&inst, None);
        }
        let selection = if after || expected_revision.is_some() {
            let selection = self.route_selection(id, target)?;
            if expected_revision.is_some_and(|expected| expected != revision(&selection.signature)) {
                return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
            }
            Some(selection)
        } else {
            None
        };
        if after {
            let selection = selection.expect("after-turn selection was validated");
            if go_on || selection.source == target {
                return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
            }
            return self.save_selection(&inst, Some(selection));
        }
        if !self.is_agy(id) && self.profile_busy(id) {
            return Err(LocalError::new("CODEX_PROFILE_BUSY"));
        }
        if self.is_sdk(id) && !go_on {
            self.switch_idle_claude(id, target).await?;
        } else {
            self.switch_profile(id, target, go_on).await?;
        }
        if lock(&inst.st).next_profile.is_some() {
            self.save_selection(&inst, None)?;
        }
        Ok(())
    }

    async fn switch_idle_claude(
        self: &Arc<Self>,
        id: &str,
        target: &str,
    ) -> Result<(), LocalError> {
        use crate::claude_profiles as cp;
        let previous = cp::for_instance(&self.store, id);
        crate::assistant::validate_profile(&self.store, &self.paths.home, "claude", target)?;
        if let Err(err) = self.sdk_switch_profile(id, target, false).await {
            if cp::pinned(&self.store, id).as_deref() == Some(target) {
                cp::pin(&self.store, id, Some(&previous.id))?;
            }
            return Err(err);
        }
        Ok(())
    }

    // Caller owns the exclusive profile guard through the next send.
    pub(super) async fn apply_selection(
        self: &Arc<Self>,
        inst: &Inst,
        text: &str,
    ) -> Result<(), LocalError> {
        let id = &inst.id;
        let Some(pending) = lock(&inst.st).next_profile.clone() else {
            return Ok(());
        };
        if text.starts_with(crate::assistant::EVENT_OPEN)
            || text.trim_start().starts_with(['/', '!'])
        {
            return Ok(());
        }
        let idle = lock(&inst.st).phase == Phase::Idle;
        if !idle || self.profile_busy(id) {
            return Err(LocalError::new("MODEL_ROUTE_BUSY"));
        }
        let live = self.route_selection(id, &pending.target)?;
        if pending.source != live.source
            || pending.binding != live.binding
            || pending.signature != live.signature
        {
            return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
        }
        if self.is_codex(id) {
            self.codex_switch_profile(id, &pending.target, false, None)
                .await?;
        } else {
            // Avoid switch_profile's implicit "continue" on quota exhaustion.
            self.switch_idle_claude(id, &pending.target).await?;
        }
        self.save_selection(inst, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn selection_waits_for_idle_and_rejects_edited_destination() {
        use crate::codex_profiles as xp;
        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(crate::store::Store::memory().unwrap());
        let target = xp::add(
            &store,
            &paths.home,
            xp::Input {
                name: Some("Relay".into()),
                base_url: Some("https://relay.example.test/v1".into()),
                api_key: Some("test-only".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let instances = crate::instances::Instances::new(store.clone(), paths.clone());
        let id = instances
            .create(crate::instances::Input {
                name: Some("test".into()),
                workdir: Some(home.path().display().to_string()),
                launch: Some("codex".into()),
                chat_ui: Some(true),
                ..Default::default()
            })
            .await
            .unwrap()
            .row
            .id;
        let chat = Chat::new(store.clone(), paths.clone(), instances);
        let inst = chat.inst(&id);
        lock(&inst.st).phase = Phase::Running;
        assert_eq!(
            chat.select_route(&id, &target.id, true, false, false, Some("stale"))
                .await.unwrap_err().code,
            "MODEL_ROUTE_CHANGED"
        );
        let target_revision = revision(&xp::signature(&paths.home, &target));
        chat.select_route(&id, &target.id, true, false, false, Some(&target_revision))
            .await
            .unwrap();
        assert_eq!(
            chat.apply_selection(&inst, "test").await.unwrap_err().code,
            "MODEL_ROUTE_BUSY"
        );
        assert_ne!(xp::for_instance(&store, &id).id, target.id);
        xp::update(
            &store,
            &paths.home,
            &target.id,
            xp::Input {
                base_url: Some("https://changed.example.test/v1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        lock(&inst.st).phase = Phase::Idle;
        assert_eq!(
            chat.apply_selection(&inst, "test").await.unwrap_err().code,
            "MODEL_ROUTE_CHANGED"
        );
        chat.select_route(&id, &target.id, false, true, false, None)
            .await
            .unwrap();
        assert!(lock(&inst.st).next_profile.is_none());
        assert!(store.get::<Selection>(&key(&id)).unwrap().is_none());
    }
}

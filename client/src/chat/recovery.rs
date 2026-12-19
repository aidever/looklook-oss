//! A quota notification is evidence, never permission to submit a new turn.
use super::*;
use crate::util::system_ms;
use std::time::Duration;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Recovery {
    pub(super) operation: String,
    created: i64,
    profile: String,
    generation: String,
    thread: String,
    expires: i64,
    pub(super) authorized: bool,
    #[serde(skip)]
    checking: bool,
}

fn key(id: &str) -> String {
    format!("quota.consent.{id}")
}

fn ready(engine: &str, v: &Value, gemini: bool) -> bool {
    if v["state"] != "ok" || v["stale"] == true {
        return false;
    }
    let limits = &v["limits"];
    if engine == "agy" {
        return limits["groups"]
            .as_array()
            .and_then(|a| crate::agy_profiles::headroom(a, gemini))
            .is_some_and(|n| n > 0.0);
    }
    let windows = if engine == "codex" {
        limits["windows"]
            .as_array()
            .map(|a| a.iter().collect::<Vec<_>>())
            .unwrap_or_default()
    } else {
        [&limits["five_hour"], &limits["seven_day"]]
            .into_iter()
            .filter(|w| !w.is_null())
            .collect()
    };
    !windows.is_empty()
        && windows.iter().all(|w| {
            w["used"]
                .as_f64()
                .is_some_and(|n| (0.0..100.0).contains(&n))
        })
}

impl Chat {
    fn recovery_matches(&self, inst: &Inst, st: &State, r: &Recovery) -> bool {
        let engine = inst.agent.launch();
        system_ms() < r.expires
            && st
                .binding
                .as_ref()
                .is_some_and(|b| b.session_id == r.thread)
            && self
                .instances
                .created_by(&inst.id)
                .is_none_or(|m| m == crate::members::OWNER)
            && !crate::assistant::is_shared_brain(&self.store, &inst.id)
            && !crate::assistant::is_ask(&self.store, &inst.id)
            && crate::assistant::instance_profile(&self.store, &inst.id, engine).as_ref()
                == Some(&r.profile)
            && self
                .generation(engine, &r.profile)
                .is_ok_and(|g| g == r.generation)
            && crate::assistant::check_profile(&self.store, &self.paths.home, &inst.id, engine)
                .is_ok()
    }

    pub(super) fn clear_recovery(&self, inst: &Inst, st: &mut State) {
        st.recovery = None;
        let _ = self.store.remove(&key(&inst.id));
    }

    pub(super) fn prepare_recovery(&self, inst: &Inst, st: &mut State) {
        self.clear_recovery(inst, st);
        let engine = inst.agent.launch();
        let Some(profile) = crate::assistant::instance_profile(&self.store, &inst.id, engine)
        else {
            return;
        };
        // A login without an observable stable account identity cannot be resumed unattended.
        if engine == "agy" && crate::agy_profiles::local_email(&self.paths.home, &profile).is_none()
        {
            return;
        }
        if crate::assistant::is_shared_brain(&self.store, &inst.id)
            || crate::assistant::is_ask(&self.store, &inst.id)
            || self
                .instances
                .created_by(&inst.id)
                .is_some_and(|m| m != crate::members::OWNER)
        {
            return;
        }
        let Ok(generation) = self.generation(engine, &profile) else {
            return;
        };
        let Some(b) = st.binding.as_ref() else { return };
        st.recovery = Some(Recovery {
            operation: crate::util::random_id(24),
            created: system_ms(),
            profile,
            generation,
            thread: b.session_id.clone(),
            expires: system_ms() + 7 * 86_400_000,
            authorized: false,
            checking: false,
        });
    }

    pub(crate) fn authorize_resume(
        &self,
        id: &str,
        at: i64,
        operation: &str,
    ) -> Result<(), LocalError> {
        let inst = self.inst(id);
        let mut st = lock(&inst.st);
        let wait = Self::limit_view(&st).ok_or_else(|| LocalError::new("CHAT_BUSY"))?;
        let mut r = st
            .recovery
            .clone()
            .ok_or_else(|| LocalError::new("INSTANCE_CHANGED"))?;
        if r.operation != operation
            || wait["resume_at"] != at
            || !self.recovery_matches(&inst, &st, &r)
            || r.checking
            || at > r.expires
        {
            return Err(LocalError::new("INSTANCE_CHANGED"));
        }
        if r.authorized {
            return Ok(());
        }
        r.authorized = true;
        self.store.set(&key(id), &r)?;
        st.recovery = Some(r);
        Self::emit_status(&inst, &st);
        Ok(())
    }

    pub(super) fn restore_recoveries(&self) {
        for row in self.store.instances().unwrap_or_default() {
            let Ok(Some(r)) = self.store.get::<Recovery>(&key(&row.id)) else {
                continue;
            };
            let inst = self.inst(&row.id);
            let mut st = lock(&inst.st);
            if Self::limit_view(&st).is_some() && self.recovery_matches(&inst, &st, &r) {
                st.recovery = Some(r);
            } else {
                let _ = self.store.remove(&key(&row.id));
            }
        }
    }

    pub(super) fn recovery_tick(self: &Arc<Self>, inst: &Arc<Inst>) {
        let mut st = lock(&inst.st);
        if !st
            .recovery
            .as_ref()
            .is_some_and(|r| r.authorized && !r.checking)
        {
            return;
        }
        let Some(wait) = Self::limit_view(&st) else {
            return;
        };
        if wait["resume_at"].as_i64().is_none_or(|at| at > system_ms())
            || st.pending.is_some()
            || !matches!(st.phase, Phase::Idle | Phase::Detached)
        {
            return;
        }
        let r = st.recovery.as_mut().unwrap();
        r.checking = true;
        let ticket = r.clone();
        let (chat, inst) = (self.clone(), inst.clone());
        tokio::spawn(async move {
            let lane = {
                let mut lanes = lock(&chat.resume_lanes);
                lanes.retain(|_, weak| weak.strong_count() != 0);
                let weak = lanes
                    .entry((inst.agent.launch(), ticket.profile.clone()))
                    .or_default();
                weak.upgrade().unwrap_or_else(|| {
                    let lane = Arc::new(tokio::sync::Mutex::new(()));
                    *weak = Arc::downgrade(&lane);
                    lane
                })
            };
            let _lane = lane.lock().await;
            let engine = inst.agent.launch();
            let gemini = {
                let mut st = lock(&inst.st);
                if !st
                    .recovery
                    .as_ref()
                    .is_some_and(|r| r.operation == ticket.operation)
                {
                    return;
                }
                // Claim once before any I/O. A crash or an uncertain write requires a human check.
                let claimed = chat
                    .store
                    .tx(|tx| {
                        tx.execute(
                            "DELETE FROM kv WHERE key=?1 AND value=?2",
                            rusqlite::params![
                                key(&inst.id),
                                serde_json::to_string(&ticket).unwrap()
                            ],
                        )
                    })
                    .ok()
                    == Some(1);
                st.recovery = None;
                Self::emit_status(&inst, &st);
                if !claimed || !chat.recovery_matches(&inst, &st, &ticket) {
                    return;
                }
                crate::agy_profiles::gemini_model(st.model.as_deref())
            };
            let Ok(v) = chat
                .profile_usage(engine, ticket.profile.clone(), true)
                .await
            else {
                return;
            };
            if v["at"].as_i64().is_none_or(|at| at < ticket.created) || !ready(engine, &v, gemini) {
                return;
            }
            {
                let Ok(_write) = inst.continue_gate.try_write() else {
                    return;
                };
                let Ok(_profile) = inst.assistant_profile_op.try_read() else {
                    return;
                };
                {
                    let st = lock(&inst.st);
                    if !chat.recovery_matches(&inst, &st, &ticket)
                        || st.recovery.is_some()
                        || st.pending.is_some()
                        || !matches!(st.phase, Phase::Idle | Phase::Detached)
                        || Self::limit_view(&st).is_none_or(|w| w["resume_at"] != wait["resume_at"])
                    {
                        return;
                    }
                }
                if let Err(e) = chat.worker_input(&inst.id, "continue").await {
                    tracing::warn!(engine,code=%e.code,"Quota continuation needs review");
                    return;
                }
            }
            while matches!(lock(&inst.st).phase, Phase::Running | Phase::Approval) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if Self::limit_view(&lock(&inst.st)).is_some() {
                chat.invalidate_usage(engine, &ticket.profile);
            }
        });
    }
}

#[test]
fn recovery_requires_positive_evidence() {
    assert!(!ready(
        "codex",
        &json!({"state":"ok","limits":{"windows":[]}}),
        false
    ));
    assert!(!ready(
        "claude",
        &json!({"state":"ok","stale":true,"limits":{"five_hour":{"used":5}}}),
        false
    ));
    assert!(!ready(
        "codex",
        &json!({"state":"ok","limits":{"windows":[{"used":2},{"used":100}]}}),
        false
    ));
    assert!(ready(
        "claude",
        &json!({"state":"ok","limits":{"five_hour":{"used":2}}}),
        false
    ));
}

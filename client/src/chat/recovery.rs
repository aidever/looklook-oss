//! Quota exhaustion defaults to automatic resumption once the same account's
//! quota resets. Users can cancel the wait at any time.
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
    #[serde(skip)]
    next_try: i64,
    #[serde(skip)]
    retry_attempts: u8,
}

#[derive(Debug, PartialEq, Eq)]
enum Probe {
    Ready,
    NoLimits,
    Exhausted(Option<i64>),
    LoggedOut,
    Retry,
}

fn key(id: &str) -> String {
    format!("quota.consent.{id}")
}

fn parse_reset_ms(v: &Value) -> Option<i64> {
    v.as_str()
        .and_then(|s| {
            time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
        })
        .map(|t| t.unix_timestamp().saturating_mul(1000))
}

fn probe_retry_delay_ms(attempts: u8) -> i64 {
    let secs = (60u64 << attempts.min(4)).min(900);
    (secs as i64) * 1000
}

fn probe_outcome(engine: &str, v: &Value, gemini: bool, created: i64) -> Probe {
    let state = v["state"].as_str().unwrap_or("");
    if matches!(state, "logged_out" | "api_key") {
        return Probe::LoggedOut;
    }
    if matches!(state, "no_limits" | "unsupported") {
        return Probe::NoLimits;
    }
    if state != "ok"
        || v["stale"] == true
        || v["at"].as_i64().is_none_or(|at| at < created)
    {
        return Probe::Retry;
    }
    let limits = &v["limits"];
    if engine == "agy" {
        let Some(groups) = limits["groups"].as_array() else {
            return Probe::NoLimits;
        };
        let Some(headroom) = crate::agy_profiles::headroom(groups, gemini) else {
            return Probe::NoLimits;
        };
        return if headroom > 0.0 {
            Probe::Ready
        } else {
            Probe::Exhausted(crate::agy_profiles::reset_of(groups, gemini))
        };
    }
    let windows: Vec<&Value> = if engine == "codex" {
        let all = limits["windows"]
            .as_array()
            .map(|a| a.iter().collect::<Vec<_>>())
            .unwrap_or_default();
        let main: Vec<_> = all
            .iter()
            .copied()
            .filter(|w| w["bucket"].as_str().unwrap_or("").is_empty())
            .collect();
        if main.is_empty() {
            all
        } else {
            main
        }
    } else {
        [&limits["five_hour"], &limits["seven_day"]]
            .into_iter()
            .filter(|w| !w.is_null())
            .collect()
    };
    if windows.is_empty() {
        return Probe::NoLimits;
    }
    let exhausted: Vec<&Value> = windows
        .iter()
        .copied()
        .filter(|w| !w["used"].as_f64().is_some_and(|n| (0.0..100.0).contains(&n)))
        .collect();
    if exhausted.is_empty() {
        Probe::Ready
    } else {
        let reset = exhausted
            .into_iter()
            .filter_map(|w| parse_reset_ms(&w["resets_at"]))
            .max();
        Probe::Exhausted(reset)
    }
}

impl Chat {
    fn current_profile(&self, id: &str, engine: &str) -> Option<String> {
        crate::assistant::instance_profile(&self.store, id, engine).or_else(|| match engine {
            "claude" => Some(crate::claude_profiles::for_instance(&self.store, id).id),
            "codex" => Some(crate::codex_profiles::for_instance(&self.store, id).id),
            "agy" => Some(crate::agy_profiles::for_instance(&self.store, id).id),
            _ => None,
        })
    }

    fn recovery_allowed_owner(&self, id: &str) -> bool {
        self.instances
            .created_by(id)
            .is_none_or(|m| m == crate::members::OWNER)
            && !crate::assistant::is_shared_brain(&self.store, id)
            && !crate::assistant::is_ask(&self.store, id)
    }

    fn recovery_matches(&self, inst: &Inst, st: &State, r: &Recovery) -> bool {
        let engine = inst.agent.launch();
        system_ms() < r.expires
            && st
                .binding
                .as_ref()
                .is_some_and(|b| b.session_id == r.thread)
            && self.recovery_allowed_owner(&inst.id)
            && self.current_profile(&inst.id, engine).as_ref() == Some(&r.profile)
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

    pub(super) fn wake_recovery(&self, st: &mut State) {
        if let Some(r) = st.recovery.as_mut() {
            r.next_try = 0;
        }
    }

    pub(super) fn prepare_recovery(&self, inst: &Inst, st: &mut State) {
        self.clear_recovery(inst, st);
        let engine = inst.agent.launch();
        if !self.recovery_allowed_owner(&inst.id) {
            return;
        }
        let Some(profile) = self.current_profile(&inst.id, engine) else {
            return;
        };
        if crate::assistant::check_profile(&self.store, &self.paths.home, &inst.id, engine).is_err()
        {
            return;
        }
        let Ok(generation) = self.generation(engine, &profile) else {
            return;
        };
        let Some(b) = st.binding.as_ref() else { return };
        let r = Recovery {
            operation: crate::util::random_id(24),
            created: system_ms(),
            profile,
            generation,
            thread: b.session_id.clone(),
            expires: system_ms() + 7 * 86_400_000,
            authorized: true,
            checking: false,
            next_try: 0,
            retry_attempts: 0,
        };
        if self.store.set(&key(&inst.id), &r).is_ok() {
            st.recovery = Some(r);
        }
    }

    pub(super) fn restore_recovery(&self, inst: &Inst, st: &mut State) {
        if Self::limit_view(st).is_none() {
            self.clear_recovery(inst, st);
            return;
        }
        match self.store.get::<Recovery>(&key(&inst.id)) {
            Ok(Some(mut r)) => {
                if self.recovery_matches(inst, st, &r) {
                    if !r.authorized {
                        r.authorized = true;
                        if self.store.set(&key(&inst.id), &r).is_err() {
                            return;
                        }
                    }
                    st.recovery = Some(r);
                } else {
                    self.clear_recovery(inst, st);
                }
            }
            Ok(None) => {
                // Upgrade path: paused waits saved before default auto-resume
                // had no consent entry yet; re-arm them if ownership and profile still match.
                self.prepare_recovery(inst, st);
            }
            Err(_) => {
                st.recovery = None;
            }
        }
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
            let Ok(Some(_)) = self.store.get::<Recovery>(&key(&row.id)) else {
                continue;
            };
            let inst = self.inst(&row.id);
            let mut st = lock(&inst.st);
            self.restore_recovery(&inst, &mut st);
        }
    }

    fn release_checking(&self, inst: &Inst, operation: &str, next_try: i64, bump: bool) {
        let mut st = lock(&inst.st);
        if let Some(r) = st.recovery.as_mut().filter(|r| r.operation == operation) {
            r.checking = false;
            r.next_try = next_try;
            if bump {
                r.retry_attempts = r.retry_attempts.saturating_add(1);
            }
        }
    }

    fn clear_limit_wait_after_error(&self, inst: &Inst, st: &mut State) {
        match inst.agent.launch() {
            "claude" if st.sdk.limit_resume.is_some() => {
                st.sdk.limit_resume = None;
                st.sdk.limit_reset_at = None;
                st.sdk.limit_guess = false;
                let _ = self.store.remove(&super::claude_chat::limit_key(&inst.id));
            }
            "agy" if st.agy.limit_resume.is_some() => {
                st.agy.limit_resume = None;
                st.agy.limit_guess = false;
                let _ = self.store.remove(&super::agy_chat::limit_key(&inst.id));
            }
            "codex" if st.codex.wait.take().is_some() => {
                st.codex.quota_seq = st.codex.quota_seq.wrapping_add(1);
                let _ = self.store.remove(&super::codex_chat::limit_key(&inst.id));
            }
            _ => {}
        }
    }

    fn defer_exhausted(&self, inst: &Inst, operation: &str, reset_ms: Option<i64>) {
        use super::claude_chat::{LIMIT_RETRY_MS, LIMIT_SLACK_MS};
        let now = system_ms();
        let mut st = lock(&inst.st);
        let Some(r) = st.recovery.as_mut().filter(|r| r.operation == operation) else {
            return;
        };
        let backoff = LIMIT_RETRY_MS[(r.retry_attempts as usize).min(LIMIT_RETRY_MS.len() - 1)];
        let next_at = match reset_ms {
            Some(t) if t > now + LIMIT_SLACK_MS => t.saturating_add(LIMIT_SLACK_MS),
            _ => now.saturating_add(backoff),
        };
        r.checking = false;
        r.next_try = next_at;
        r.retry_attempts = r.retry_attempts.saturating_add(1);
        match inst.agent.launch() {
            "claude" => {
                st.sdk.limit_resume = Some(next_at);
                if let Some(t) = reset_ms.filter(|&t| t > now) {
                    st.sdk.limit_reset_at = Some(t);
                    st.sdk.limit_guess = false;
                } else {
                    st.sdk.limit_reset_at = None;
                    st.sdk.limit_guess = true;
                }
                let _ = self.store.set(
                    &super::claude_chat::limit_key(&inst.id),
                    &json!({ "at": next_at, "reset_at": st.sdk.limit_reset_at, "guess": st.sdk.limit_guess }),
                );
            }
            "agy" => {
                st.agy.limit_resume = Some(next_at);
                st.agy.limit_guess = !reset_ms.is_some_and(|t| t > now);
                let _ = self.store.set(
                    &super::agy_chat::limit_key(&inst.id),
                    &json!({ "at": next_at, "guess": st.agy.limit_guess }),
                );
            }
            "codex" => {
                if let Some(wait) = st.codex.wait.as_mut() {
                    wait.at = next_at;
                    wait.reset = reset_ms.filter(|&t| t > now);
                    let _ = self.store.set(&super::codex_chat::limit_key(&inst.id), wait);
                }
            }
            _ => {}
        }
        Self::emit_status(inst, &st);
    }

    pub(super) fn recovery_tick(self: &Arc<Self>, inst: &Arc<Inst>) {
        let now = system_ms();
        let mut st = lock(&inst.st);
        if !st
            .recovery
            .as_ref()
            .is_some_and(|r| r.authorized && !r.checking && now >= r.next_try)
        {
            return;
        }
        let Some(wait) = Self::limit_view(&st) else {
            return;
        };
        if wait["resume_at"].as_i64().is_none_or(|at| at > now)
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
                if !chat.recovery_matches(&inst, &st, &ticket) {
                    chat.clear_recovery(&inst, &mut st);
                    Self::emit_status(&inst, &st);
                    return;
                }
                if Self::limit_view(&st)
                    .and_then(|w| w["resume_at"].as_i64())
                    .is_none_or(|at| at > system_ms())
                {
                    if let Some(r) = st.recovery.as_mut().filter(|r| r.operation == ticket.operation)
                    {
                        r.checking = false;
                    }
                    return;
                }
                crate::agy_profiles::gemini_model(st.model.as_deref())
            };
            let probe = match chat
                .profile_usage(engine, ticket.profile.clone(), true)
                .await
            {
                Ok(v) => probe_outcome(engine, &v, gemini, ticket.created),
                Err(_) => Probe::Retry,
            };
            match probe {
                Probe::Ready | Probe::NoLimits => {}
                Probe::Exhausted(reset_ms) => {
                    chat.defer_exhausted(&inst, &ticket.operation, reset_ms);
                    return;
                }
                Probe::LoggedOut => {
                    let mut st = lock(&inst.st);
                    if st
                        .recovery
                        .as_ref()
                        .is_some_and(|r| r.operation == ticket.operation)
                    {
                        chat.clear_recovery(&inst, &mut st);
                        Self::emit_status(&inst, &st);
                    }
                    return;
                }
                Probe::Retry => {
                    let next_try = system_ms() + probe_retry_delay_ms(ticket.retry_attempts);
                    chat.release_checking(&inst, &ticket.operation, next_try, true);
                    return;
                }
            }
            {
                let Ok(_write) = inst.continue_gate.try_write() else {
                    chat.release_checking(&inst, &ticket.operation, system_ms() + 3_000, false);
                    return;
                };
                let Ok(_profile) = inst.assistant_profile_op.try_read() else {
                    chat.release_checking(&inst, &ticket.operation, system_ms() + 3_000, false);
                    return;
                };
                {
                    let mut st = lock(&inst.st);
                    if !st
                        .recovery
                        .as_ref()
                        .is_some_and(|r| r.operation == ticket.operation)
                    {
                        return;
                    }
                    if !chat.recovery_matches(&inst, &st, &ticket) {
                        chat.clear_recovery(&inst, &mut st);
                        Self::emit_status(&inst, &st);
                        return;
                    }
                    if st.pending.is_some()
                        || !matches!(st.phase, Phase::Idle | Phase::Detached)
                        || Self::limit_view(&st)
                            .and_then(|w| w["resume_at"].as_i64())
                            .is_none_or(|at| at > system_ms())
                    {
                        if let Some(r) =
                            st.recovery.as_mut().filter(|r| r.operation == ticket.operation)
                        {
                            r.checking = false;
                        }
                        return;
                    }
                    // Claim once before submitting. A crash or an uncertain write will not double-submit.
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
                    if !claimed {
                        return;
                    }
                }
                if let Err(e) = chat.worker_input(&inst.id, "continue").await {
                    tracing::warn!(engine, code = %e.code, "Quota continuation needs review");
                    let mut st = lock(&inst.st);
                    if st.recovery.is_none() {
                        chat.clear_limit_wait_after_error(&inst, &mut st);
                        st.error = Some(e.code.to_string());
                        Self::emit_status(&inst, &st);
                    }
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
fn probe_classifies_quota_states() {
    assert_eq!(
        probe_outcome("codex", &json!({"state":"ok","at":10,"limits":{"windows":[]}}), false, 5),
        Probe::NoLimits
    );
    assert_eq!(
        probe_outcome("claude", &json!({"state":"no_limits","stale":true,"at":10}), false, 5),
        Probe::NoLimits
    );
    assert_eq!(
        probe_outcome("claude", &json!({"state":"unsupported","stale":true,"at":10}), false, 5),
        Probe::NoLimits
    );
    assert_eq!(
        probe_outcome("claude", &json!({"state":"logged_out","at":10}), false, 5),
        Probe::LoggedOut
    );
    assert_eq!(
        probe_outcome(
            "claude",
            &json!({"state":"ok","stale":true,"at":10,"limits":{"five_hour":{"used":5}}}),
            false,
            5
        ),
        Probe::Retry
    );
    assert_eq!(
        probe_outcome(
            "codex",
            &json!({"state":"ok","at":10,"limits":{"windows":[{"bucket":"","used":2},{"bucket":"Other","used":100}]}}),
            false,
            5
        ),
        Probe::Ready
    );
    assert_eq!(
        probe_outcome(
            "codex",
            &json!({"state":"ok","at":10,"limits":{"windows":[{"bucket":"","used":2},{"bucket":"","used":100,"resets_at":"2026-12-20T12:00:00Z"}]}}),
            false,
            5
        ),
        Probe::Exhausted(Some(
            time::OffsetDateTime::parse(
                "2026-12-20T12:00:00Z",
                &time::format_description::well_known::Rfc3339
            )
            .unwrap()
            .unix_timestamp()
                * 1000
        ))
    );
    assert_eq!(
        probe_outcome(
            "claude",
            &json!({"state":"ok","at":10,"limits":{"five_hour":{"used":2}}}),
            false,
            5
        ),
        Probe::Ready
    );
    assert_eq!(
        probe_outcome(
            "agy",
            &json!({"state":"ok","at":10,"limits":{"groups":[]}}),
            true,
            5
        ),
        Probe::NoLimits
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_auto_resumes_by_default_and_persists_across_restart() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let paths = crate::paths::Paths::discover(Some(home.path().to_path_buf())).unwrap();
    let store = Arc::new(Store::memory().unwrap());
    let instances = crate::instances::Instances::new(store.clone(), paths.clone());
    let input = crate::instances::Input {
        name: Some("c".into()),
        workdir: Some(work.path().display().to_string()),
        launch: Some("codex".into()),
        chat_ui: Some(true),
        ..Default::default()
    };
    let id = instances.create(input).await.unwrap().row.id;
    let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
    let inst = chat.inst(&id);
    let tid = "019a0000-0000-7000-8000-000000000002";
    chat.codex_loaded(
        &inst,
        &json!({ "thread": { "id": tid, "cwd": work.path(), "status": { "type": "idle" } }, "model": "gpt-5.4" }),
        0,
        None,
    );
    {
        let mut st = lock(&inst.st);
        chat.codex_arm_wait(&inst, &mut st);
    }
    let limit = chat.brief(&id).unwrap()["limit"].clone();
    assert_eq!(limit["authorized"], true);
    assert!(limit["operation"].as_str().is_some());
    assert_eq!(chat.brief(&id).unwrap()["board"], "working");

    // Simulate upgrade from a version that saved limit_key without quota.consent.
    let _ = store.remove(&key(&id));
    let chat2 = Chat::new(store.clone(), paths.clone(), instances.clone());
    chat2.codex_limit_restore();
    let limit2 = chat2.brief(&id).unwrap()["limit"].clone();
    assert_eq!(limit2["authorized"], true);
    assert!(limit2["operation"].as_str().is_some());
    assert_eq!(chat2.brief(&id).unwrap()["board"], "working");

    // Cancel clears both wait and recovery.
    chat2.codex_interrupt(&id).await.unwrap();
    assert!(chat2.brief(&id).unwrap()["limit"].is_null());
    assert!(store.get::<Recovery>(&key(&id)).unwrap().is_none());
}

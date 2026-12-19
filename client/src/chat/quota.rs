//! Explicit refreshes share one engine lane. Passive views never start a CLI.
use super::*;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Queries {
    lanes: [tokio::sync::Mutex<()>; 3],
    entries: Mutex<HashMap<(String, String), Entry>>,
}

struct Entry {
    generation: String,
    value: Value,
    attempts: u8,
    next: Instant,
}

fn delay(attempts: u8) -> Duration {
    Duration::from_secs(if attempts == 0 {
        900
    } else {
        (60u64 << (attempts - 1).min(4)).min(900)
    })
}

impl Chat {
    pub(crate) fn generation(&self, engine: &str, id: &str) -> Result<String, LocalError> {
        let home = &self.paths.home;
        let gone = LocalError::not_found;
        let raw = match engine {
            "claude" => crate::claude_profiles::signature(
                home,
                &crate::claude_profiles::get(&self.store, id).ok_or_else(gone)?,
            ),
            "codex" => crate::codex_profiles::signature(
                home,
                &crate::codex_profiles::get(&self.store, id).ok_or_else(gone)?,
            ),
            "agy" => {
                crate::agy_profiles::get(&self.store, id).ok_or_else(gone)?;
                format!(
                    "{id}|{:?}|{}",
                    crate::agy_profiles::local_email(home, id),
                    crate::agy_profiles::is_logged_in(home, id)
                )
            }
            _ => return Err(gone()),
        };
        use sha2::{Digest, Sha256};
        Ok(format!("{:x}", Sha256::digest(raw.as_bytes())))
    }

    fn quota_snapshot(
        &self,
        engine: &str,
        id: &str,
        generation: &str,
        fresh: bool,
    ) -> Option<Value> {
        let entries = lock(&self.queries.entries);
        let e = entries.get(&(engine.into(), id.into()))?;
        if e.generation != generation || (fresh && Instant::now() >= e.next) {
            return None;
        }
        let mut v = e.value.clone();
        v["stale"] = json!(e.attempts > 0 || Instant::now() >= e.next);
        Some(v)
    }

    pub(super) fn invalidate_usage(&self, engine: &str, id: &str) {
        lock(&self.queries.entries).remove(&(engine.into(), id.into()));
    }

    pub(super) fn cached_provider(&self, engine: &str, id: &str) -> Value {
        self.generation(engine, id)
            .ok()
            .and_then(|g| self.quota_snapshot(engine, id, &g, false))
            .map(|v| v["limits"].clone())
            .unwrap_or_default()
    }

    pub(crate) async fn profile_usage(
        self: &Arc<Self>,
        engine: &'static str,
        id: String,
        refresh: bool,
    ) -> Result<Value, LocalError> {
        let chat = self.clone();
        let generation = chat.generation(engine, &id)?;
        if !refresh {
            return Ok(chat
                .quota_snapshot(engine, &id, &generation, false)
                .unwrap_or_else(|| json!({"state":"no_limits"})));
        }
        // The spawned task owns the lane even when a tab disconnects.
        tokio::spawn(async move {
            let lane = match engine {
                "claude" => 0,
                "codex" => 1,
                _ => 2,
            };
            let _lock = chat.queries.lanes[lane].lock().await;
            let check = || -> Result<(), LocalError> {
                if chat.generation(engine, &id)? != generation {
                    return Err(LocalError::new("ASSISTANT_PROFILE_MISMATCH"));
                }
                Ok(())
            };
            check()?;
            if let Some(v) = chat.quota_snapshot(engine, &id, &generation, true) {
                return Ok(v);
            }
            let home = &chat.paths.home;
            let shell = chat.instances.shell();
            let mut value = match engine {
                "claude" => {
                    let p = crate::claude_profiles::get(&chat.store, &id)
                        .ok_or_else(LocalError::not_found)?;
                    if p.kind == crate::claude_profiles::Kind::Api {
                        crate::claude_profiles::api_usage(home, &p).await
                    } else {
                        crate::claude_profiles::usage(shell, home, &p).await
                    }
                }
                "codex" => {
                    let p = crate::codex_profiles::get(&chat.store, &id)
                        .ok_or_else(LocalError::not_found)?;
                    if p.is_api() {
                        crate::provider_quota::usage_view(
                            p.base_url.as_deref(),
                            &crate::codex_profiles::key_path(home, &id),
                        )
                        .await
                    } else {
                        chat.codex_official_profile_usage(&p).await
                    }
                }
                _ => {
                    let mut v = crate::agy_profiles::usage(&chat.store, home, shell, &id).await;
                    v["status"] = crate::agy_profiles::status(&chat.store, home, shell, &id).await;
                    v
                }
            };
            check()?;
            let mut entries = lock(&chat.queries.entries);
            entries.retain(|_, e| e.next.elapsed() < Duration::from_secs(86400));
            let key = (engine.to_owned(), id);
            let old = entries.get(&key).filter(|e| e.generation == generation);
            let failed = value["state"] == "failed"
                || value["state"] == "no_limits"
                || value["stale"] == true;
            let attempts = if failed {
                old.map_or(1, |e| e.attempts.saturating_add(1))
            } else {
                0
            };
            value["at"] = json!(crate::util::system_ms());
            if failed {
                if let Some(e) = old.filter(|e| e.value["state"] == "ok") {
                    value = e.value.clone();
                }
                value["stale"] = json!(true);
            }
            tracing::debug!(engine, attempts, "profile usage refresh");
            entries.insert(
                key,
                Entry {
                    generation,
                    value: value.clone(),
                    attempts,
                    next: Instant::now() + delay(attempts),
                },
            );
            Ok(value)
        })
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?
    }
}

#[test]
fn quota_backoff_is_bounded() {
    assert_eq!(delay(0).as_secs(), 900);
    assert_eq!(delay(1).as_secs(), 60);
    assert_eq!(delay(2).as_secs(), 120);
    assert_eq!(delay(255).as_secs(), 900);
}

#[tokio::test(flavor = "multi_thread")]
async fn passive_and_concurrent_usage_reads_share_profile_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let paths = crate::paths::Paths::discover(Some(home.path().to_path_buf())).unwrap();
    let store = Arc::new(Store::memory().unwrap());
    let profile = crate::codex_profiles::add_official(&store, &paths.home).unwrap();
    let instances = crate::instances::Instances::new(store.clone(), paths.clone());
    let chat = Chat::new(store, paths.clone(), instances);
    let hub = chat.codex_hub(&profile);
    let id = profile.id.clone();
    let passive = chat
        .profile_usage("codex", id.clone(), false)
        .await
        .unwrap();
    assert_eq!(passive["state"], "no_limits");
    assert!(hub.server.lock().await.is_none());
    let signature = crate::codex_profiles::signature(&paths.home, &profile);
    *lock(&hub.profile_usage) = Some((
        Instant::now(),
        signature,
        json!({"state":"ok","limits":{"windows":[{"used":33}]}}),
    ));
    let replies = futures_util::future::join_all(
        (0..20).map(|_| chat.profile_usage("codex", id.clone(), true)),
    )
    .await;
    let mut times = HashSet::new();
    for v in replies {
        let v = v.unwrap();
        assert_eq!(v["limits"]["windows"][0]["used"], 33);
        times.insert(v["at"].as_i64().unwrap());
    }
    assert_eq!(times.len(), 1);
    assert!(hub.server.lock().await.is_none());
    chat.invalidate_usage("codex", &id);
    assert_eq!(
        chat.profile_usage("codex", id, false).await.unwrap()["state"],
        "no_limits"
    );
}

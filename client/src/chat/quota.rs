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

#[derive(Serialize, Deserialize)]
struct PersistedEntry {
    generation: String,
    value: Value,
}

#[derive(Serialize, Deserialize)]
struct PersistedChatLimits {
    generation: String,
    limits: Value,
}

fn usage_cache_key(engine: &str, id: &str) -> String {
    format!("usage_cache.{engine}.{id}")
}

fn usage_chat_cache_key(engine: &str, id: &str) -> String {
    format!("usage_chat_cache.{engine}.{id}")
}

fn delay(attempts: u8) -> Duration {
    Duration::from_secs(if attempts == 0 {
        900
    } else {
        (60u64 << (attempts - 1).min(4)).min(900)
    })
}

pub(super) fn limits_fetched_at(v: &Value) -> i64 {
    v["fetched_at"].as_i64().unwrap_or(0)
}

fn rfc3339_ms(s: &str) -> Option<i64> {
    let t = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

/// 若缓存快照取于某个窗口的 `resets_at` 之前，且当前已过该重置时间，则说明缓存已跨窗口过期。
/// 取于重置时间之后的快照不会重复命中，避免上游时钟滞后时绕过缓存退避。
pub(super) fn usage_reset_passed(v: &Value, fetched_at_ms: i64, now_ms: i64) -> bool {
    if fetched_at_ms <= 0 {
        return false;
    }
    let expired = |w: &Value| {
        w["resets_at"]
            .as_str()
            .and_then(rfc3339_ms)
            .is_some_and(|reset| fetched_at_ms < reset && reset <= now_ms)
    };
    let check_obj = |obj: &Value| {
        expired(&obj["five_hour"])
            || expired(&obj["seven_day"])
            || obj["windows"].as_array().is_some_and(|a| a.iter().any(expired))
            || obj["groups"].as_array().is_some_and(|a| a.iter().any(expired))
    };
    check_obj(v) || check_obj(&v["limits"])
}

pub(super) fn has_limit_data(v: &Value) -> bool {
    if !v.is_object() {
        return false;
    }
    v["five_hour"].is_object()
        || v["seven_day"].is_object()
        || v["groups"].as_array().is_some_and(|a| !a.is_empty())
        || v["windows"].as_array().is_some_and(|a| !a.is_empty())
        || v["extra"].is_object()
        || v["credits"].is_object()
        || v["reset_credits"].is_number()
        || v["reset_cards"].as_array().is_some_and(|a| !a.is_empty())
        || v["today"].is_object()
        || v["plan"].is_string()
}

/// 合并两个来源的 limits：优先保留有实际额度数据且 `fetched_at` 更新的一份。
pub(super) fn pick_newer_limits(a: Value, b: Value) -> Value {
    match (has_limit_data(&a), has_limit_data(&b)) {
        (false, false) => {
            if a.is_object() {
                a
            } else if b.is_object() {
                b
            } else {
                Value::Null
            }
        }
        (true, false) => a,
        (false, true) => b,
        (true, true) => {
            if limits_fetched_at(&b) > limits_fetched_at(&a) {
                b
            } else {
                a
            }
        }
    }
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

    fn read_persisted_usage(&self, engine: &str, id: &str, generation: &str) -> Option<Value> {
        let saved = self.store.get::<PersistedEntry>(&usage_cache_key(engine, id)).ok()??;
        if saved.generation != generation || saved.value["state"] != "ok" {
            return None;
        }
        let mut v = saved.value;
        v["stale"] = json!(true);
        Some(v)
    }

    fn persist_usage_entry(&self, engine: &str, id: &str, generation: &str, value: &Value) {
        if value["state"] == "ok" {
            let mut clean = value.clone();
            clean["stale"] = json!(false);
            let _ = self.store.set(
                &usage_cache_key(engine, id),
                &PersistedEntry {
                    generation: generation.to_owned(),
                    value: clean,
                },
            );
        } else if value["state"] == "logged_out" {
            let _ = self.store.remove(&usage_cache_key(engine, id));
            let _ = self.store.remove(&usage_chat_cache_key(engine, id));
        }
    }

    pub(super) fn persist_chat_limits(&self, engine: &str, id: &str, limits: &Value) {
        if !has_limit_data(limits) {
            return;
        }
        let Ok(generation) = self.generation(engine, id) else {
            return;
        };
        let key = usage_chat_cache_key(engine, id);
        if let Ok(Some(old)) = self.store.get::<PersistedChatLimits>(&key) {
            if old.generation == generation
                && limits_fetched_at(&old.limits) > limits_fetched_at(limits)
                && limits_fetched_at(limits) > 0
            {
                return;
            }
        }
        let mut clean = limits.clone();
        if let Some(obj) = clean.as_object_mut() {
            obj.remove("stale");
        }
        let _ = self.store.set(&key, &PersistedChatLimits { generation, limits: clean });
    }

    pub(super) fn cached_chat_limits(&self, engine: &str, id: &str) -> Option<Value> {
        let generation = self.generation(engine, id).ok()?;
        let saved = self.store.get::<PersistedChatLimits>(&usage_chat_cache_key(engine, id)).ok()??;
        if saved.generation != generation || !has_limit_data(&saved.limits) {
            return None;
        }
        Some(saved.limits)
    }

    pub(super) fn record_profile_usage(&self, engine: &str, id: &str, mut value: Value) {
        if value["state"] != "ok" {
            return;
        }
        let Ok(generation) = self.generation(engine, id) else {
            return;
        };
        if value["at"].as_i64().unwrap_or(0) <= 0 {
            value["at"] = json!(crate::util::system_ms());
        }
        value["stale"] = json!(false);
        self.persist_usage_entry(engine, id, &generation, &value);
        let mut entries = lock(&self.queries.entries);
        entries.retain(|_, e| e.next.elapsed() < Duration::from_secs(86400));
        entries.insert(
            (engine.to_owned(), id.to_owned()),
            Entry {
                generation,
                value,
                attempts: 0,
                next: Instant::now() + delay(0),
            },
        );
    }

    fn quota_snapshot(
        &self,
        engine: &str,
        id: &str,
        generation: &str,
        fresh: bool,
    ) -> Option<Value> {
        let now_ms = crate::util::system_ms();
        let found = {
            let entries = lock(&self.queries.entries);
            entries.get(&(engine.into(), id.into())).and_then(|e| {
                let fetched_ms = e.value["at"].as_i64().unwrap_or(0);
                let reset_stale = e.attempts == 0 && usage_reset_passed(&e.value, fetched_ms, now_ms);
                if e.generation != generation || (fresh && (Instant::now() >= e.next || reset_stale)) {
                    return None;
                }
                let mut v = e.value.clone();
                v["stale"] = json!(e.attempts > 0 || Instant::now() >= e.next || reset_stale);
                Some(v)
            })
        };
        if found.is_some() {
            return found;
        }
        if !fresh {
            return self.read_persisted_usage(engine, id, generation);
        }
        None
    }

    pub(super) fn invalidate_usage(&self, engine: &str, id: &str) {
        lock(&self.queries.entries).remove(&(engine.into(), id.into()));
        let _ = self.store.remove(&usage_cache_key(engine, id));
        let _ = self.store.remove(&usage_chat_cache_key(engine, id));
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
                            &p.proxy,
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
            let key = (engine.to_owned(), id.clone());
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
                } else if value["state"] != "logged_out" {
                    if let Some(saved) = chat.read_persisted_usage(engine, &id, &generation) {
                        value = saved;
                    }
                }
                value["stale"] = json!(true);
            }
            chat.persist_usage_entry(engine, &id, &generation, &value);
            if !failed && value["state"] == "ok" && engine == "claude" && has_limit_data(&value["limits"]) {
                chat.persist_chat_limits(engine, &id, &value["limits"]);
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
fn usage_reset_passed_only_when_fetched_before_expired_window() {
    let past = "2026-12-20T01:00:00Z";
    let past_ms = rfc3339_ms(past).unwrap();
    let future = "2026-12-27T01:00:00Z";
    let codex_chat = json!({
        "five_hour": { "used": 100, "resets_at": past },
        "seven_day": { "used": 16, "resets_at": future },
    });
    assert!(usage_reset_passed(&codex_chat, past_ms - 60_000, past_ms + 60_000));
    assert!(!usage_reset_passed(&codex_chat, past_ms + 1_000, past_ms + 60_000));
    assert!(!usage_reset_passed(&codex_chat, past_ms - 60_000, past_ms - 1_000));
    assert!(!usage_reset_passed(&codex_chat, 0, past_ms + 60_000));

    let profile_win = json!({
        "state": "ok",
        "limits": { "windows": [{ "used": 100, "resets_at": past }] },
    });
    assert!(usage_reset_passed(&profile_win, past_ms - 1_000, past_ms));

    let agy_grp = json!({
        "state": "ok",
        "limits": { "groups": [{ "used": 100, "resets_at": past }] },
    });
    assert!(usage_reset_passed(&agy_grp, past_ms - 1_000, past_ms));
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_snapshot_bypasses_ttl_once_after_reset_boundary() {
    let home = tempfile::tempdir().unwrap();
    let paths = crate::paths::Paths::discover(Some(home.path().to_path_buf())).unwrap();
    let store = Arc::new(Store::memory().unwrap());
    let profile = crate::codex_profiles::add_official(&store, &paths.home).unwrap();
    let id = profile.id.clone();
    let instances = crate::instances::Instances::new(store.clone(), paths.clone());
    let chat = Chat::new(store, paths, instances);
    let generation = chat.generation("codex", &id).unwrap();
    let now_ms = crate::util::system_ms();
    let reset_iso = time::OffsetDateTime::from_unix_timestamp((now_ms / 1000) - 60)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    chat.record_profile_usage(
        "codex",
        &id,
        json!({
            "state": "ok",
            "at": now_ms - 120_000,
            "limits": { "windows": [{ "used": 100, "resets_at": reset_iso }] },
        }),
    );
    // 快照取于重置前、现在已过重置时间：fresh 读取绕过 TTL，passive 读取标 stale
    assert!(chat.quota_snapshot("codex", &id, &generation, true).is_none());
    assert_eq!(chat.quota_snapshot("codex", &id, &generation, false).unwrap()["stale"], true);

    // 若失败过（attempts > 0），仍然遵守退避，不绕过 TTL
    lock(&chat.queries.entries)
        .get_mut(&("codex".into(), id.clone()))
        .unwrap()
        .attempts = 1;
    assert!(chat.quota_snapshot("codex", &id, &generation, true).is_some());

    // 重置之后重新取到的快照正常命中缓存
    chat.record_profile_usage(
        "codex",
        &id,
        json!({
            "state": "ok",
            "at": now_ms,
            "limits": { "windows": [{ "used": 100, "resets_at": reset_iso }] },
        }),
    );
    assert_eq!(chat.quota_snapshot("codex", &id, &generation, true).unwrap()["stale"], false);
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

#[tokio::test(flavor = "multi_thread")]
async fn persisted_usage_survives_chat_restart_and_respects_invalidation() {
    let dir = tempfile::tempdir().unwrap();
    let paths = crate::paths::Paths::discover(Some(dir.path().to_path_buf())).unwrap();
    let store = Arc::new(Store::open(&dir.path().join("t.db")).unwrap());
    let profile = crate::codex_profiles::add_official(&store, &paths.home).unwrap();
    let id = profile.id.clone();
    let instances = crate::instances::Instances::new(store.clone(), paths.clone());
    let chat1 = Chat::new(store.clone(), paths.clone(), instances.clone());
    chat1.record_profile_usage("codex", &id, json!({"state":"ok","limits":{"windows":[{"used":28}]}}));
    chat1.persist_chat_limits("codex", &id, &json!({"five_hour":{"used":28},"fetched_at":12345}));

    // 模拟重启：新的 Chat 实例内存为空，应优先从 store 恢复并标 stale
    let chat2 = Chat::new(store.clone(), paths.clone(), instances);
    let passive = chat2.profile_usage("codex", id.clone(), false).await.unwrap();
    assert_eq!(passive["state"], "ok");
    assert_eq!(passive["stale"], true);
    assert_eq!(passive["limits"]["windows"][0]["used"], 28);
    let chat_lim = chat2.cached_chat_limits("codex", &id).unwrap();
    assert_eq!(chat_lim["five_hour"]["used"], 28);

    // 失效后内存和持久化缓存都应清空
    chat2.invalidate_usage("codex", &id);
    assert_eq!(chat2.profile_usage("codex", id.clone(), false).await.unwrap()["state"], "no_limits");
    assert!(chat2.cached_chat_limits("codex", &id).is_none());
}

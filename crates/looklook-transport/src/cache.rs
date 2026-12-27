//! 0 ms 本地快照缓存（Stale-While-Revalidate + 有界内存/磁盘持久化）：
//!
//! 切回前台或冷启动瞬间，本地网关优先吐出最近一次 `/api/status`、`/api/instances` 与活跃会话快照，
//! 画面零白屏、零骨架闪烁；后台多路径就绪后由 SSE 增量静默对齐。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tracing::warn;

const MAX_CACHE_ENTRIES: usize = 64;
const MAX_CACHE_TOTAL_BYTES: usize = 4 * 1024 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedEntry {
    pub key: String,
    pub body: String,
    pub content_type: String,
    pub updated_at_ms: u64,
}

pub struct SnapshotCache {
    entries: RwLock<HashMap<String, CachedEntry>>,
    persist_path: Option<PathBuf>,
    flush_lock: Mutex<()>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl SnapshotCache {
    pub fn in_memory() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            persist_path: None,
            flush_lock: Mutex::new(()),
        }
    }

    pub fn open(persist_path: impl AsRef<Path>) -> Self {
        let path = persist_path.as_ref().to_path_buf();
        let initial = match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<HashMap<String, CachedEntry>>(&raw) {
                Ok(map) => map,
                Err(e) => {
                    warn!("corrupt snapshot cache at {:?}, resetting: {e}", path);
                    HashMap::new()
                }
            },
            Err(_) => HashMap::new(),
        };
        Self {
            entries: RwLock::new(initial),
            persist_path: Some(path),
            flush_lock: Mutex::new(()),
        }
    }

    pub fn get(&self, key: &str) -> Option<CachedEntry> {
        self.entries.read().ok()?.get(key).cloned()
    }

    pub fn put(&self, key: impl Into<String>, body: impl Into<String>, content_type: impl Into<String>) {
        let k = key.into();
        let b = body.into();
        if b.len() > MAX_CACHE_TOTAL_BYTES {
            return;
        }
        let entry = CachedEntry {
            key: k.clone(),
            body: b,
            content_type: content_type.into(),
            updated_at_ms: now_ms(),
        };
        if let Ok(mut guard) = self.entries.write() {
            guard.insert(k, entry);
            // 按最旧更新时间淘汰超限条目，防止移动端内存与磁盘无限膨胀
            while guard.len() > MAX_CACHE_ENTRIES
                || guard.values().map(|e| e.body.len()).sum::<usize>() > MAX_CACHE_TOTAL_BYTES
            {
                let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.updated_at_ms)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                guard.remove(&oldest_key);
            }
        }
        if let Err(e) = self.flush() {
            warn!("snapshot cache flush failed: {e}");
        }
    }

    pub fn flush(&self) -> std::io::Result<()> {
        let Some(path) = &self.persist_path else {
            return Ok(());
        };
        let _flush_guard = self
            .flush_lock
            .lock()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "flush_lock poisoned"))?;
        let snapshot = self
            .entries
            .read()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "entries lock poisoned"))?
            .clone();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.{seq}.tmp"));
        let serialized = serde_json::to_vec(&snapshot)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(&tmp, serialized)?;
        std::fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persist_and_reload_zero_ms_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("snapshots.json");
        {
            let cache = SnapshotCache::open(&file);
            cache.put("/api/status", r#"{"ok":true,"ver":"v42"}"#, "application/json");
            let hit = cache.get("/api/status").unwrap();
            assert_eq!(hit.body, r#"{"ok":true,"ver":"v42"}"#);
        }
        let reloaded = SnapshotCache::open(&file);
        let hit = reloaded.get("/api/status").unwrap();
        assert_eq!(hit.body, r#"{"ok":true,"ver":"v42"}"#);
    }
}

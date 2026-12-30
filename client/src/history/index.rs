//! 本机统一会话索引。按 (工具, 原生会话号) 更新；正文、凭据不落索引。
//! 列表从原记录补齐摘要。只有明确提交的配置切换才合并，手动 fork 独立显示。
use super::*;
use crate::{error::LocalError, gateway::App, instances::View, store::Store};
use rusqlite::{params, OptionalExtension};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

// 同一台电脑的多个页面共享快照。变更期间到达的事件不能被正在进行的扫描清掉。
#[derive(Default)]
pub struct Index {
    generation: AtomicU64,
    notify: tokio::sync::Notify,
    snapshot: tokio::sync::Mutex<Option<(u64, Instant, Vec<Conv>)>>,
}

impl Index {
    #[cfg(test)]
    pub(crate) async fn seed_for_test(&self, rows: Vec<Conv>) {
        *self.snapshot.lock().await = Some((self.generation.load(Ordering::Acquire), Instant::now(), rows));
    }

    pub fn changed(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        self.notify.notify_one();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Source {
    #[serde(skip)]
    pub last_uuid: Option<String>,
    pub logical_id: String,
    #[serde(skip)]
    pub profile_id: Option<String>,
    #[serde(skip)]
    pub profile_name: Option<String>,
    #[serde(skip)]
    pub provider: Option<String>,
    pub running: bool,
    /// 已绑定会话的最后输入时间。记录文件的 updated_at 会随后台输出变化，仍用于历史分页。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_input_at: Option<String>,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub bytes: u64,
}

pub fn accounts(store: &Store, home: &Path) -> Vec<(String, PathBuf)> {
    crate::codex_profiles::list(store).into_iter().filter(|p| p.isolated()).map(|p| (p.id.clone(), p.home(home))).collect()
}

fn names(store: &Store, home: &Path) -> HashMap<(&'static str, String), String> {
    let mut map = HashMap::new();
    for p in crate::codex_profiles::list(store) {
        let name = crate::codex_profiles::display_name(home, &p);
        map.insert(("codex", p.id), name);
    }
    for p in crate::claude_profiles::list(store) {
        map.insert(("claude", p.id), p.name);
    }
    for p in crate::agy_profiles::list(store) {
        map.insert(("agy", p.id), p.name);
    }
    map
}

fn pinned(v: &View, agent: &str) -> Option<String> {
    match agent {
        "codex" => v.codex_profile.clone(),
        "claude" => v.claude_profile.clone(),
        "agy" => v.agy_profile.clone(),
        _ => None,
    }
}

type Key = (String, String);

struct Owner<'a> {
    view: &'a View,
    running: bool,
    path: Option<PathBuf>,
}

impl Owner<'_> {
    fn priority(&self) -> (bool, bool, &str) {
        let v = self.view;
        (v.row.archived_at.is_none(), self.running, v.input_at.as_deref().or(v.started_at.as_deref()).unwrap_or(&v.row.created_at))
    }
}

// 对话模式停掉后仍归原实例。重复绑定优先未归档、运行中、最近输入的那个。
fn owners<'a>(store: &Store, views: &'a [View]) -> HashMap<Key, Owner<'a>> {
    let mut out = HashMap::<Key, Owner>::new();
    for v in views {
        let running = v.running && v.task_alive != Some(false);
        if v.container.is_some() || (!running && !v.chat_ui && v.row.archived_at.is_none()) {
            continue;
        }
        let id = &v.row.id;
        let binding = crate::chat::binding(store, id);
        let thread = binding
            .as_ref()
            .map(|b| b.session_id.clone())
            .or_else(|| if running { v.conv_id.clone() } else { None })
            .or_else(|| store.get::<String>(&crate::instances::idle_resume_key(id)).ok().flatten())
            .or_else(|| store.get::<String>(&crate::instances::resume_key(id)).ok().flatten());
        let Some(thread) = thread else { continue };
        let agent = if v.chat_ui { &v.row.launch } else { v.tool.unwrap_or(&v.row.launch) };
        let key = (agent.to_string(), thread);
        let owner = Owner { view: v, running, path: binding.map(|b| b.transcript_path) };
        if out.get(&key).is_none_or(|old| owner.priority() > old.priority()) {
            out.insert(key, owner);
        }
    }
    out
}

#[derive(PartialEq)]
struct Record {
    logical: String,
    profile: Option<String>,
    provider: Option<String>,
    dir: String,
    ms: i64,
    path: Option<String>,
    instance: Option<String>,
    running: bool,
}

fn records(store: &Store) -> anyhow::Result<HashMap<Key, Record>> {
    store.with(|db| {
        let mut stmt = db
            .prepare("SELECT agent,native_id,logical_id,profile,provider,workdir,updated_ms,path,instance_id,running FROM conversation_index")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (r.get(0)?, r.get(1)?),
                Record {
                    logical: r.get(2)?,
                    profile: r.get(3)?,
                    provider: r.get(4)?,
                    dir: r.get(5)?,
                    ms: r.get(6)?,
                    path: r.get(7)?,
                    instance: r.get(8)?,
                    running: r.get(9)?,
                },
            ))
        })?;
        rows.collect()
    })
}

pub(crate) fn scan(store: &Store, home: &Path, views: &[View]) -> anyhow::Result<Vec<Conv>> {
    let owners = owners(store, views);
    let mut prior = records(store)?;
    let mut redirects: HashMap<String, String> = store.with(|db| {
        let mut stmt = db.prepare("SELECT previous,current FROM codex_redirect")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    })?;
    let saved = redirects.clone();
    let mut roots = HashMap::new();
    for ((agent, thread), owner) in &owners {
        if agent != "codex" {
            continue;
        }
        let previous = crate::chat::codex_chat::previous_threads(store, &owner.view.row.id, thread);
        if let Some(first) = previous.first() {
            let root = prior.get(&(agent.clone(), first.clone())).map(|r| &r.logical).unwrap_or(first).clone();
            roots.insert(thread.clone(), root);
            for old in previous {
                redirects.insert(old, thread.clone());
            }
        }
    }
    // 再次切换时，旧入口直接指到最新分支。仍被其他实例使用的会话保留。
    let mut aliases = redirects.clone();
    for (old, target) in &mut aliases {
        for _ in 0..redirects.len() {
            let Some(next) = redirects.get(target) else { break };
            if next == old {
                break;
            }
            *target = next.clone();
        }
    }
    let usage: HashMap<String, String> = store.get("usage_convs").ok().flatten().unwrap_or_default();
    // 删除官方账号只清除登录文件，仍可预览留下的历史。只读本机生成的账号目录，跳过链接。
    let mut dirs = accounts(store, home);
    if let Ok(entries) = std::fs::read_dir(home.join("codex-accounts")) {
        for entry in entries.flatten() {
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if id.len() == 8
                && id.chars().all(|c| c.is_ascii_alphanumeric())
                && entry.file_type().is_ok_and(|t| t.is_dir())
                && !dirs.iter().any(|(known, _)| known == &id)
            {
                dirs.push((id, entry.path()));
            }
        }
    }
    let q = Query { accounts: dirs, others: Some(true), ..Default::default() };
    let mut best = HashMap::<Key, Conv>::new();
    for c in list_blocking(&q) {
        let key = (c.agent.to_owned(), c.id.clone());
        // 跨目录复制的父记录可能只有一部分，复制时间也比原件新。
        let rank = |v: &Conv| {
            let path = v.source.path.as_deref();
            (
                owners.get(&key).and_then(|o| o.path.as_deref()).is_some_and(|p| Some(p) == path),
                v.source.bytes,
                prior.get(&key).is_some_and(|r| r.path.as_deref().map(Path::new) == path),
                std::cmp::Reverse(v.updated_ms),
            )
        };
        if best.get(&key).is_none_or(|v| rank(&c) > rank(v)) {
            best.insert(key, c);
        }
    }
    let ids: HashSet<_> = best.keys().filter(|(a, _)| a == "codex").map(|(_, id)| id.clone()).collect();
    let names = names(store, home);
    let mut changed = vec![];
    let mut out = vec![];
    for (key, mut c) in best {
        let owner = owners.get(&key);
        let old = prior.remove(&key);
        let s = &mut c.source;
        c.instance_id = owner.map(|o| o.view.row.id.clone());
        c.archived_at = owner.and_then(|o| o.view.row.archived_at);
        s.running = owner.is_some_and(|o| o.running);
        s.instance_input_at = owner.filter(|o| !o.view.private).and_then(|o| o.view.input_at.clone());
        if owner.is_some() {
            c.live = s.running;
        }
        s.profile_id = owner
            .and_then(|o| pinned(o.view, c.agent))
            .or_else(|| s.profile_id.take())
            .or_else(|| old.as_ref()?.profile.clone())
            .or_else(|| usage.get(&c.id)?.strip_prefix(&format!("{}:", c.agent)).map(str::to_owned));
        if let Some(id) = &s.profile_id {
            s.profile_name =
                names.get(&(c.agent, id.clone())).filter(|n| !n.is_empty()).cloned().or_else(|| (id != "official").then(|| id.clone()));
        }
        s.logical_id = (c.agent == "codex")
            .then(|| roots.get(&c.id).cloned())
            .flatten()
            .or_else(|| old.as_ref().map(|r| r.logical.clone()))
            .unwrap_or_else(|| c.id.clone());
        let record = Record {
            logical: s.logical_id.clone(),
            profile: s.profile_id.clone(),
            provider: s.provider.clone(),
            dir: c.workdir.clone(),
            ms: c.updated_ms,
            path: s.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            instance: c.instance_id.clone(),
            running: s.running,
        };
        if old.as_ref() != Some(&record) {
            changed.push((key, record));
        }
        if c.agent == "codex" && owner.is_none() && aliases.get(&c.id).is_some_and(|t| ids.contains(t)) {
            continue;
        }
        out.push(c);
    }
    store.tx(|tx| {
        let mut upsert = tx.prepare(
            "INSERT OR REPLACE INTO conversation_index
             (agent,native_id,logical_id,profile,provider,workdir,updated_ms,path,instance_id,running)
             VALUES(?,?,?,?,?,?,?,?,?,?)",
        )?;
        for ((a, id), r) in changed {
            upsert.execute(params![a, id, r.logical, r.profile, r.provider, r.dir, r.ms, r.path, r.instance, r.running])?;
        }
        for (a, id) in prior.keys() {
            tx.execute("DELETE FROM conversation_index WHERE agent=? AND native_id=?", params![a, id])?;
        }
        for (old, target) in aliases {
            if saved.get(&old) != Some(&target) {
                tx.execute("INSERT OR REPLACE INTO codex_redirect(previous,current) VALUES(?,?)", params![old, target])?;
            }
        }
        Ok(())
    })?;
    out.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub async fn current(app: &App) -> Result<Vec<Conv>, LocalError> {
    snapshot(app, |_| true).await
}

// 绑定可能早于首条消息落盘。换人时若快照还没有当前实例，在同一次请求内重扫一次。
pub async fn for_handoff(app: &App, id: &str) -> Result<Vec<Conv>, LocalError> {
    snapshot(app, |rows| rows.iter().any(|c| c.instance_id.as_deref() == Some(id))).await
}

async fn snapshot(app: &App, reusable: impl FnOnce(&[Conv]) -> bool) -> Result<Vec<Conv>, LocalError> {
    let index = &app.store.history;
    let mut cache = index.snapshot.lock().await;
    let generation = index.generation.load(Ordering::Acquire);
    if let Some((version, at, items)) = &*cache {
        if *version == generation && at.elapsed() < Duration::from_secs(5) && reusable(items) {
            return Ok(items.clone());
        }
    }
    let mut views = app.instances.list().await?;
    views.extend(app.instances.archived()?);
    let app = app.clone();
    let items =
        tokio::task::spawn_blocking(move || scan(&app.store, &app.paths.home, &views)).await.map_err(|_| LocalError::new("INTERNAL"))??;
    *cache = Some((generation, Instant::now(), items.clone()));
    Ok(items)
}

pub async fn run(app: App) {
    loop {
        if let Err(e) = current(&app).await {
            tracing::warn!(error=?e,"更新本机会话索引失败");
        }
        tokio::select! {
            _=app.store.history.notify.notified()=>tokio::time::sleep(Duration::from_millis(300)).await,
            _=tokio::time::sleep(Duration::from_secs(60))=>{}
        }
    }
}

pub async fn list(app: &App, q: Query) -> Result<Vec<Conv>, LocalError> {
    let mut items = current(app).await?;
    let store = app.store.clone();
    let cfg = app.translator.load_config();
    tokio::task::spawn_blocking(move || {
        native_history(&store, &mut items, cfg.enabled && cfg.display_mode != "original");
        let text = q.q.as_deref().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
        items.retain_mut(|c| {
            if q.agent.as_deref().is_some_and(|a| a != c.agent)
                || (c.origin.is_some() && q.others != Some(true))
                || q.before.is_some_and(|t| c.updated_ms >= t)
                || q.workdir.as_deref().map(str::trim).is_some_and(|d| !d.is_empty() && !same_dir(d, &c.workdir))
            {
                return false;
            }
            let Some(w) = &text else { return true };
            if q.deep == Some(true) {
                let file = c.source.path.clone().or_else(|| agy_transcript(&c.id));
                c.snippet = file.and_then(|p| find_in_file(&p, w));
            }
            c.snippet.is_some() || matches_text(c, w)
        });
        items.truncate(q.limit.unwrap_or(50).clamp(1, 500));
        items
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))
}

pub struct Target {
    pub id: String,
    pub workdir: String,
    pub profile: Option<String>,
    pub path: Option<PathBuf>,
}

pub fn lookup(store: &Store, agent: &str, id: &str) -> anyhow::Result<Option<Target>> {
    store.with(|db| {
        db.query_row(
            "SELECT native_id,profile,path,workdir FROM conversation_index WHERE agent=?1 AND native_id=
          CASE WHEN ?1='codex' AND NOT EXISTS(SELECT 1 FROM conversation_index WHERE agent=?1 AND native_id=?2 AND instance_id IS NOT NULL)
          THEN COALESCE((SELECT current FROM codex_redirect JOIN conversation_index ON agent='codex' AND native_id=current WHERE previous=?2),?2)
          ELSE ?2 END",
            params![agent, id],
            |r| Ok(Target { id: r.get(0)?, profile: r.get(1)?, path: r.get::<_, Option<String>>(2)?.map(PathBuf::from), workdir: r.get(3)? }),
        )
        .optional()
    })
}

pub async fn target(app: &App, agent: &str, id: &str) -> Result<Option<Target>, LocalError> {
    // 账号切换或实例解绑后，不能继续使用之前的跳转目标。
    let index = &app.store.history;
    let dirty = index.snapshot.lock().await.as_ref().is_none_or(|(v, _, _)| *v != index.generation.load(Ordering::Acquire));
    if dirty {
        current(app).await?;
        return Ok(lookup(&app.store, agent, id)?);
    }
    let existing = lookup(&app.store, agent, id)?;
    if existing.as_ref().is_some_and(|t| t.path.as_ref().is_none_or(|p| p.is_file())) {
        return Ok(existing);
    }
    snapshot(app, |_| false).await?;
    Ok(lookup(&app.store, agent, id)?)
}

pub fn resolve(store: &Store, views: &[View], agent: Option<&str>, thread: &str) -> Option<String> {
    let owners = owners(store, views);
    let matches = |a: &str| agent.is_none_or(|wanted| a == wanted);
    owners
        .iter()
        .find(|((a, id), _)| matches(a) && id == thread)
        .or_else(|| {
            owners.iter().find(|((a, id), o)| {
                a == "codex" && matches(a) && crate::chat::codex_chat::previous_threads(store, &o.view.row.id, id).iter().any(|t| t == thread)
            })
        })
        .map(|(_, o)| o.view.row.id.clone())
}

pub async fn folders(app: &App, per: usize) -> Vec<Folder> {
    let mut items = current(app).await.unwrap_or_default();
    let cfg = app.translator.load_config();
    native_history(&app.store, &mut items, cfg.enabled && cfg.display_mode != "original");
    group_folders(items.into_iter().filter(|c| c.origin.is_none()), per)
}

/// Resolve only indexed handles. The scanner flattens redirects, including after restart.
pub async fn lookup_by_logical_id(app: &App, id: &str) -> Result<Option<(Conv, Vec<String>)>, LocalError> {
    if !valid_id(id) {
        return Ok(None);
    }
    let items = current(app).await?;
    let redirect: Option<String> = app.store.with(|db| {
        db.query_row("SELECT current FROM codex_redirect WHERE previous=?", [id], |r| r.get(0)).optional()
    })?;
    let target = redirect.as_ref().and_then(|to| items.iter().find(|c| c.agent == "codex" && c.id == *to))
        .or_else(|| {
            let mut matches = items.iter().filter(|c| c.source.logical_id == id);
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        });
    let Some(target) = target else { return Ok(None) };
    Ok(Some((target.clone(), private_values(app, &items))))
}

pub(crate) fn private_values(app: &App, items: &[Conv]) -> Vec<String> {
    // Other accounts can be mentioned in a transcript too.
    let mut private = HashSet::new();
    for ((_, id), name) in names(&app.store, &app.paths.home) {
        private.extend([id, name].into_iter().filter(|v| !v.is_empty()));
    }
    for c in items {
        let s = &c.source;
        for value in [&s.profile_name, &s.profile_id, &s.provider].into_iter().flatten() {
            if !value.is_empty() { private.insert(value.clone()); }
        }
    }
    private.into_iter().collect()
}

#[cfg(test)]
mod reference_tests {
    use super::*;

    #[tokio::test]
    async fn redirect_reads_current_record_without_exposing_ui_fields() {
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "refs", key);
        let path = home.path().join("rollout-test.jsonl");
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":"next","cwd":"/home/private","source":"cli","model_provider":"vendorX"}});
        let msg = serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Current Alice vendorX /home/private"}]}});
        std::fs::write(&path, format!("{meta}\n{msg}\n")).unwrap();
        let mut next = parse_codex(&path).unwrap();
        next.source.path = Some(path);
        next.source.profile_name = Some("Alice".into());
        next.source.logical_id = "first".into();
        let mut prev = next.clone();
        prev.id = "first".into();
        prev.title = "Stale".into();
        let rows = vec![prev, next];
        let ui = crate::chat::mentions::sessions(&rows, "alice");
        assert!(ui[0]["label"].as_str().unwrap().contains("/home/private"));
        app.store.with(|db| db.execute("INSERT INTO codex_redirect(previous,current) VALUES('first','next')", [])).unwrap();
        let index = &app.store.history;
        *index.snapshot.lock().await = Some((index.generation.load(Ordering::Acquire), Instant::now(), rows));
        let read = crate::gateway::mcp::sessions::read;
        let metadata = read(&app, "first", None, 0).await.unwrap();
        assert!(metadata.get("messages").is_none());
        let result = read(&app, "first", Some(0), 1).await.unwrap();
        assert!(result["title"].as_str().unwrap().starts_with("Current"));
        assert_eq!(result["logical_id"], "first");
        assert_eq!(result["messages"].as_array().unwrap().len(), 1);
        for secret in ["Alice", "vendorX", "private", "profile_id", "profile_name", "provider", "path"] {
            assert!(!result.to_string().contains(secret));
        }
        assert!(read(&app, "/home/private", None, 1).await.is_none());
    }
}

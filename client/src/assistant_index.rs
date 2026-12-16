//! 助理的全文索引（设计稿 §5.1“搜原文”）：本机 SQLite FTS5，不调模型，返回原文和前后几句。
//!
//! - 索引的东西：记忆页（按小节）、每日流水、助理的全部对话、看看里所有 Claude Code / Codex 会话的记录、
//!   导进来只供搜索的 Claude Code / Codex 自己的记忆（`imported`）。
//! - **索引只是索引**：放在 `memory/index.sqlite`，坏了、对不上了就删掉重建（[`rebuild`]），原始的记录和记忆文件才是底。
//! - 中文没有空格：字按相邻两个一组（“支付回调” → 支付 付回 回调）放进 FTS，查的时候同样拆，英文按词。
//! - 记录文件按大小和修改时间增量更新；“彻底忘掉”的那段记下指纹，以后重建也不再收进来。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::paths::Paths;

/// 一条消息最多收多少字
const BODY_MAX: usize = 3000;
/// 太大的记录文件不收（多半是工具输出塞满的）
const FILE_MAX: u64 = 200 * 1024 * 1024;
/// 导进来的记忆文件按段切，一段最多多少字
const CHUNK: usize = 1500;

use crate::assistant_memory::DEFAULT_SPACE;

static DB: Mutex<Option<HashMap<PathBuf, Connection>>> = Mutex::new(None);

pub fn db_path_in(paths: &Paths, space: &str) -> PathBuf {
    crate::assistant_memory::root_in(paths, space).join("index.sqlite")
}

pub fn db_path(paths: &Paths) -> PathBuf {
    db_path_in(paths, DEFAULT_SPACE)
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, src TEXT NOT NULL, mtime INTEGER NOT NULL, size INTEGER NOT NULL, title TEXT NOT NULL DEFAULT '', workdir TEXT NOT NULL DEFAULT '', conv TEXT NOT NULL DEFAULT '');
CREATE VIRTUAL TABLE IF NOT EXISTS docs USING fts5(toks, body UNINDEXED, src UNINDEXED, ref UNINDEXED, role UNINDEXED, at UNINDEXED, file UNINDEXED, h UNINDEXED, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS forgotten (h TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
";

fn with_in<T>(paths: &Paths, space: &str, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Option<T> {
    let mut g = DB.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    let want = db_path_in(paths, space);
    if !map.contains_key(&want) {
        let _ = std::fs::create_dir_all(want.parent()?);
        let open = || -> rusqlite::Result<Connection> {
            let c = Connection::open(&want)?;
            let _ = c.pragma_update(None, "journal_mode", "WAL");
            c.execute_batch(SCHEMA)?;
            Ok(c)
        };
        let c = match open() {
            Ok(c) => c,
            Err(e) => {
                // 坏了：删掉重建（索引只是索引）
                tracing::warn!(error = %e, space, "助理索引打不开，重建");
                let _ = std::fs::remove_file(&want);
                if let Some(stamps) = MEM_STAMP.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    stamps.remove(&want);
                }
                open().ok()?
            }
        };
        if map.len() >= 16 {
            map.clear();
        }
        map.insert(want.clone(), c);
    }
    let c = map.get_mut(&want)?;
    match f(c) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(error = %e, space, "助理索引出错");
            None
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
}

/// 拆成要放进索引（或者拿去查）的词：中文两字一组，英文、数字按词（小写；带下划线的标识符同时保留完整词与拆分子词）
pub fn toks(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut word = String::new();
    let mut run: Vec<char> = vec![];
    let flush_word = |word: &mut String, out: &mut Vec<String>| {
        if word.is_empty() {
            return;
        }
        let w = std::mem::take(word);
        let has_under = w.contains('_');
        out.push(w.clone());
        if has_under {
            for part in w.split('_').filter(|p| p.len() >= 2) {
                out.push(part.to_string());
            }
        }
    };
    let flush_run = |run: &mut Vec<char>, out: &mut Vec<String>| {
        if run.len() == 1 {
            out.push(run[0].to_string());
        }
        for w in run.windows(2) {
            out.push(w.iter().collect());
        }
        run.clear();
    };
    for c in s.chars() {
        if is_cjk(c) {
            flush_word(&mut word, &mut out);
            run.push(c);
        } else if c.is_alphanumeric() || c == '_' {
            flush_run(&mut run, &mut out);
            word.extend(c.to_lowercase());
        } else {
            flush_run(&mut run, &mut out);
            flush_word(&mut word, &mut out);
        }
    }
    flush_run(&mut run, &mut out);
    flush_word(&mut word, &mut out);
    out
}

fn hash(src: &str, r: &str, body: &str) -> String {
    let d = Sha256::digest(format!("{src}\0{r}\0{body}").as_bytes());
    d.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    }
}

struct Doc<'a> {
    src: &'a str,
    r: &'a str,
    role: &'a str,
    at: i64,
    file: &'a str,
    body: String,
}

fn insert(c: &Connection, d: &Doc) -> rusqlite::Result<()> {
    let body = clip(d.body.trim(), BODY_MAX);
    if body.is_empty() {
        return Ok(());
    }
    let h = hash(d.src, d.r, &body);
    if c.query_row("SELECT 1 FROM forgotten WHERE h=?1", [&h], |_| Ok(())).optional()?.is_some() {
        return Ok(());
    }
    c.execute("INSERT INTO docs (toks, body, src, ref, role, at, file, h) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)", params![toks(&body).join(" "), body, d.src, d.r, d.role, d.at, d.file, h])?;
    Ok(())
}

/// 上次收记忆、流水时它们文件的样子（按空间索引路径缓存；没变就不用重收）
static MEM_STAMP: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

/// 记忆页、流水这几个目录里文件的名字、大小、修改时间
fn memory_stamp_in(paths: &Paths, space: &str) -> String {
    let r = crate::assistant_memory::root_in(paths, space);
    let mut v: Vec<String> = vec![];
    for d in crate::assistant_memory::Dir::ALL.iter().map(|k| k.name()).chain(["journal"]) {
        if space == crate::assistant_memory::SHARED_SPACE && d == "you" {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(r.join(d)) else { continue };
        for f in rd.flatten() {
            let Ok(m) = f.metadata() else { continue };
            let (t, n) = file_stamp(&m);
            v.push(format!("{d}/{}:{t}:{n}", f.file_name().to_string_lossy()));
        }
    }
    if space == crate::assistant_memory::SHARED_SPACE {
        if let Ok(m) = std::fs::metadata(r.join("team.md")) {
            let (t, n) = file_stamp(&m);
            v.push(format!("team.md:{t}:{n}"));
        }
    }
    v.sort();
    let d = Sha256::digest(v.join("\n").as_bytes());
    d.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// 记忆页、流水：小，变了就整个重收
fn index_memory_in(paths: &Paths, space: &str, c: &mut Connection) -> rusqlite::Result<()> {
    let stamp = memory_stamp_in(paths, space);
    let want = db_path_in(paths, space);
    let mut g = MEM_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if map.get(&want).is_some_and(|s| *s == stamp) {
        return Ok(());
    }
    index_memory_now_in(paths, space, c)?;
    map.insert(want, stamp);
    Ok(())
}

fn index_memory_now_in(paths: &Paths, space: &str, c: &mut Connection) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    tx.execute("DELETE FROM docs WHERE src IN ('memory','archive','journal')", [])?;
    for p in crate::assistant_memory::pages_in(paths, space) {
        let Some(full) = crate::assistant_memory::page_in(paths, space, &p.id) else { continue };
        // 按“## ”小节分段：搜到的是那一节；首节附带别名和项目路径，按叫法/目录也能搜到
        let body = crate::assistant_memory::read_front(&full.text).1;
        let mut head_line = format!("{} — {}", p.name, p.description);
        if !p.aliases.is_empty() {
            head_line.push_str(&format!("（{}）", p.aliases.join("、")));
        }
        if let Some(path) = p.path.as_deref().filter(|s| !s.trim().is_empty()) {
            head_line.push_str(&format!(" [{path}]"));
        }
        let mut parts: Vec<String> = vec![head_line];
        for l in body.lines() {
            if l.starts_with("## ") || parts.last().is_some_and(|x| x.chars().count() > CHUNK) {
                parts.push(String::new());
            }
            let last = parts.last_mut().unwrap();
            last.push_str(l);
            last.push('\n');
        }
        if parts.len() > 1 {
            let head = parts.remove(0);
            parts[0] = format!("{head}\n{}", parts[0]);
        }
        for part in parts {
            insert(&tx, &Doc { src: "memory", r: &p.id, role: p.dir.name(), at: p.updated, file: "", body: part })?;
        }
    }
    let dir = crate::assistant_memory::root_in(paths, space).join("journal");
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut days: Vec<PathBuf> = rd.flatten().map(|f| f.path()).collect();
        days.sort();
        for f in days {
            let day = f.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let Ok(s) = std::fs::read_to_string(&f) else { continue };
            let at0 = day_ms(&day);
            for l in s.lines().filter(|l| !l.trim().is_empty()) {
                let t = l.trim_start_matches("- ");
                let at = at0 + t.get(..5).and_then(|hm| Some(hm[..2].parse::<i64>().ok()? * 3_600_000 + hm[3..].parse::<i64>().ok()? * 60_000)).unwrap_or(0);
                insert(&tx, &Doc { src: "journal", r: &day, role: "", at, file: "", body: t.to_string() })?;
            }
        }
    }
    tx.commit()
}

/// `2026-11-26` → 那天本地零点（毫秒）；解析不了是 0
fn day_ms(day: &str) -> i64 {
    let mut it = day.split('-').map(|x| x.parse::<i64>().ok());
    let (Some(Some(y)), Some(Some(m)), Some(Some(d))) = (it.next(), it.next(), it.next()) else { return 0 };
    crate::util::local_ms(y as i32, m as u32, d as u32).unwrap_or(0)
}

/// 各账号的 Claude Code 配置目录（默认的在 history 里另算）
fn claude_roots(store: &crate::store::Store, home: &Path) -> Vec<PathBuf> {
    crate::claude_profiles::list(store).iter().map(|p| crate::claude_profiles::config_paths(home, p).0).collect()
}

/// 导进来只供搜索的：Claude Code 各项目的自动记忆、Codex 的记忆（设计稿 §5.6）
pub fn imported_files(store: &crate::store::Store, paths: &Paths) -> Vec<PathBuf> {
    let mut roots = claude_roots(store, &paths.home);
    roots.push(crate::chat::models::config_dir());
    roots.sort();
    roots.dedup();
    let own = crate::assistant::dir(paths);
    let own_key: String = own.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let mut out = vec![];
    for r in roots {
        let Ok(rd) = std::fs::read_dir(r.join("projects")) else { continue };
        for proj in rd.flatten() {
            // 助理自己的工作目录不要（它不用 Claude Code 自带的记忆）
            if proj.file_name().to_string_lossy().starts_with(&own_key) {
                continue;
            }
            if let Ok(md) = std::fs::read_dir(proj.path().join("memory")) {
                out.extend(md.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "md")));
            }
        }
    }
    let codex = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".codex")));
    if let Some(c) = codex {
        let mut stack = vec![(c.join("memories"), 0)];
        while let Some((d, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for f in rd.flatten() {
                let p = f.path();
                if depth < 3 && p.is_dir() {
                    stack.push((p, depth + 1));
                } else if p.extension().is_some_and(|x| x == "md") {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// 大脑以前用 Claude Code 自带记忆时留下的目录（所有账号下 `projects/<大脑目录>/memory/`）：升级时导入成页一次
pub fn brain_memory_dirs(store: &crate::store::Store, paths: &Paths) -> Vec<PathBuf> {
    let mut roots = claude_roots(store, &paths.home);
    roots.push(crate::chat::models::config_dir());
    roots.sort();
    roots.dedup();
    let own_key: String = crate::assistant::dir(paths).to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let mut out = vec![];
    for r in roots {
        let Ok(rd) = std::fs::read_dir(r.join("projects")) else { continue };
        for proj in rd.flatten() {
            if proj.file_name().to_string_lossy().starts_with(&own_key) && proj.path().join("memory").is_dir() {
                out.push(proj.path().join("memory"));
            }
        }
    }
    out
}

fn file_stamp(m: &std::fs::Metadata) -> (i64, i64) {
    let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
    (mtime, m.len() as i64)
}

/// 对话记录、导进来的记忆（按空间隔离：共享空间与非默认个人空间只收本空间的助理对话，不把本机私密会话混进共享索引）
fn index_files_in(paths: &Paths, store: &crate::store::Store, space: &str) -> usize {
    // 测试里不去扫这台电脑上真的对话记录
    if cfg!(test) {
        return 0;
    }
    let known: HashMap<String, (i64, i64)> = with_in(paths, space, |c| {
        let mut st = c.prepare("SELECT path, mtime, size FROM files")?;
        let v = st.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))))?.collect();
        v
    })
    .unwrap_or_default();
    let own = crate::assistant::dir_in(paths, space);
    let include_machine_logs = space == DEFAULT_SPACE;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut n = 0;
    let codex_homes = crate::history::codex_homes_for(&paths.home);
    for (p, m, agent) in crate::history::log_files_with_codex(&claude_roots(store, &paths.home), &codex_homes) {
        let key = p.display().to_string();
        let stamp = file_stamp(&m);
        if m.len() > FILE_MAX || known.get(&key) == Some(&stamp) {
            if known.contains_key(&key) {
                seen.insert(key);
            }
            continue;
        }
        let Some(t) = crate::history::log_text(&p, agent) else { continue };
        let in_own = !t.workdir.is_empty() && Path::new(&t.workdir).starts_with(&own);
        if !in_own && !include_machine_logs {
            continue;
        }
        seen.insert(key.clone());
        let src = if in_own { "assistant" } else { agent };
        let ok = with_in(paths, space, |c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM docs WHERE file=?1", [&key])?;
            for (role, text, at) in &t.messages {
                insert(&tx, &Doc { src, r: &t.id, role, at: *at, file: &key, body: text.clone() })?;
            }
            tx.execute("INSERT OR REPLACE INTO files (path, src, mtime, size, title, workdir, conv) VALUES (?1,?2,?3,?4,?5,?6,?7)", params![key, src, stamp.0, stamp.1, clip(&t.title, 80), t.workdir, t.id])?;
            tx.commit()
        });
        n += ok.is_some() as usize;
    }
    if include_machine_logs {
        for p in imported_files(store, paths) {
            let key = p.display().to_string();
            seen.insert(key.clone());
            let Ok(m) = std::fs::metadata(&p) else { continue };
            let stamp = file_stamp(&m);
            if known.get(&key) == Some(&stamp) {
                continue;
            }
            let Ok(s) = std::fs::read_to_string(&p) else { continue };
            // 按空行分段，再拼到不超过一段的长度
            let mut chunk = String::new();
            let mut parts = vec![];
            for para in s.split("\n\n") {
                if chunk.chars().count() + para.chars().count() > CHUNK && !chunk.is_empty() {
                    parts.push(std::mem::take(&mut chunk));
                }
                chunk.push_str(para);
                chunk.push_str("\n\n");
            }
            parts.push(chunk);
            let title = imported_title(&p);
            let ok = with_in(paths, space, |c| {
                let tx = c.transaction()?;
                tx.execute("DELETE FROM docs WHERE file=?1", [&key])?;
                for part in &parts {
                    insert(&tx, &Doc { src: "imported", r: &key, role: "", at: stamp.0, file: &key, body: part.clone() })?;
                }
                tx.execute("INSERT OR REPLACE INTO files (path, src, mtime, size, title, workdir, conv) VALUES (?1,'imported',?2,?3,?4,'','')", params![key, stamp.0, stamp.1, title])?;
                tx.commit()
            });
            n += ok.is_some() as usize;
        }
    }
    // 没了的文件：从索引里去掉
    let gone: Vec<String> = known.into_keys().filter(|p| !seen.contains(p)).collect();
    if !gone.is_empty() {
        with_in(paths, space, |c| {
            let tx = c.transaction()?;
            for p in &gone {
                tx.execute("DELETE FROM docs WHERE file=?1", [p])?;
                tx.execute("DELETE FROM files WHERE path=?1", [p])?;
            }
            tx.commit()
        });
    }
    n
}

/// 导进来的记忆文件的名字：“Claude Code · 项目文件夹 · 文件名”或“Codex · 文件名”
fn imported_title(p: &Path) -> String {
    let name = p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let comps: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if let Some(i) = comps.iter().position(|c| c == "projects") {
        let proj = comps.get(i + 1).cloned().unwrap_or_default();
        let proj = proj.rsplit('-').find(|s| !s.is_empty()).unwrap_or(&proj).to_string();
        return format!("Claude Code · {proj} · {name}");
    }
    format!("Codex · {name}")
}

/// 更新指定空间的索引
pub fn refresh_in(paths: &Paths, store: &crate::store::Store, space: &str) {
    // 同一时间只跑一个（后台定时的和手动重建的不要一起扫）
    static ONE: Mutex<()> = Mutex::new(());
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let started = std::time::Instant::now();
    refresh_memory_in(paths, space);
    let n = index_files_in(paths, store, space);
    if n > 0 {
        tracing::info!(space, files = n, ms = started.elapsed().as_millis() as u64, "助理索引：更新了");
    }
}

/// 更新索引：记忆、流水整个重收；记录文件改过的才重收（第一次会久一些）。在后台线程里调
pub fn refresh(paths: &Paths, store: &crate::store::Store) {
    refresh_in(paths, store, DEFAULT_SPACE);
}

/// 只重收记忆和流水（搜之前、改了记忆以后，很快）
pub fn refresh_memory_in(paths: &Paths, space: &str) {
    with_in(paths, space, |c| index_memory_in(paths, space, c));
}

pub fn refresh_memory(paths: &Paths) {
    refresh_memory_in(paths, DEFAULT_SPACE);
}

/// 删掉重建（指定空间）
pub fn rebuild_in(paths: &Paths, store: &crate::store::Store, space: &str) {
    let db = db_path_in(paths, space);
    // 彻底忘掉的指纹要留着：先读出来
    let forgotten: Vec<String> = with_in(paths, space, |c| {
        let mut st = c.prepare("SELECT h FROM forgotten")?;
        let v = st.query_map([], |r| r.get(0))?.collect();
        v
    })
    .unwrap_or_default();
    if let Some(m) = DB.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&db);
    }
    let _ = std::fs::remove_file(&db);
    for ext in ["sqlite-wal", "sqlite-shm"] {
        let _ = std::fs::remove_file(db.with_extension(ext));
    }
    if let Some(stamps) = MEM_STAMP.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        stamps.remove(&db);
    }
    with_in(paths, space, |c| {
        for h in &forgotten {
            c.execute("INSERT OR IGNORE INTO forgotten (h) VALUES (?1)", [h])?;
        }
        Ok(())
    });
    refresh_in(paths, store, space);
}

/// 删掉重建
pub fn rebuild(paths: &Paths, store: &crate::store::Store) {
    rebuild_in(paths, store, DEFAULT_SPACE);
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    /// memory | journal | assistant | claude | codex | agy | imported
    pub src: String,
    /// 记忆页 id、流水的日期、对话 id、导入文件的路径
    #[serde(rename = "ref")]
    pub r: String,
    pub role: String,
    pub at: i64,
    /// 对话标题、导入文件的名字
    pub title: String,
    pub workdir: String,
    /// 命中的那一段（前后几句）
    pub snippet: String,
    /// 位置（也是彻底忘掉用的指纹）：`source_read` 按它展开前后文，整理的依据记它
    pub h: String,
    /// 记录文件（对话、导入的记忆）
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
}

fn snippet(body: &str, terms: &[String]) -> String {
    let lower = body.to_lowercase();
    let chars: Vec<char> = body.chars().collect();
    // 单看首个命中常常只看到页头的项目名。优先截取能同时解释多个关键词的段落。
    // 小写转换可能扩展字符（İ），把命中位置映射回原文，避免偏移越界。
    let mut positions = Vec::with_capacity(lower.len());
    for (i, c) in chars.iter().enumerate() {
        for ch in c.to_lowercase() {
            positions.resize(positions.len() + ch.len_utf8(), i);
        }
    }
    let mut hits = Vec::new();
    for (id, term) in terms.iter().enumerate() {
        hits.extend(lower.match_indices(term).filter_map(|(byte, _)| positions.get(byte).map(|&pos| (pos, id))));
    }
    hits.sort_unstable();
    let mut counts = vec![0; terms.len()];
    let (mut left, mut distinct, mut best, mut at) = (0, 0, 0, 0);
    for &(pos, id) in &hits {
        if counts[id] == 0 {
            distinct += 1;
        }
        counts[id] += 1;
        while pos - hits[left].0 >= 180 {
            let old = hits[left].1;
            counts[old] -= 1;
            if counts[old] == 0 {
                distinct -= 1;
            }
            left += 1;
        }
        if distinct > best {
            best = distinct;
            at = hits[left].0;
        }
    }
    let from = at.saturating_sub(80);
    let to = (from + 300).min(chars.len());
    let mut s: String = chars[from..to].iter().collect();
    if from > 0 {
        s.insert(0, '…');
    }
    if to < chars.len() {
        s.push('…');
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn source_weight(src: &str) -> f64 {
    match src {
        "memory" => 1.65,
        "journal" => 1.15,
        "assistant" => 1.10,
        "imported" => 1.00,
        _ => 0.85,
    }
}

fn recency_factor(at: i64, now: i64) -> f64 {
    if at <= 0 {
        return 0.75;
    }
    let age_days = ((now - at).max(0) as f64) / 86_400_000.0;
    // 30 天半衰期，保留 0.55 下限让长期有效的关键记忆仍具高分
    0.55 + 0.45 * 0.5_f64.powf(age_days / 30.0)
}

/// 按词找（指定空间）：融合 FTS5 BM25、来源权重与时间衰减排序；多词查询严格全命中不足时自动做覆盖率加权补全。
/// `srcs` 只找这几类（空 = 全部）。
pub fn search_in(paths: &Paths, space: &str, q: &str, srcs: &[&str], limit: usize) -> Vec<Hit> {
    refresh_memory_in(paths, space);
    let mut words: Vec<String> = q
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| matches!(c, ',' | '，' | '。' | '；' | ';' | '：' | ':' | '!' | '！' | '?' | '？' | '"' | '\'' | '(' | ')' | '（' | '）')).to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    words.sort_unstable();
    words.dedup();
    let ts: Vec<String> = words.iter().map(|w| toks(w).join(" ")).filter(|s| !s.is_empty()).collect();
    if ts.is_empty() || limit == 0 {
        return vec![];
    }
    let filter = if srcs.is_empty() { String::new() } else { format!(" AND docs.src IN ({})", srcs.iter().map(|s| format!("'{}'", s.replace('\'', ""))).collect::<Vec<_>>().join(",")) };
    type Row = (String, String, String, String, i64, String, String, f64, String, String, usize);
    // 先按原词核对再计入候选上限，避免双字组相同的无关记录挤掉真正命中。
    let query_fts = |expr: &str, cap: usize, min_match: usize| -> Vec<Row> {
        with_in(paths, space, |c| {
            let sql = format!("SELECT body, docs.src, ref, role, at, file, h, rank, coalesce(title,''), coalesce(workdir,'')
                FROM docs LEFT JOIN files ON files.path = docs.file
                WHERE docs MATCH ?1{filter} ORDER BY rank, at DESC");
            let mut st = c.prepare(&sql)?;
            let mut rows = st.query([expr])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let body: String = r.get(0)?;
                let lower = body.to_lowercase();
                let matched = words.iter().filter(|w| lower.contains(w.as_str())).count();
                if matched >= min_match {
                    out.push((body, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get::<_, f64>(7).unwrap_or(-1.0), r.get(8)?, r.get(9)?, matched));
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            Ok(out)
        }).unwrap_or_default()
    };
    let phrases: Vec<String> = ts.iter().map(|t| format!("\"{}\"", t.replace('"', ""))).collect();
    let strict_rows = query_fts(&phrases.join(" "), limit.saturating_mul(8).max(40), words.len());
    let now = crate::util::system_ms();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut scored: Vec<(f64, i64, Hit)> = Vec::new();
    let push_row = |scored: &mut Vec<(f64, i64, Hit)>, seen: &mut std::collections::HashSet<String>, row: Row| {
        let (body, src, r, role, at, file, h, rank, title, workdir, matched) = row;
        if !seen.insert(h.clone()) {
            return;
        }
        let coverage = (matched as f64) / (words.len() as f64);
        let bm25 = (-rank).clamp(0.05, 50.0);
        let score = bm25 * source_weight(&src) * recency_factor(at, now) * coverage * coverage;
        scored.push((score, at, Hit { snippet: snippet(&body, &words), src, r, role, at, title, workdir, h, file }));
    };
    for row in strict_rows {
        push_row(&mut scored, &mut seen, row);
    }
    // 多词查询严格匹配不足时：退化到 OR 召回，要求至少命中一半以上（且 >= 2 个）原词，按覆盖率与综合分排序
    if scored.len() < limit && phrases.len() >= 2 {
        let min_match = ((words.len() + 1) / 2).max(2);
        for row in query_fts(&phrases.join(" OR "), limit.saturating_mul(6).max(30), min_match) {
            push_row(&mut scored, &mut seen, row);
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    scored.truncate(limit);
    scored.into_iter().map(|(_, _, h)| h).collect()
}

pub fn search(paths: &Paths, q: &str, srcs: &[&str], limit: usize) -> Vec<Hit> {
    search_in(paths, DEFAULT_SPACE, q, srcs, limit)
}

/// 彻底忘掉索引里的一段：删掉，记下指纹，以后不再收。返回那一段（调用方再去原记录里处理）
pub fn forget_in(paths: &Paths, space: &str, h: &str) -> Option<Hit> {
    with_in(paths, space, |c| {
        let hit = c
            .query_row("SELECT body, src, ref, role, at, file FROM docs WHERE h=?1", [h], |r| {
                Ok(Hit { snippet: r.get(0)?, src: r.get(1)?, r: r.get(2)?, role: r.get(3)?, at: r.get(4)?, file: r.get(5)?, title: String::new(), workdir: String::new(), h: h.to_string() })
            })
            .optional()?;
        c.execute("INSERT OR IGNORE INTO forgotten (h) VALUES (?1)", [h])?;
        c.execute("DELETE FROM docs WHERE h=?1", [h])?;
        Ok(hit)
    })
    .flatten()
}

pub fn forget(paths: &Paths, h: &str) -> Option<Hit> {
    forget_in(paths, DEFAULT_SPACE, h)
}

/// 按位置展开前后文用的一段
#[derive(Debug, Clone, Serialize)]
pub struct Piece {
    pub h: String,
    pub role: String,
    pub at: i64,
    pub body: String,
    /// 就是要找的那一段
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Source {
    pub src: String,
    #[serde(rename = "ref")]
    pub r: String,
    pub title: String,
    pub workdir: String,
    pub pieces: Vec<Piece>,
}

/// 一个位置的前后文：同一份记录（同一个对话、同一天的流水、同一页）里前后各 `around` 段
pub fn source_read_in(paths: &Paths, space: &str, h: &str, around: usize) -> Option<Source> {
    refresh_memory_in(paths, space);
    let around = around.clamp(0, 20) as i64;
    with_in(paths, space, |c| {
        let Some((rowid, src, r, file)) = c.query_row("SELECT rowid, src, ref, file FROM docs WHERE h=?1", [h], |x| Ok((x.get::<_, i64>(0)?, x.get::<_, String>(1)?, x.get::<_, String>(2)?, x.get::<_, String>(3)?))).optional()? else {
            return Ok(None);
        };
        let (title, workdir) = c.query_row("SELECT title, workdir FROM files WHERE path=?1", [&file], |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?))).optional()?.unwrap_or_default();
        let same = |sql: &str| -> rusqlite::Result<Vec<(i64, Piece)>> {
            let mut st = c.prepare(sql)?;
            let v = st.query_map(params![src, r, file, rowid, around], |x| Ok((x.get::<_, i64>(0)?, Piece { h: x.get(1)?, role: x.get(2)?, at: x.get(3)?, body: x.get(4)?, hit: false })))?.collect();
            v
        };
        let mut before = same("SELECT rowid, h, role, at, body FROM docs WHERE src=?1 AND ref=?2 AND file=?3 AND rowid<?4 ORDER BY rowid DESC LIMIT ?5")?;
        before.reverse();
        let mut mid = same("SELECT rowid, h, role, at, body FROM docs WHERE src=?1 AND ref=?2 AND file=?3 AND rowid=?4 LIMIT ?5 + 1")?;
        for m in &mut mid {
            m.1.hit = true;
        }
        let after = same("SELECT rowid, h, role, at, body FROM docs WHERE src=?1 AND ref=?2 AND file=?3 AND rowid>?4 ORDER BY rowid LIMIT ?5")?;
        let pieces = before.into_iter().chain(mid).chain(after).map(|x| x.1).collect();
        Ok(Some(Source { src, r, title, workdir, pieces }))
    })
    .flatten()
}

pub fn source_read(paths: &Paths, h: &str, around: usize) -> Option<Source> {
    source_read_in(paths, DEFAULT_SPACE, h, around)
}

/// 某个时刻以后的原始记录（整理拼包用）：`srcs` 这几类，`role` 只要这一种（空 = 都要），从旧到新，最多 `limit` 段
pub fn since_in(paths: &Paths, space: &str, srcs: &[&str], role: &str, at: i64, limit: usize) -> Vec<Hit> {
    if srcs.is_empty() {
        return vec![];
    }
    let filter = srcs.iter().map(|s| format!("'{}'", s.replace('\'', ""))).collect::<Vec<_>>().join(",");
    let files: HashMap<String, (String, String)> = with_in(paths, space, |c| {
        let mut st = c.prepare("SELECT path, title, workdir FROM files")?;
        let v = st.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, String>(2)?))))?.collect();
        v
    })
    .unwrap_or_default();
    with_in(paths, space, |c| {
        let sql = format!("SELECT body, src, ref, role, at, file, h FROM docs WHERE src IN ({filter}) AND at>?1 AND (?2='' OR role=?2) ORDER BY at, rowid LIMIT ?3");
        let mut st = c.prepare(&sql)?;
        let v = st
            .query_map(params![at, role, limit as i64], |r| {
                let file: String = r.get(5)?;
                let (title, workdir) = files.get(&file).cloned().unwrap_or_default();
                Ok(Hit { snippet: r.get(0)?, src: r.get(1)?, r: r.get(2)?, role: r.get(3)?, at: r.get(4)?, title, workdir, h: r.get(6)?, file })
            })?
            .collect();
        v
    })
    .unwrap_or_default()
}

pub fn since(paths: &Paths, srcs: &[&str], role: &str, at: i64, limit: usize) -> Vec<Hit> {
    since_in(paths, DEFAULT_SPACE, srcs, role, at, limit)
}

/// 助理自己的对话记录文件（导出用）
pub fn assistant_logs_in(paths: &Paths, space: &str) -> Vec<PathBuf> {
    with_in(paths, space, |c| {
        let mut st = c.prepare("SELECT path FROM files WHERE src='assistant'")?;
        let v = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>();
        v
    })
    .unwrap_or_default()
    .into_iter()
    .map(PathBuf::from)
    .collect()
}

pub fn assistant_logs(paths: &Paths) -> Vec<PathBuf> {
    assistant_logs_in(paths, DEFAULT_SPACE)
}

/// 某个文件改了（比如刚抹掉了一段）：下次更新时重收
pub fn touch_file_in(paths: &Paths, space: &str, file: &str) {
    with_in(paths, space, |c| c.execute("DELETE FROM files WHERE path=?1", [file]).map(|_| ()));
}

pub fn touch_file(paths: &Paths, file: &str) {
    touch_file_in(paths, DEFAULT_SPACE, file);
}

/// 导进来的记忆文件（记忆页列出来，可以挑了升级成助理自己的）
#[derive(Debug, Clone, Serialize)]
pub struct Imported {
    pub path: String,
    pub title: String,
    pub text: String,
}

pub fn imported(store: &crate::store::Store, paths: &Paths) -> Vec<Imported> {
    imported_files(store, paths)
        .into_iter()
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            Some(Imported { title: imported_title(&p), path: p.display().to_string(), text: clip(&text, 4000) })
        })
        .collect()
}

/// 索引现在收了多少（记忆页上显示）
pub fn stats_in(paths: &Paths, space: &str) -> serde_json::Value {
    with_in(paths, space, |c| {
        let docs: i64 = c.query_row("SELECT count(*) FROM docs", [], |r| r.get(0))?;
        let files: i64 = c.query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
        Ok(serde_json::json!({ "docs": docs, "files": files }))
    })
    .unwrap_or_default()
}

pub fn stats(paths: &Paths) -> serde_json::Value {
    stats_in(paths, DEFAULT_SPACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_prefers_evidence_over_a_distant_heading() {
        let text = format!("shop {} shop 回调签名用 RSA", "说明".repeat(300));
        let s = snippet(&text, &["shop".into(), "回调".into(), "rsa".into()]);
        assert!(s.contains("shop 回调签名用 RSA"));
        let text = format!("{}test", "İ".repeat(500));
        assert!(snippet(&text, &["test".into()]).ends_with("test"));
    }

    #[test]
    fn scattered_bigrams_do_not_displace_exact_matches() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths { home: d.path().to_path_buf(), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        with_in(&p, DEFAULT_SPACE, |c| {
            for at in 1..=60 {
                let body = if at <= 2 { "支付回调已验证".to_string() } else { "支付 付回 回调".to_string() };
                insert(c, &Doc { src: "codex", r: "test", role: "user", at, file: "", body })?;
            }
            Ok(())
        }).unwrap();
        let hits = search(&p, "支付回调", &["codex"], 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].at, 2);
        assert!(hits[0].snippet.contains("支付回调"));
        assert!(search(&p, "支付回调", &["claude"], 1).is_empty());
    }

    #[test]
    fn cjk_bigrams() {
        assert_eq!(toks("修支付回调 Bug-42"), ["修支", "支付", "付回", "回调", "bug", "42"]);
        assert_eq!(toks("好"), ["好"]);
    }

    #[test]
    fn index_memory_journal_and_logs() {
        use crate::assistant_memory as mem;
        let d = tempfile::tempdir().unwrap();
        let p = Paths { home: d.path().to_path_buf(), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        let store = crate::store::Store::open(&d.path().join("s.db")).unwrap();
        let page = "---\nname: shop\ndescription: 商城\nmetadata:\n  type: project\n---\n\n## 支付回调\n\nshop 支付回调签名用 RSA，回调地址 /api/pay/notify\n";
        mem::apply(&p, mem::Edit::Put { page: "projects/shop".into(), text: page.into() }, &mem::Actor::user(""), &[]).unwrap();
        mem::journal(&p, "派活 · 修支付回调 · 用户说回调没到");
        refresh(&p, &store);
        let hits = search(&p, "支付回调", &[], 10);
        assert!(hits.iter().any(|h| h.src == "memory" && h.r == "projects/shop"), "{hits:?}");
        assert!(hits.iter().any(|h| h.src == "journal" && h.at > 0));
        assert!(search(&p, "回调 RSA", &["memory"], 10).len() == 1);
        // 位置能展开
        let m = hits.iter().find(|h| h.src == "memory").unwrap();
        let s = source_read(&p, &m.h, 2).unwrap();
        assert!(s.pieces.iter().any(|x| x.hit && x.body.contains("RSA")));
        assert_eq!(since(&p, &["journal"], "", 0, 10).len(), 1);
        // 散在各处的两字组不算
        assert!(search(&p, "支付地址", &[], 10).is_empty());
        // 彻底忘掉：删掉，重收也不回来
        let j = hits.iter().find(|h| h.src == "journal").unwrap().h.clone();
        assert!(forget(&p, &j).is_some());
        refresh(&p, &store);
        assert!(search(&p, "支付回调", &["journal"], 10).is_empty());
        rebuild(&p, &store);
        assert!(search(&p, "支付回调", &["journal"], 10).is_empty(), "重建以后也不回来");
        assert!(!search(&p, "支付回调", &["memory"], 10).is_empty());
        // 页改了：下次搜就是新的
        mem::apply(&p, mem::Edit::Replace { page: "projects/shop".into(), old: "RSA".into(), new: "SM2".into() }, &mem::Actor::user(""), &[]).unwrap();
        assert!(search(&p, "SM2", &["memory"], 10).iter().any(|h| h.r == "projects/shop"));
        assert!(search(&p, "RSA", &["memory"], 10).is_empty());
    }

    #[test]
    fn multi_space_index_isolation_and_team_md() {
        use crate::assistant_memory as mem;
        let d = tempfile::tempdir().unwrap();
        let p = Paths { home: d.path().to_path_buf(), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        let store = crate::store::Store::open(&d.path().join("s.db")).unwrap();
        // 个人空间写私密内容
        let personal = "---\nname: secret\ndescription: 个人秘密\nmetadata:\n  type: user\n---\n\n私人笔记 ALPHA_PERSONAL_ONLY\n";
        mem::apply_in(&p, "ou_bob", mem::Edit::Put { page: "you/secret".into(), text: personal.into() }, &mem::Actor::user(""), &[]).unwrap();
        // 共享空间写 team.md 和项目页并确认
        let team = "---\nname: team\ndescription: 团队总览\n---\n\n发布流程 BETA_TEAM_SHARED\n";
        if let Some(pend) = mem::apply_in(&p, mem::SHARED_SPACE, mem::Edit::Put { page: "team".into(), text: team.into() }, &mem::Actor::user(""), &[]).unwrap().pending {
            mem::pending_confirm_in(&p, mem::SHARED_SPACE, &pend.id).unwrap();
        }
        refresh_in(&p, &store, "ou_bob");
        refresh_in(&p, &store, mem::SHARED_SPACE);
        // 共享空间能搜到 team.md，搜不到个人空间
        let shared_hits = search_in(&p, mem::SHARED_SPACE, "BETA_TEAM_SHARED", &["memory"], 10);
        assert!(shared_hits.iter().any(|h| h.r == "team"), "{shared_hits:?}");
        assert!(search_in(&p, mem::SHARED_SPACE, "ALPHA_PERSONAL_ONLY", &[], 10).is_empty());
        // 个人空间能搜到自己的，不混入共享空间索引
        let bob_hits = search_in(&p, "ou_bob", "ALPHA_PERSONAL_ONLY", &["memory"], 10);
        assert!(bob_hits.iter().any(|h| h.r == "you/secret"), "{bob_hits:?}");
        assert!(search_in(&p, "ou_bob", "BETA_TEAM_SHARED", &["memory"], 10).is_empty());
    }

    #[test]
    fn hybrid_search_aliases_relaxed_and_unicode_snippet() {
        use crate::assistant_memory as mem;
        let d = tempfile::tempdir().unwrap();
        let p = Paths { home: d.path().to_path_buf(), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        let page = "---\nname: pay-gateway\ndescription: 支付网关\nmetadata:\n  type: project\n  aliases: [收银台, pay_gw]\n  path: /srv/pay-gateway\n---\n\n## 签名\n\n使用 pay_notify_v2 验签\n";
        mem::apply(&p, mem::Edit::Put { page: "projects/pay-gateway".into(), text: page.into() }, &mem::Actor::user(""), &[]).unwrap();
        // 按别名、路径、下划线子词都能搜到
        assert!(search(&p, "收银台", &["memory"], 10).iter().any(|h| h.r == "projects/pay-gateway"));
        assert!(search(&p, "/srv/pay-gateway", &["memory"], 10).iter().any(|h| h.r == "projects/pay-gateway"));
        assert!(search(&p, "notify", &["memory"], 10).iter().any(|h| h.r == "projects/pay-gateway"));
        // 多词查询允许部分词缺失（3 词中命中 2 词）
        assert!(search(&p, "支付网关 验签 不存在的词", &["memory"], 10).iter().any(|h| h.r == "projects/pay-gateway"));
        // Unicode 大小写展开字符不 panic
        let s = snippet(&"İ".repeat(250), &["x".to_string()]);
        assert!(!s.is_empty());
    }
}

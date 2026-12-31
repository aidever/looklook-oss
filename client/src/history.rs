//! 以前的对话：读出这台电脑上 Claude Code、Codex、Antigravity 自己存的对话记录，会话页里列出来、接着聊。
//! 只读，不改它们的文件。
//!
//! - **Claude Code**：`<配置目录>/projects/<文件夹>/<会话号>.jsonl`。文件夹名是工作目录把非字母数字换成 `-`，
//!   会丢信息，工作目录以记录里的 `cwd` 为准。标题取 `custom-title`（/rename）> `ai-title` > `summary` > 第一句话。
//! - **Codex**：`$CODEX_HOME/sessions/年/月/日/rollout-*.jsonl`，第一行 `session_meta` 里有会话号和 `cwd`；
//!   标题在 `session_index.jsonl`（`thread_name`，同一个会话号以最后一行为准）。子代理、起名用的内部会话不列。
//!
//! **别处的程序起的对话**（[`Conv::origin`]）：`codex exec` / Codex SDK、Codex MCP、Claude Code 的 Codex 插件、
//! 别的程序直接连 app-server 开的（`originator` 不是 Codex 自己的客户端，也不是看看），以及 `claude -p` / Agent SDK
//! （看看对话模式自己起的除外）。这些不是你在聊的，默认不列；`others=true` 时也列出来并标上来源（以前的对话页折叠在最后）。
//!
//!   新版 Codex 会把旧的记录压成 `rollout-*.jsonl.zst`（原来的 `.jsonl` 删掉）：也列，读的时候整个解压。
//!
//! 每个文件只读开头和结尾：开头拿工作目录、分支、第一句话，结尾拿最新的标题、最后一句话。
//! 按 路径 + 修改时间 + 大小 缓存，再次打开只需要 stat。

pub mod index;

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 对话文件这么久之内还在变，就当作可能正开在别的终端里。
const LIVE_SECS: u64 = 120;
/// 列表只读每个文件开头和结尾这么多（第一次打开要扫几百个文件）；预览读结尾多一些
const HEAD_BYTES: u64 = 64 * 1024;
const TAIL_BYTES: u64 = 64 * 1024;
const PREVIEW_BYTES: u64 = 256 * 1024;
/// 列表里的文字最多多少个字符
const TEXT_MAX: usize = 160;
/// 预览里每条消息最多多少个字符
const PREVIEW_MAX: usize = 600;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Conv {
    #[serde(flatten)]
    pub source: index::Source,
    pub agent: &'static str,
    pub id: String,
    pub title: String,
    pub workdir: String,
    pub branch: Option<String>,
    /// 最后一句你说的话
    pub last: Option<String>,
    pub updated_at: String,
    #[serde(skip)]
    pub updated_ms: i64,
    /// 最近两分钟还在写，可能正在别处运行
    pub live: bool,
    /// 正在某个看看会话里（见 gateway 里的 `list_history`）
    pub instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    /// 对话开始的时间（记录里的第一条）
    pub started_at: Option<String>,
    /// 搜对话全文时命中的那一段
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Claude Code 的程序调用（`claude -p`、SDK）记下的：只列看看对话模式自己起的（见 [`mark_own`]）
    #[serde(skip)]
    pub sdk: bool,
    /// 别处的程序起的（见模块说明）：`codex_exec`、`codex_sdk`、`codex_mcp`、`claude_code`（Claude Code 的 Codex 插件）、
    /// `app:<程序名>`（别的程序连 app-server 开的）、`claude_p`（`claude -p`）、`claude_sdk`（Agent SDK）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub role: &'static str,
    pub text: String,
    #[serde(skip)]
    pub uuid: Option<String>,
    #[serde(skip)]
    pub message_id: Option<String>,
}

impl Message {
    pub(crate) fn localize(&mut self, text: &str, full: bool, bilingual: bool) {
        let native = clip_block(text, if full { FULL_MAX } else { PREVIEW_MAX });
        self.text = if bilingual && native != self.text { format!("{native}\n\n{}", self.text) } else { native };
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct Query {
    pub workdir: Option<String>,
    pub agent: Option<String>,
    pub q: Option<String>,
    pub limit: Option<usize>,
    /// 搜对话全文（`q` 不只匹配标题、你说的话和文件夹，还在整份记录里找）
    pub deep: Option<bool>,
    /// 只要这个时间（毫秒）之前有消息的：往后翻页
    pub before: Option<i64>,
    /// 也列别处的程序起的对话（[`Conv::origin`]），默认不列
    pub others: Option<bool>,
    /// 只能由本机配置提供。
    #[serde(skip)]
    pub switched: CodexSwitches,
    /// 要扫描的 Codex 目录（本机默认 + 各独立官方账号）；为空时按默认目录与启动时配置的账号目录扫。
    #[serde(skip)]
    pub codex_homes: Vec<PathBuf>,
    #[serde(skip)]
    pub accounts: Vec<(String, PathBuf)>,
}

#[derive(Debug, Default)]
pub struct CodexSwitches {
    pub previous: HashMap<String, String>,
    pub isolated: Vec<PathBuf>,
}

/// 能接着的工具
pub const AGENTS: [&str; 3] = ["claude", "codex", "agy"];

/// 会话号只允许字母、数字、`-`、`_`（要拼进命令行）。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[derive(Clone)]
struct Cached {
    mtime: SystemTime,
    size: u64,
    conv: Option<Conv>,
}

static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);

/// The display title belongs to the native Claude thread, even when it is
/// reopened in a different Looklook instance. Never expose it via read_session.
fn title_key(sid: &str) -> String {
    format!("translator.title.{sid}")
}

pub(crate) fn local_claude_title(store: &crate::store::Store, sid: &str) -> Option<String> {
    store.get(&title_key(sid)).ok().flatten()
}

pub(crate) fn set_claude_title(store: &crate::store::Store, sid: &str, title: &str, manual: bool) -> anyhow::Result<()> {
    let key = title_key(sid);
    if manual {
        store.set(&key, &title)?;
    } else if !store.set_if_absent(&key, &title)? {
        // A manual rename may finish while automatic naming reads the log.
        return Ok(());
    }
    store.history.changed();
    Ok(())
}

pub(crate) fn original_prompt(store: &crate::store::Store, sid: &str, uuid: &str) -> Option<String> {
    if uuid.is_empty() { return None; }
    store.with(|db| {
        db.prepare_cached("SELECT orig_text FROM translation_origins WHERE claude_sid=? AND msg_uuid=?")?
            .query_row([sid, uuid], |r| r.get(0))
    }).ok()
}

/// Apply on copies of the index, before filtering by search term. Neither
/// local titles nor recovered originals enter the shared raw snapshot.
fn native_history(store: &crate::store::Store, items: &mut [Conv], show_native: bool) {
    for c in items.iter_mut().filter(|c| c.agent == "claude") {
        if let Some(title) = local_claude_title(store, &c.id) {
            c.title = clip(&title, TEXT_MAX);
        }
        if show_native {
            if let Some(prompt) = c.source.last_uuid.as_deref().and_then(|uuid| original_prompt(store, &c.id, uuid)) {
                c.last = Some(clip(&prompt, TEXT_MAX));
            }
        }
    }
}

/// 看看对话模式（stream-json）起的 Claude Code 对话：记录里的 entrypoint 也是 `sdk-cli`，和别的程序调用分不开，
/// 由对话模式在绑定会话时记下（kv [`OWN_KEY`]，启动时读回来）
static OWN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
const OWN_KEY: &str = "history.own_sdk_convs";
/// 最多记这么多个（最早的先丢）
const OWN_MAX: usize = 5000;

/// 启动时读回记下的
pub fn load_own(store: &crate::store::Store) {
    let v: Vec<String> = store.get(OWN_KEY).ok().flatten().unwrap_or_default();
    *OWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.into_iter().collect());
    let v: Vec<String> = store.get(HIDDEN_KEY).ok().flatten().unwrap_or_default();
    *HIDDEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.into_iter().collect());
}

/// 看看自己开来用的、不该列在历史里的对话（agy 的旁聊会话：agy 没有临时会话，会照样记进它的对话列表）
static HIDDEN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
const HIDDEN_KEY: &str = "history.hidden_convs";
const HIDDEN_MAX: usize = 2000;

/// 记下一段不列出来的对话
pub fn hide(store: &crate::store::Store, id: &str) {
    if !HIDDEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(id.to_string()) {
        return;
    }
    let mut v: Vec<String> = store.get(HIDDEN_KEY).ok().flatten().unwrap_or_default();
    v.push(id.to_string());
    if v.len() > HIDDEN_MAX {
        v.drain(..v.len() - HIDDEN_MAX);
    }
    if let Err(e) = store.set(HIDDEN_KEY, &v) {
        tracing::debug!(error = %e, "没记下不列出的对话");
    }
}

fn is_hidden(id: &str) -> bool {
    HIDDEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.contains(id))
}

/// 记下一段对话模式自己起的对话（历史里列出来、会话名取它的标题）
pub fn mark_own(store: &crate::store::Store, id: &str) {
    {
        let mut g = OWN.lock().unwrap_or_else(|e| e.into_inner());
        if !g.get_or_insert_with(Default::default).insert(id.to_string()) {
            return;
        }
    }
    let mut v: Vec<String> = store.get(OWN_KEY).ok().flatten().unwrap_or_default();
    if !v.iter().any(|x| x == id) {
        v.push(id.to_string());
        if v.len() > OWN_MAX {
            v.drain(..v.len() - OWN_MAX);
        }
        if let Err(e) = store.set(OWN_KEY, &v) {
            tracing::debug!(error = %e, "没记下对话模式的对话");
        }
    }
}

fn is_own(id: &str) -> bool {
    OWN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.contains(id))
}

fn env_dir(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn claude_dir() -> PathBuf {
    env_dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home().join(".claude")).join("projects")
}

/// 独立官方 Codex 账号目录（`<数据目录>/codex-accounts`），由启动时设置。
static CODEX_ACCOUNTS_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg_attr(test, allow(dead_code))]
pub fn set_codex_accounts_dir(dir: PathBuf) {
    *CODEX_ACCOUNTS_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
}

fn codex_dir() -> PathBuf {
    crate::agents::codex_home()
}

// 共用默认目录的接口由 session_meta 区分，独立目录始终归对应账号。
fn codex_profile(account: &str, provider: Option<&str>) -> String {
    if account != crate::codex_profiles::OFFICIAL {
        return account.to_owned();
    }
    provider.and_then(|p| p.strip_prefix(crate::codex_profiles::PROVIDER_PREFIX))
        .filter(|id| valid_id(id)).unwrap_or(account).to_owned()
}

fn collect_codex_homes(accounts_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut homes = vec![codex_dir()];
    if let Some(dir) = accounts_dir {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut extra: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            extra.sort();
            for p in extra {
                if !homes.iter().any(|h| h == &p) {
                    homes.push(p);
                }
            }
        }
    }
    homes
}

/// 本机默认 Codex 目录加上 `<data_home>/codex-accounts/*` 下所有独立账号目录（含已移除但保留历史文件的账号）。
pub fn codex_homes_for(data_home: &Path) -> Vec<PathBuf> {
    collect_codex_homes(Some(&data_home.join("codex-accounts")))
}

fn all_codex_homes() -> Vec<PathBuf> {
    let dir = CODEX_ACCOUNTS_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    collect_codex_homes(dir.as_deref())
}

/// 列出对话：最近有消息的排前面。
pub async fn list(q: Query) -> Vec<Conv> {
    tokio::task::spawn_blocking(move || {
        let mut out = list_blocking(&q);
        out.truncate(q.limit.unwrap_or(50).clamp(1, 500));
        out
    })
    .await
    .unwrap_or_default()
}

/// 一个文件夹里的对话：各工具多少个、最近的几个。
#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub workdir: String,
    /// 工具 → 对话数
    pub counts: HashMap<&'static str, usize>,
    pub total: usize,
    pub updated_at: String,
    /// 最近的 `per` 个（从新到旧）
    pub items: Vec<Conv>,
}

/// 所有对话按文件夹分组（新到旧），`keep` 决定哪些对话算进来（比如去掉隐藏的），每组留最近 `per` 个。
pub async fn folders(per: usize, keep: impl Fn(&Conv) -> bool + Send + 'static) -> Vec<Folder> {
    folders_with_switches(per, CodexSwitches::default(), keep).await
}

pub async fn folders_with_switches(per: usize, switched: CodexSwitches, keep: impl Fn(&Conv) -> bool + Send + 'static) -> Vec<Folder> {
    folders_with_codex(per, switched, vec![], keep).await
}

pub async fn folders_with_codex(per: usize, switched: CodexSwitches, codex_homes: Vec<PathBuf>, keep: impl Fn(&Conv) -> bool + Send + 'static) -> Vec<Folder> {
    let q = Query { switched, codex_homes, ..Default::default() };
    tokio::task::spawn_blocking(move || group_folders(list_blocking(&q).into_iter().filter(keep), per)).await.unwrap_or_default()
}
/// 已经按时间从新到旧排好的对话按文件夹分组；组的顺序是各组最新那个的先后。
pub fn group_folders(convs: impl Iterator<Item = Conv>, per: usize) -> Vec<Folder> {
    let mut out: Vec<Folder> = vec![];
    let mut at: HashMap<String, usize> = HashMap::new();
    for c in convs {
        let key = dir_key(&c.workdir);
        if key.is_empty() {
            continue;
        }
        let i = *at.entry(key).or_insert_with(|| {
            out.push(Folder { workdir: c.workdir.clone(), counts: HashMap::new(), total: 0, updated_at: c.updated_at.clone(), items: vec![] });
            out.len() - 1
        });
        let f = &mut out[i];
        *f.counts.entry(c.agent).or_default() += 1;
        f.total += 1;
        if f.items.len() < per {
            f.items.push(c);
        }
    }
    out
}

/// 全部符合条件的对话，从新到旧（不截断）。
fn list_blocking(q: &Query) -> Vec<Conv> {
    let want = |a: &str| q.agent.as_deref().is_none_or(|w| w == a);
    let workdir = q.workdir.as_deref().map(str::trim).filter(|w| !w.is_empty());
    let mut files: Vec<(&'static str, PathBuf, std::fs::Metadata)> = vec![];
    if want("claude") {
        files.extend(claude_files(workdir).into_iter().map(|(p, m)| ("claude", p, m)));
    }
    let mut titles_by_dir: HashMap<PathBuf, (String, HashMap<String, String>)> = HashMap::new();
    let mut flat_titles: HashMap<String, String> = HashMap::new();
    if want("codex") {
        let mut seen_paths = std::collections::HashSet::new();
        let mut roots: Vec<(String, PathBuf)> = Vec::new();
        if !q.accounts.is_empty() {
            roots.push((crate::codex_profiles::OFFICIAL.to_owned(), codex_dir()));
            roots.extend(q.accounts.iter().cloned());
        } else {
            let codex_homes = if q.codex_homes.is_empty() { all_codex_homes() } else { q.codex_homes.clone() };
            for home in codex_homes {
                let account = home
                    .parent()
                    .and_then(|p| p.file_name())
                    .filter(|n| *n == "codex-accounts")
                    .and_then(|_| home.file_name())
                    .and_then(|n| n.to_str())
                    .filter(|s| valid_id(s))
                    .map(str::to_owned)
                    .unwrap_or_else(|| crate::codex_profiles::OFFICIAL.to_owned());
                roots.push((account, home));
            }
        }
        for (account, root) in roots {
            for (p, m) in codex_files_in_dir(&root) {
                if seen_paths.insert(p.clone()) {
                    files.push(("codex", p, m));
                }
            }
            let names = codex_titles_in_dir(&root);
            for (k, v) in &names {
                flat_titles.insert(k.clone(), v.clone());
            }
            titles_by_dir.insert(root.join("sessions"), (account, names));
        }
        // 独立账号的当前分支若不在常规扫描目录里，停掉会话后也要能从历史重新打开。
        for path in &q.switched.isolated {
            if seen_paths.insert(path.clone()) {
                if let Ok(meta) = path.metadata() {
                    files.push(("codex", path.clone(), meta));
                }
            }
        }
    }
    let now = SystemTime::now();
    let mut out = vec![];
    let text = q.q.as_deref().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let deep = text.as_deref().filter(|_| q.deep == Some(true));
    // 解析与全文检索不持全局 CACHE 锁，避免慢磁盘或大文件搜索阻塞其他 /api/history 请求
    for (agent, path, meta) in files {
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        let size = meta.len();
        let hit = {
            let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            let cache = guard.get_or_insert_with(HashMap::new);
            cache.get(&path).filter(|c| c.mtime == mtime && c.size == size).cloned()
        };
        let mut conv = match hit {
            Some(c) => c.conv,
            None => {
                let conv = match agent {
                    "claude" => parse_claude(&path),
                    _ => parse_codex(&path),
                };
                let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
                let cache = guard.get_or_insert_with(HashMap::new);
                cache.insert(path.clone(), Cached { mtime, size, conv: conv.clone() });
                conv
            }
        };
        if let Some(c) = conv.as_mut() {
            if agent == "codex" && q.switched.previous.contains_key(&c.id) {
                continue;
            }
            // 程序调用的 Claude Code（`claude -p`、SDK）：看看对话模式自己起的照常列
            if c.sdk && is_own(&c.id) {
                c.origin = None;
            }
            if c.origin.is_some() && q.others != Some(true) {
                continue;
            }
            c.live = now.duration_since(mtime).map_or(true, |d| d < Duration::from_secs(LIVE_SECS));
            c.source.path = Some(path.clone());
            c.source.bytes = size;
            if agent == "codex" {
                if let Some((account, names)) = path.ancestors().find_map(|dir| titles_by_dir.get(dir)) {
                    c.source.profile_id = Some(codex_profile(account, c.source.provider.as_deref()));
                    if let Some(t) = names.get(&c.id) {
                        c.title = t.clone();
                    }
                } else if let Some(t) = flat_titles.get(&c.id) {
                    c.title = t.clone();
                }
            }
            let mut c = c.clone();
            if let Some(w) = deep {
                match find_in_file(&path, w) {
                    Some(snip) => c.snippet = Some(snip),
                    None if !matches_text(&c, w) => continue,
                    None => {}
                }
            }
            out.push(c);
        }
    }
    // 文件没了的记录不再留着
    {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = guard.as_mut() {
            if cache.len() > 4096 {
                cache.retain(|p, _| p.exists());
            }
        }
    }
    if want("agy") {
        out.extend(agy_apply_deep(agy_list(), workdir, deep, agy_transcript).into_iter().filter(|c| !is_hidden(&c.id)));
    }
    if let Some(w) = workdir {
        out.retain(|c| same_dir(&c.workdir, w));
    }
    if let Some(text) = &text {
        out.retain(|c| c.snippet.is_some() || matches_text(c, text));
    }
    if let Some(b) = q.before {
        out.retain(|c| c.updated_ms < b);
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.updated_ms));
    if q.accounts.is_empty() {
        let mut seen_codex = std::collections::HashSet::new();
        out.retain(|c| c.agent != "codex" || seen_codex.insert(c.id.clone()));
    }
    out
}

/// 标题、你最后说的话、文件夹、分支里有没有这段文字（已转成小写）。
fn matches_text(c: &Conv, text: &str) -> bool {
    [Some(c.title.as_str()), c.last.as_deref(), Some(c.workdir.as_str()), c.branch.as_deref()].into_iter().flatten().any(|s| s.to_lowercase().contains(text))
}

/// 搜对话全文：整份记录（最多读 32 MB）里找这段文字，返回命中处前后的一段（去掉 JSON 的转义）。
fn find_in_file(path: &Path, text: &str) -> Option<String> {
    const MAX: u64 = 32 << 20;
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX {
        return None;
    }
    let raw = String::from_utf8(read_log(path)?).ok()?;
    if raw.len() as u64 > MAX {
        return None;
    }
    let lower = raw.to_lowercase();
    // 转成小写后长度可能变（少数字符），按字符位置对回原文
    let at = lower.find(text)?;
    let start_c = lower[..at].chars().count();
    let len_c = text.chars().count();
    let from = start_c.saturating_sub(50);
    let take_n = len_c + 120;
    // 流式切片取命中前后上下文，避免为 32 MB 文件分配 ~128 MB 的 Vec<char>
    let mut iter = raw.chars().skip(from);
    let mut s: String = iter.by_ref().take(take_n).collect();
    let has_more = iter.next().is_some();
    s = s.replace("\\n", " ").replace("\\\"", "\"").replace("\\t", " ");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!("{}{}{}", if from > 0 { "…" } else { "" }, s, if has_more { "…" } else { "" }))
}

/// 两个目录是不是同一个：去掉末尾的分隔符；Windows 上不分大小写、`/` 和 `\` 一样。
pub fn same_dir(a: &str, b: &str) -> bool {
    let (a, b) = (dir_key(a), dir_key(b));
    !a.is_empty() && a == b
}

/// 比较目录用的形式（见 [`same_dir`]）。
pub fn dir_key(s: &str) -> String {
    let s = if cfg!(windows) { s.replace('/', "\\").to_lowercase() } else { s.to_string() };
    s.trim_end_matches(['/', '\\']).to_string()
}

/// Claude Code 存对话的文件夹名：工作目录里不是字母数字的都换成 `-`。
fn claude_slug(workdir: &str) -> String {
    workdir.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn jsonl_in(dir: &Path) -> Vec<(PathBuf, std::fs::Metadata)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.path(), e.metadata().ok().filter(|m| m.is_file())?)))
        .collect()
}

/// 指定了工作目录时只看对应的文件夹（名字太长被 Claude Code 截断后加了后缀的，按前 200 个字符找）。
fn claude_files(workdir: Option<&str>) -> Vec<(PathBuf, std::fs::Metadata)> {
    let root = claude_dir();
    let Ok(rd) = std::fs::read_dir(&root) else { return vec![] };
    let slug = workdir.map(claude_slug);
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let Some(slug) = &slug else { return true };
            let name = e.file_name().to_string_lossy().to_lowercase();
            let slug = slug.to_lowercase();
            name == slug || (name.len() > 200 && name.get(..200).is_some_and(|n| slug.get(..200) == Some(n)))
        })
        .flat_map(|e| jsonl_in(&e.path()))
        .collect()
}

/// Codex：年 / 月 / 日 三层目录（扫描单个 CODEX_HOME）。
fn codex_files_in_dir(root: &Path) -> Vec<(PathBuf, std::fs::Metadata)> {
    let mut out = vec![];
    let mut stack = vec![(root.join("sessions"), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if depth < 3 && e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push((p, depth + 1));
            } else if is_rollout(&p) {
                // 压到一半时 `.jsonl` 和 `.jsonl.zst` 同时在：用没压的
                if is_zst(&p) && p.with_extension("").is_file() {
                    continue;
                }
                if let Ok(m) = e.metadata() {
                    out.push((p, m));
                }
            }
        }
    }
    out
}

/// Codex：年 / 月 / 日 三层目录（扫描所有给定的 CODEX_HOME）。
fn codex_files_in(homes: &[PathBuf]) -> Vec<(PathBuf, std::fs::Metadata)> {
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    for home in homes {
        for (p, m) in codex_files_in_dir(home) {
            if seen.insert(p.clone()) {
                out.push((p, m));
            }
        }
    }
    out
}

/// `rollout-*.jsonl` 或压缩过的 `rollout-*.jsonl.zst`
fn is_rollout(p: &Path) -> bool {
    p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n.starts_with("rollout-") && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
    })
}

fn is_zst(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "zst")
}

/// 去掉 `.zst` 后的文件名（会话号在 `.jsonl` 前）
fn plain_name(p: &Path) -> String {
    let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    n.strip_suffix(".zst").map(String::from).unwrap_or(n)
}

/// 整个读出一份记录（`.zst` 的解压）。解压失败（比如正压到一半）返回 None
pub fn read_log(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if !is_zst(path) {
        return Some(bytes);
    }
    let mut out = Vec::new();
    let mut dec = ruzstd::decoding::StreamingDecoder::new(bytes.as_slice()).ok()?;
    dec.read_to_end(&mut out).ok()?;
    Some(out)
}

/// Codex 对话 `thread` 的记录文件（可能是压缩过的 `.jsonl.zst`：Codex 接着聊时自己会解压）
pub fn codex_rollout(root: &Path, thread: &str) -> Option<PathBuf> {
    if thread.is_empty() {
        return None;
    }
    let tail = format!("-{thread}.jsonl");
    codex_files_in_dir(root).into_iter().map(|(p, _)| p).find(|p| plain_name(p).ends_with(&tail))
}

/// Codex 对话 `thread` 的记录文件（扫描多个 CODEX_HOME）
pub fn codex_rollout_in(homes: &[PathBuf], thread: &str) -> Option<PathBuf> {
    if thread.is_empty() {
        return None;
    }
    let tail = format!("-{thread}.jsonl");
    codex_files_in(homes).into_iter().map(|(p, _)| p).find(|p| plain_name(p).ends_with(&tail))
}

/// 识别一份 Codex 记录文件所属的独立账号 ID（若在 `<data_home>/codex-accounts/<id>/...` 下）
/// 以及 `session_meta.payload.model_provider`。
pub fn codex_rollout_origin(path: &Path, data_home: &Path) -> (Option<String>, Option<String>) {
    let accounts_root = data_home.join("codex-accounts");
    let isolated_id = path
        .strip_prefix(&accounts_root)
        .ok()
        .and_then(|rel| rel.components().next())
        .and_then(|c| c.as_os_str().to_str())
        .filter(|s| valid_id(s))
        .map(String::from);
    let mut head = head_lines(path, HEAD_BYTES * 2, &["\"session_meta\""]);
    if head.first().is_none_or(|v| v["type"] != "session_meta") {
        head = head_lines(path, HEAD_BYTES * 8, &["\"session_meta\""]);
    }
    let provider = head
        .first()
        .filter(|v| v["type"] == "session_meta")
        .and_then(|v| v["payload"]["model_provider"].as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
    (isolated_id, provider)
}

pub fn codex_titles() -> HashMap<String, String> {
    codex_titles_in(&all_codex_homes())
}

fn codex_titles_in_dir(root: &Path) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let Ok(text) = std::fs::read_to_string(root.join("session_index.jsonl")) else { return m };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let (Some(id), Some(name)) = (v["id"].as_str(), v["thread_name"].as_str()) {
            let name = clip(name, TEXT_MAX);
            if !name.is_empty() {
                m.insert(id.to_string(), name);
            }
        }
    }
    m
}

fn codex_titles_in(homes: &[PathBuf]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for home in homes {
        m.extend(codex_titles_in_dir(home));
    }
    m
}

// ---------------- 读文件的开头和结尾 ----------------

/// 只解析含有这些片段之一的行：助手回答、请求记录这些大行用不上，跳过能省下大部分时间。
type Want<'a> = &'a [&'a str];

fn wanted(line: &[u8], want: Want) -> bool {
    want.iter().any(|w| memchr::memmem::find(line, w.as_bytes()).is_some())
}

/// 文件开头若干字节里的完整行。
fn head_lines(path: &Path, max: u64, want: Want) -> Vec<Value> {
    let mut buf = vec![];
    if is_zst(path) {
        buf = read_log(path).unwrap_or_default();
        buf.truncate(max as usize);
    } else {
        let Ok(mut f) = File::open(path) else { return vec![] };
        let _ = (&mut f).take(max).read_to_end(&mut buf);
    }
    let complete = buf.len() as u64 == max;
    let mut lines: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
    if complete {
        lines.pop();
    }
    lines.into_iter().filter(|l| wanted(l, want)).filter_map(|l| serde_json::from_slice(l).ok()).collect()
}

/// 文件结尾若干字节里的完整行（丢掉第一段不完整的）。
fn tail_lines(path: &Path, max: u64, want: Want) -> Vec<Value> {
    tail_before(path, max, want, u64::MAX)
}

fn tail_before(path: &Path, max: u64, want: Want, end: u64) -> Vec<Value> {
    let mut buf = vec![];
    let start = if is_zst(path) {
        let Some(all) = read_log(path) else { return vec![] };
        let end = (all.len() as u64).min(end) as usize;
        let start = end.saturating_sub(max as usize);
        buf = all[start..end].to_vec();
        start
    } else {
        let Ok(mut f) = File::open(path) else { return vec![] };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0).min(end);
        let start = len.saturating_sub(max);
        if f.seek(SeekFrom::Start(start)).is_err() {
            return vec![];
        }
        let _ = f.take(len - start).read_to_end(&mut buf);
        start as usize
    };
    let mut lines: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    lines.into_iter().filter(|l| wanted(l, want)).filter_map(|l| serde_json::from_slice(l).ok()).collect()
}

/// 一行文字：合并空白，太长截断。
fn clip(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

/// 保留换行的截断（预览用）。
fn clip_block(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

/// 工具自己塞进来的“用户消息”（命令、提醒、环境说明），不算你说的话。
fn is_injected(text: &str) -> bool {
    let t = text.trim_start();
    t.is_empty() || t.starts_with('<') || t.starts_with("# AGENTS.md instructions") || t.starts_with("Caveat:")
}

/// Claude Code 列表要用的行：你说的话（带 cwd、分支）和标题
const CLAUDE_LIST: Want = &["\"type\":\"user\"", "-title\"", "\"type\":\"summary\"", "\"type\":\"last-prompt\""];
const CLAUDE_MSGS: Want = &["\"type\":\"user\"", "\"type\":\"assistant\""];
const CODEX_LIST: Want = &["\"type\":\"session_meta\"", "\"role\":\"user\""];
const CODEX_MSGS: Want = &["\"role\":\"user\"", "\"role\":\"assistant\""];

// ---------------- Claude Code ----------------

/// 一条记录里的消息：你说的话或 Claude 的回答（只要文字，工具调用、工具结果不算）。
fn claude_msg(v: &Value) -> Option<(&'static str, String)> {
    let role = match v["type"].as_str()? {
        "user" => "user",
        "assistant" => "assistant",
        _ => return None,
    };
    if v["isMeta"].as_bool() == Some(true) || v["isSidechain"].as_bool() == Some(true) || v["isCompactSummary"].as_bool() == Some(true) {
        return None;
    }
    let content = &v["message"]["content"];
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().filter(|i| i["type"] == "text").filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    if text.trim().is_empty() || (role == "user" && is_injected(&text)) {
        return None;
    }
    Some((role, text))
}

fn parse_claude(path: &Path) -> Option<Conv> {
    let id = path.file_stem()?.to_str()?.to_string();
    if !valid_id(&id) {
        return None;
    }
    let head = head_lines(path, HEAD_BYTES, CLAUDE_LIST);
    let tail = tail_lines(path, TAIL_BYTES, CLAUDE_LIST);
    // 程序调用（`claude -p`、SDK）的对话不是你聊的，不列（看看对话模式自己起的除外，列表时再看，见 mark_own）
    let entry = head.iter().chain(tail.iter()).find_map(|v| v["entrypoint"].as_str());
    let sdk = entry.is_some_and(|e| e.starts_with("sdk"));
    let origin = sdk.then(|| if entry == Some("sdk-cli") { "claude_p" } else { "claude_sdk" }.to_string());
    let all = || head.iter().chain(tail.iter());
    let workdir = all().find_map(|v| v["cwd"].as_str())?.to_string();
    let first = head.iter().filter_map(claude_msg).find(|(r, _)| *r == "user").map(|(_, t)| t);
    let last_user = tail.iter().rev().find_map(|v| {
        let (role, text) = claude_msg(v)?;
        (role == "user").then(|| (v["uuid"].as_str().map(str::to_owned), text))
    });
    let (last_uuid, last) = last_user.map(|(uuid, text)| (uuid, Some(text))).unwrap_or_default();
    let last = last.or_else(|| tail.iter().rev().find_map(|v| (v["type"] == "last-prompt").then(|| v["lastPrompt"].as_str()).flatten().map(String::from)));
    let title_of = |kind: &str, key: &str| tail.iter().rev().chain(head.iter().rev()).find_map(|v| (v["type"] == kind).then(|| v[key].as_str()).flatten().map(String::from));
    let title = title_of("custom-title", "customTitle").or_else(|| title_of("ai-title", "aiTitle")).or_else(|| title_of("summary", "summary")).or_else(|| first.clone()).or_else(|| last.clone())?;
    let branch = tail.iter().rev().chain(head.iter()).find_map(|v| v["gitBranch"].as_str()).filter(|b| !b.is_empty() && *b != "HEAD").map(String::from);
    let updated_ms = mtime_ms(path)?;
    Some(Conv {
        source: index::Source { last_uuid, ..Default::default() },
        agent: "claude",
        id,
        title: clip(&title, TEXT_MAX),
        workdir,
        branch,
        last: last.map(|t| clip(&t, TEXT_MAX)),
        updated_at: crate::util::fmt_ms(updated_ms),
        updated_ms,
        live: false,
        instance_id: None,
        archived_at: None,
        started_at: head.iter().find_map(|v| v["timestamp"].as_str()).map(String::from),
        snippet: None,
        sdk,
        origin,
    })
}

// ---------------- Codex ----------------

fn codex_msg(v: &Value) -> Option<(&'static str, String)> {
    let p = &v["payload"];
    match (v["type"].as_str()?, p["type"].as_str()?) {
        ("response_item", "message") => {
            let role = match p["role"].as_str()? {
                "user" => "user",
                "assistant" => "assistant",
                _ => return None,
            };
            let text = p["content"].as_array()?.iter().filter(|c| matches!(c["type"].as_str(), Some("input_text" | "output_text"))).filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
            (!text.trim().is_empty() && !(role == "user" && is_injected(&text))).then_some((role, text))
        }
        _ => None,
    }
}

fn parse_codex(path: &Path) -> Option<Conv> {
    // 第一行 session_meta 带着整份系统提示，可能有几十 KB；不完整时多读一些
    let mut head = head_lines(path, HEAD_BYTES * 2, CODEX_LIST);
    if head.first().is_none_or(|v| v["type"] != "session_meta") {
        head = head_lines(path, HEAD_BYTES * 8, CODEX_LIST);
    }
    let meta = head.first().filter(|v| v["type"] == "session_meta")?;
    let p = &meta["payload"];
    // 子代理（source 是对象）、Codex 自己内部用的（`thread_source` 不是 user）不列：子代理在主对话里看
    let source = p["source"].as_str()?;
    if p["thread_source"].as_str().is_some_and(|s| s != "user") {
        return None;
    }
    let origin = codex_origin(source, p["originator"].as_str());
    let id = p["id"].as_str().or_else(|| p["session_id"].as_str())?.to_string();
    if !valid_id(&id) {
        return None;
    }
    let workdir = p["cwd"].as_str()?.to_string();
    let tail = tail_lines(path, TAIL_BYTES, CODEX_LIST);
    let first = head.iter().filter_map(codex_msg).find(|(r, _)| *r == "user").map(|(_, t)| t);
    let last = tail.iter().rev().filter_map(codex_msg).find(|(r, _)| *r == "user").map(|(_, t)| t).or_else(|| first.clone());
    // 系统指令或图片可能把首条消息挤出开头，长任务的结尾也可能全是工具输出。
    // 只有两端都找不到用户消息时才扩大读取范围。
    let title = first.or_else(|| last.clone()).or_else(|| {
        if path.metadata().ok()?.len() <= HEAD_BYTES * 2 {
            return None;
        }
        head_lines(path, 4 * 1024 * 1024, CODEX_LIST).iter().filter_map(codex_msg).find(|(r, _)| *r == "user").map(|(_, t)| t)
    }).or_else(|| {
        // 刚切换的分页分支还没有自己的消息，只从父记录已继承的范围取标题。
        p["history_base"].as_object()?;
        crate::chat::codex_rollout::lineage(path).into_iter().find_map(|(parent, limit)| {
            head_lines(&parent, limit?.min(HEAD_BYTES * 8), CODEX_LIST).iter().filter_map(codex_msg).find(|(r, _)| *r == "user").map(|(_, t)| t)
        })
    })?;
    let branch = p["git"]["branch"].as_str().filter(|b| !b.is_empty()).map(String::from);
    let updated_ms = mtime_ms(path)?;
    Some(Conv {
        source: index::Source { provider: p["model_provider"].as_str().map(String::from), ..Default::default() },
        agent: "codex",
        id,
        title: clip(&title, TEXT_MAX),
        workdir,
        branch,
        last: last.map(|t| clip(&t, TEXT_MAX)),
        updated_at: crate::util::fmt_ms(updated_ms),
        updated_ms,
        live: false,
        instance_id: None,
        archived_at: None,
        started_at: p["timestamp"].as_str().or_else(|| meta["timestamp"].as_str()).map(String::from),
        snippet: None,
        sdk: false,
        origin,
    })
}

/// Codex 会话是哪里起的（[`Conv::origin`]）：你自己用的客户端（TUI、VS Code 插件、Codex 桌面版，`originator` 都以 codex 开头）
/// 和看看返回 None。`source` 是 `exec`（`codex exec`、Codex SDK）、`mcp`（`codex mcp-server`），或者别的程序连 app-server 开的。
fn codex_origin(source: &str, originator: Option<&str>) -> Option<String> {
    let o = originator.map(str::trim).unwrap_or("");
    let lower = o.to_lowercase();
    match source {
        "exec" if lower.starts_with("codex_sdk") => Some("codex_sdk".into()),
        "exec" => Some("codex_exec".into()),
        "mcp" => Some("codex_mcp".into()),
        _ if o.is_empty() || lower.starts_with("codex") || o == "looklook" => None,
        _ if lower == "claude code" || lower.starts_with("claude_code") || lower.starts_with("claude-code") => Some("claude_code".into()),
        _ => Some(format!("app:{}", clip(o, 40))),
    }
}

fn mtime_ms(path: &Path) -> Option<i64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
}

// ---------------- Antigravity（agy） ----------------
//
// `~/.gemini/antigravity-cli/conversation_summaries.db`（agy 自己的 SQLite，只读打开）：标题、第一句话、目录、时间。
// 子代理开的对话（`parent_conversation_id` 不空、`nesting_depth` 大于 0）不列。预览读
// `brain/<对话>/.system_generated/logs/transcript.jsonl`（一行一步：`USER_INPUT`、`PLANNER_RESPONSE`……）。

fn agy_dir() -> PathBuf {
    crate::agents::agy_data_dir()
}

fn agy_transcript(id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| agy_dir().join("brain").join(id).join(".system_generated").join("logs").join("transcript.jsonl"))
}

/// agy 记的时间：`2026-11-20 03:17:40.049030297+00:00`（UTC）或 RFC3339 → 毫秒
fn agy_time_ms(t: &str) -> Option<i64> {
    if let Some(ms) = crate::util::parse_time_ms(t) {
        return (ms > 0).then_some(ms);
    }
    let fmt = time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]:[second]");
    let dt = time::PrimitiveDateTime::parse(t.get(..19)?, &fmt).ok()?;
    let ms = dt.assume_utc().unix_timestamp() * 1000;
    // 年份是 0001 的是“没有”
    (ms > 0).then_some(ms)
}

/// `workspace_uris`：`["file:///root/proj"]` → 第一个目录
fn agy_workdir(uris: &str) -> Option<String> {
    let v: Vec<String> = serde_json::from_str(uris).ok()?;
    let u = v.into_iter().next()?;
    let path = u.strip_prefix("file://")?;
    Some(percent_decode(path))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// agy 每个对话（包括子代理开的）的 (标题, 目录, 上一级对话)：用量统计按项目、按会话归类用
pub fn agy_meta() -> HashMap<String, (String, Option<String>, Option<String>)> {
    let db = agy_dir().join("conversation_summaries.db");
    if !db.is_file() {
        return HashMap::new();
    }
    agy_meta_in(&db).unwrap_or_default()
}

fn agy_meta_in(db: &Path) -> Option<HashMap<String, (String, Option<String>, Option<String>)>> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    let mut stmt = conn.prepare("SELECT conversation_id, title, workspace_uris, parent_conversation_id FROM conversation_summaries").ok()?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).ok()?;
    Some(
        rows.flatten()
            .filter(|(id, ..)| valid_id(id))
            .map(|(id, title, uris, parent)| (id, (clip(title.trim(), TEXT_MAX), agy_workdir(&uris), Some(parent).filter(|p| valid_id(p)))))
            .collect(),
    )
}

fn agy_meta_one(db: &Path, id: &str) -> Option<(String, Option<String>, Option<String>)> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    let mut stmt = conn.prepare("SELECT title, workspace_uris, parent_conversation_id FROM conversation_summaries WHERE conversation_id = ?1").ok()?;
    let (title, uris, parent): (String, String, String) = stmt.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
    Some((clip(title.trim(), TEXT_MAX), agy_workdir(&uris), Some(parent).filter(|p| valid_id(p))))
}

/// 只读取已由 agy 元数据确认属于父会话的子代理。日志中的思考、系统消息和原始参数不下发。
pub(crate) fn agy_child_steps(root: &Path, parent: &str, child: &str) -> Result<(Vec<Value>, bool), &'static str> {
    use rusqlite::{Connection, Error, ErrorCode, OpenFlags, OptionalExtension};
    let io_error = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => "denied",
        std::io::ErrorKind::NotFound => "missing",
        _ => "unavailable",
    };
    let db_error = |error: Error| match error.sqlite_error_code() {
        Some(ErrorCode::PermissionDenied | ErrorCode::AuthorizationForStatementDenied) => "denied",
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::CannotOpen) => "missing",
        _ => "unsupported",
    };
    if !valid_id(child) || child == parent {
        return Err("unavailable");
    }
    let db_path = root.join("conversation_summaries.db");
    std::fs::metadata(&db_path).map_err(io_error)?;
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(db_error)?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    let owner: Option<String> = conn.query_row(
        "SELECT parent_conversation_id FROM conversation_summaries WHERE conversation_id = ?1",
        [child], |r| r.get(0),
    ).optional().map_err(db_error)?;
    match owner.as_deref() {
        Some(owner) if owner == parent => {}
        Some(_) => return Err("unavailable"),
        None => return Err("missing"),
    }
    let done = conn.query_row("SELECT status FROM conversation_summaries WHERE conversation_id = ?1", [child], |r| r.get::<_, String>(0))
        .is_ok_and(|status| matches!(status.as_str(), "CASCADE_RUN_STATUS_IDLE" | "CASCADE_RUN_STATUS_ERROR"));
    let relative = Path::new("brain").join(child).join(".system_generated/logs/transcript.jsonl");
    let real = root.join(&relative).canonicalize().map_err(io_error)?;
    if root.canonicalize().map_err(io_error)?.join(relative) != real || !real.is_file() {
        return Err("denied");
    }
    let file = File::open(&real).map_err(io_error)?;
    let len = file.metadata().map_err(io_error)?.len();
    let mut items = Vec::new();
    let mut known_format = false;
    for (i, v) in tail_lines(&real, FULL_BYTES, &["\"type\""]).into_iter().enumerate() {
        known_format |= matches!(v["type"].as_str(), Some("PLANNER_RESPONSE" | "GENERIC" | "SYSTEM_MESSAGE" | "USER_INPUT" | "CHECKPOINT"));
        if v["type"] != "PLANNER_RESPONSE" { continue; }
        let mut blocks = vec![];
        if let Some((_, text)) = agy_msg(&v).filter(|(_, text)| !text.is_empty()) {
            blocks.push(serde_json::json!({"t":"text","text":clip_block(&text, FULL_MAX)}));
        }
        for call in v["tool_calls"].as_array().into_iter().flatten() {
            if let Some(name) = call["name"].as_str().or_else(|| call["function"]["name"].as_str())
                .filter(|name| !name.is_empty() && name.len() <= 128 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))) {
                blocks.push(serde_json::json!({"t":"text","text":format!("`{name}`")}));
            }
        }
        if !blocks.is_empty() {
            items.push(serde_json::json!({"key":format!("agy-child:{child}:{}",v["step_index"].as_u64().unwrap_or(i as u64)),
                "k":"assistant","ts":v["created_at"].as_str(),"blocks":blocks}));
        }
    }
    if len > 0 && !known_format && done {
        return Err("unsupported");
    }
    Ok((items.split_off(items.len().saturating_sub(FULL_COUNT)), done))
}

fn agy_list() -> Vec<Conv> {
    let db = agy_dir().join("conversation_summaries.db");
    if !db.is_file() {
        return vec![];
    }
    agy_db(&db).unwrap_or_default()
}

fn agy_apply_deep(convs: Vec<Conv>, workdir: Option<&str>, deep: Option<&str>, transcript_of: impl Fn(&str) -> Option<PathBuf>) -> Vec<Conv> {
    let Some(w) = deep else {
        return convs;
    };
    let mut out = Vec::new();
    for mut c in convs {
        if let Some(dir) = workdir {
            if !same_dir(&c.workdir, dir) {
                continue;
            }
        }
        match transcript_of(&c.id).and_then(|p| find_in_file(&p, w)) {
            Some(snip) => {
                c.snippet = Some(snip);
                out.push(c);
            }
            None if matches_text(&c, w) => out.push(c),
            None => {}
        }
    }
    out
}

fn agy_db(db: &Path) -> Option<Vec<Conv>> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(conversation_summaries)")
        .ok()?
        .query_map([], |r| r.get::<_, String>(1))
        .ok()?
        .flatten()
        .collect();
    let created_col = ["created_time", "first_modified_time"].iter().find(|n| cols.iter().any(|c| c == *n)).copied();
    let created_expr = match created_col {
        Some(col) => format!("COALESCE(CAST({col} AS TEXT), '')"),
        None => "''".to_string(),
    };
    let sql = format!(
        "SELECT conversation_id, title, preview, CAST(last_modified_time AS TEXT), workspace_uris, {created_expr} FROM conversation_summaries \
         WHERE parent_conversation_id = '' AND nesting_depth = 0 ORDER BY last_modified_time DESC LIMIT 500"
    );
    let mut stmt = conn.prepare(&sql).ok()?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .ok()?;
    let now = crate::util::system_ms();
    Some(
        rows.flatten()
            .filter_map(|(id, title, preview, at, uris, created)| {
                if !valid_id(&id) {
                    return None;
                }
                let workdir = agy_workdir(&uris)?;
                let updated_ms = agy_time_ms(&at).unwrap_or(0);
                let started_at = agy_time_ms(&created).map(crate::util::fmt_ms);
                let first = preview.trim();
                let title = if !title.trim().is_empty() { title.trim() } else if !first.is_empty() { first } else { id.as_str() };
                Some(Conv {
                    source: Default::default(),
                    agent: "agy",
                    id: id.clone(),
                    title: clip(title, TEXT_MAX),
                    workdir,
                    branch: None,
                    last: (!first.is_empty()).then(|| clip(first, TEXT_MAX)),
                    updated_at: crate::util::fmt_ms(updated_ms),
                    updated_ms,
                    live: now - updated_ms < (LIVE_SECS * 1000) as i64,
                    instance_id: None,
                    archived_at: None,
                    started_at,
                    snippet: None,
                    sdk: false,
                    origin: None,
                })
            })
            .collect(),
    )
}

/// 找出 agy 数据目录下顶层对话的 `transcript.jsonl`（跳过子代理对话）
fn agy_files_in(root: &Path) -> Vec<(PathBuf, std::fs::Metadata)> {
    let meta = agy_meta_in(&root.join("conversation_summaries.db")).unwrap_or_default();
    let Ok(rd) = std::fs::read_dir(root.join("brain")) else { return vec![] };
    let mut out = vec![];
    for e in rd.flatten() {
        let Some(id) = e.file_name().to_str().filter(|id| valid_id(id)).map(String::from) else { continue };
        if meta.get(&id).is_some_and(|(_, _, parent)| parent.is_some()) {
            continue;
        }
        let path = e.path().join(".system_generated").join("logs").join("transcript.jsonl");
        if let Some(m) = std::fs::metadata(&path).ok().filter(|m| m.is_file()) {
            out.push((path, m));
        }
    }
    out
}

/// 从 `…/brain/<id>/.system_generated/logs/transcript.jsonl` 提取 `(对话号, agy 数据目录)`
fn agy_path_info(path: &Path) -> Option<(String, PathBuf)> {
    let mut root = PathBuf::new();
    let mut comps = path.components();
    while let Some(c) = comps.next() {
        if c.as_os_str() == "brain" {
            let id = comps.next()?.as_os_str().to_str()?;
            if valid_id(id) {
                return Some((id.to_string(), root));
            }
            return None;
        }
        root.push(c.as_os_str());
    }
    None
}

const AGY_MSGS: Want = &["\"USER_INPUT\"", "\"PLANNER_RESPONSE\""];

/// transcript.jsonl 的一步：你说的话（`USER_INPUT`，正文在 `<USER_REQUEST>` 里）或 agy 的回答（`PLANNER_RESPONSE` 的 `content`）
fn agy_msg(v: &Value) -> Option<(&'static str, String)> {
    let content = v["content"].as_str().filter(|c| !c.trim().is_empty())?;
    match v["type"].as_str()? {
        "USER_INPUT" => {
            let text = match (content.find("<USER_REQUEST>"), content.find("</USER_REQUEST>")) {
                (Some(a), Some(b)) if b > a => &content[a + "<USER_REQUEST>".len()..b],
                _ => content,
            };
            Some(("user", text.trim().to_string()))
        }
        "PLANNER_RESPONSE" => Some(("assistant", content.trim().to_string())),
        _ => None,
    }
}

// ---------------- 预览 ----------------

/// 对话最后几条消息（展开预览用）。找不到返回 None。
/// 历史页右边的完整预览：读最后多少字节、最多几条、每条最多多少个字符
const FULL_BYTES: u64 = 4 << 20;
const FULL_COUNT: usize = 200;
const FULL_MAX: usize = 4000;

type ParseMessage = fn(&Value) -> Option<(&'static str, String)>;

/// Read only the bound transcript's tail. Never attach an agent or scan other profiles.
pub(crate) async fn bound_search_text(launch: &str, bound: crate::chat::Binding) -> Option<String> {
    let agent = crate::chat::agent::for_launch(launch)?;
    if !agent.valid_transcript(&bound.transcript_path) {
        return None;
    }
    let (path, parse, want): (PathBuf, ParseMessage, Want) = match agent.launch() {
        "claude" => (bound.transcript_path, claude_msg, CLAUDE_MSGS),
        "codex" => (bound.transcript_path, codex_msg, CODEX_MSGS),
        "agy" => (agy_transcript(&bound.session_id)?, agy_msg, AGY_MSGS),
        _ => return None,
    };
    tokio::task::spawn_blocking(move || {
        if !path.is_file() {
            return None;
        }
        let lines = tail_lines(&path, PREVIEW_BYTES, want);
        let messages: Vec<_> = lines.iter().rev().filter_map(parse).take(20).collect();
        if messages.is_empty() {
            return None;
        }
        let per_message = 12_000 / messages.len();
        Some(messages.iter().rev().map(|(_, text)| clip_block(text, per_message)).collect::<Vec<_>>().join("\n"))
    }).await.ok().flatten()
}

/// `full`：历史页右边看完整的对话（最近 200 条）；否则是展开一行时看的最后几句。
pub async fn preview_in(agent: String, id: String, full: bool, isolated: Option<PathBuf>, codex_homes: Vec<PathBuf>) -> Option<Vec<Message>> {
    tokio::task::spawn_blocking(move || preview_blocking(&agent, &id, full, isolated, &codex_homes)).await.ok().flatten()
}

fn preview_blocking(agent: &str, id: &str, full: bool, isolated: Option<PathBuf>, codex_homes: &[PathBuf]) -> Option<Vec<Message>> {
    if !valid_id(id) {
        return None;
    }
    let (path, parse, want): (PathBuf, ParseMessage, Want) = match agent {
        "claude" => {
            let name = format!("{id}.jsonl");
            let root = claude_dir();
            let p = std::fs::read_dir(&root).ok()?.flatten().map(|e| e.path().join(&name)).find(|p| p.is_file())?;
            (p, claude_msg, CLAUDE_MSGS)
        }
        "codex" => {
            let homes = if codex_homes.is_empty() { all_codex_homes() } else { codex_homes.to_vec() };
            let p = isolated.or_else(|| codex_files_in(&homes).into_iter().map(|(p, _)| p).find(|p| plain_name(p).strip_suffix(".jsonl").is_some_and(|s| s.ends_with(id))))?;
            (p, codex_msg, CODEX_MSGS)
        }
        "agy" => (agy_transcript(id).filter(|p| p.is_file())?, agy_msg, AGY_MSGS),
        _ => return None,
    };
    let (bytes, count, max) = if full { (FULL_BYTES, FULL_COUNT, FULL_MAX) } else { (PREVIEW_BYTES, 6, PREVIEW_MAX) };
    let mut lines = tail_lines(&path, bytes, want);
    if agent == "codex" && lines.is_empty() && !is_zst(&path) {
        for (parent, limit) in crate::chat::codex_rollout::lineage(&path).into_iter().rev() {
            let Some(end) = limit else { continue };
            lines = tail_before(&parent, bytes, want, end);
            if !lines.is_empty() {
                break;
            }
        }
    }
    let msgs: Vec<Message> = lines.iter().filter_map(|line| {
        let (role, t) = parse(line)?;
        Some(Message {
            role, text: clip_block(&t, max),
            uuid: line["uuid"].as_str().map(str::to_owned),
            message_id: line["message"]["id"].as_str().map(str::to_owned),
        })
    }).collect();
    let skip = msgs.len().saturating_sub(count);
    Some(msgs.into_iter().skip(skip).collect())
}

// ---------------- 给助理的全文索引用（assistant_index.rs） ----------------

/// 一份对话记录里的文字消息（你说的、AI 回答的；工具调用和结果不算）
pub struct LogText {
    pub id: String,
    pub workdir: String,
    pub title: String,
    /// （角色，文字，时间 Unix 毫秒；没有时间时 0）
    pub messages: Vec<(&'static str, String, i64)>,
}

/// 这些 Claude Code 配置目录（`<目录>/projects`）、Codex（本机默认及各独立账号）和 Antigravity（agy）的记录文件。
pub fn log_files_with_codex(claude_roots: &[PathBuf], codex_homes: &[PathBuf]) -> Vec<(PathBuf, std::fs::Metadata, &'static str)> {
    let mut out: Vec<(PathBuf, std::fs::Metadata, &'static str)> = vec![];
    let mut roots: Vec<PathBuf> = vec![claude_dir()];
    roots.extend(claude_roots.iter().map(|r| r.join("projects")));
    roots.sort();
    roots.dedup();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            out.extend(jsonl_in(&e.path()).into_iter().map(|(p, m)| (p, m, "claude")));
        }
    }
    out.extend(codex_files_in(codex_homes).into_iter().map(|(p, m)| (p, m, "codex")));
    out.extend(agy_files_in(&agy_dir()).into_iter().map(|(p, m)| (p, m, "agy")));
    out
}

/// 整份读出一份记录里的文字消息（子代理、注入的系统内容不要）
pub fn log_text(path: &Path, agent: &'static str) -> Option<LogText> {
    let bytes = read_log(path)?;
    let mut t = LogText { id: String::new(), workdir: String::new(), title: String::new(), messages: vec![] };
    if agent == "agy" {
        if let Some((id, root)) = agy_path_info(path) {
            t.id = id;
            let db = root.join("conversation_summaries.db");
            if db.is_file() {
                if let Some((title, workdir, parent)) = agy_meta_one(&db, &t.id) {
                    if parent.is_some() {
                        return None;
                    }
                    t.title = title;
                    if let Some(w) = workdir {
                        t.workdir = w;
                    }
                }
            }
        }
        for line in bytes.split(|b| *b == b'\n') {
            if !wanted(line, AGY_MSGS) {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
            let at = v["created_at"]
                .as_str()
                .or_else(|| v["timestamp"].as_str())
                .and_then(crate::util::parse_time_ms)
                .unwrap_or(0);
            if let Some((role, text)) = agy_msg(&v) {
                t.messages.push((role, text, at));
            }
        }
        if t.id.is_empty() {
            t.id = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        }
        if t.title.is_empty() {
            t.title = t.messages.iter().find(|m| m.0 == "user").map(|m| clip(&m.1, 80)).unwrap_or_default();
        }
        return Some(t);
    }
    for line in bytes.split(|b| *b == b'\n') {
        let want: Want = if agent == "claude" { &["\"type\":\"user\"", "\"type\":\"assistant\"", "-title\"", "\"type\":\"session_meta\""] } else { &["\"type\":\"session_meta\"", "\"role\":\"user\"", "\"role\":\"assistant\""] };
        if !wanted(line, want) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
        let at = v["timestamp"].as_str().and_then(crate::util::parse_time_ms).unwrap_or(0);
        if agent == "claude" {
            if t.id.is_empty() {
                t.id = v["sessionId"].as_str().unwrap_or("").to_string();
            }
            if t.workdir.is_empty() {
                t.workdir = v["cwd"].as_str().unwrap_or("").to_string();
            }
            if let Some(title) = v["customTitle"].as_str().or_else(|| v["aiTitle"].as_str()) {
                t.title = title.to_string();
            }
            if let Some((role, text)) = claude_msg(&v) {
                t.messages.push((role, text, at));
            }
        } else if v["type"] == "session_meta" {
            let p = &v["payload"];
            // 子代理、Codex 内部用的不要
            if p["source"].as_str().is_none() || p["thread_source"].as_str().is_some_and(|s| s != "user") {
                return None;
            }
            t.id = p["id"].as_str().or_else(|| p["session_id"].as_str()).unwrap_or("").to_string();
            t.workdir = p["cwd"].as_str().unwrap_or("").to_string();
        } else if let Some((role, text)) = codex_msg(&v) {
            t.messages.push((role, text, at));
        }
    }
    if t.id.is_empty() {
        t.id = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    }
    if t.title.is_empty() {
        t.title = t.messages.iter().find(|m| m.0 == "user").map(|m| clip(&m.1, 80)).unwrap_or_default();
    }
    Some(t)
}

/// 把一份记录里出现的这段文字换成 `with`（彻底忘掉助理对话里的一段）。消息正文、排队记录、Codex 的事件里各有一份，
/// 所以每一行里所有字符串都查：含这段的换掉。`text` 是索引里截过的（结尾“…”）时按开头找、整个字符串换掉。
/// 只改纯文本 `.jsonl`；返回改了几行
pub fn redact_log(path: &Path, text: &str, with: &str) -> std::io::Result<usize> {
    if is_zst(path) {
        return Ok(0);
    }
    let want = text.trim();
    let (needle, whole) = match want.strip_suffix('…') {
        Some(w) if w.chars().count() >= 20 => (w, true),
        _ => (want, false),
    };
    if needle.chars().count() < 4 {
        return Ok(0);
    }
    fn scrub(v: &mut Value, needle: &str, whole: bool, with: &str) -> bool {
        match v {
            Value::String(s) if s.contains(needle) => {
                *s = if whole { with.to_string() } else { s.replace(needle, with) };
                true
            }
            Value::Object(m) => m.values_mut().fold(false, |hit, x| scrub(x, needle, whole, with) || hit),
            Value::Array(a) => a.iter_mut().fold(false, |hit, x| scrub(x, needle, whole, with) || hit),
            _ => false,
        }
    }
    let probe: String = needle.chars().take_while(|c| !c.is_control() && !matches!(c, '"' | '\\') && c.is_alphanumeric() || *c == ' ').take(6).collect();
    let s = std::fs::read_to_string(path)?;
    let mut n = 0;
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        // 先粗看一眼：开头几个不用转义的字都不在这一行里就不用解析
        if !probe.is_empty() && !body.contains(probe.as_str()) {
            out.push_str(line);
            continue;
        }
        let Ok(mut v) = serde_json::from_str::<Value>(body) else {
            out.push_str(line);
            continue;
        };
        if !scrub(&mut v, needle, whole, with) {
            out.push_str(line);
            continue;
        }
        out.push_str(&v.to_string());
        out.push('\n');
        n += 1;
    }
    if n > 0 {
        let tmp = path.with_extension("jsonl.redact");
        std::fs::write(&tmp, out)?;
        std::fs::rename(tmp, path)?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_child_steps_require_parent_and_hide_internal_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = rusqlite::Connection::open(root.join("conversation_summaries.db")).unwrap();
        db.execute_batch("CREATE TABLE conversation_summaries(conversation_id TEXT, title TEXT, workspace_uris TEXT, parent_conversation_id TEXT);
            INSERT INTO conversation_summaries VALUES('child', '', '[]', 'parent');").unwrap();
        assert_eq!(agy_child_steps(root, "parent", "child").unwrap_err(), "missing");
        let dir = root.join("brain/child/.system_generated/logs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("transcript.jsonl"), r#"{"type":"USER_INPUT","content":"secret"}
{"type":"PLANNER_RESPONSE","content":"summary","thought":"secret","tool_calls":[{"name":"read_file","args":"secret"}]}"#).unwrap();
        assert!(agy_child_steps(root, "other", "child").is_err());
        assert!(agy_child_steps(root, "parent", "../child").is_err());
        let (rows, _) = agy_child_steps(root, "parent", "child").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["blocks"][0]["text"], "summary");
        assert!(!rows[0].to_string().contains("secret"));
    }

    #[test]
    fn agy_rows_and_messages() {
        assert_eq!(agy_time_ms("2026-11-20 03:17:40.049030297+00:00"), Some(1_795_144_660_049));
        assert_eq!(agy_time_ms("0001-01-01 00:00:00+00:00"), None);
        assert_eq!(agy_workdir(r#"["file:///root/my%20proj","file:///x"]"#).as_deref(), Some("/root/my proj"));
        assert_eq!(agy_workdir("[]"), None);
        assert_eq!(percent_decode("/a%E4%BD%A0%zz%"), "/a你%zz%");
        let u = serde_json::json!({ "type": "USER_INPUT", "content": "<USER_REQUEST>\nhi there\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>" });
        assert_eq!(agy_msg(&u), Some(("user", "hi there".to_string())));
        let a = serde_json::json!({ "type": "PLANNER_RESPONSE", "content": "done" });
        assert_eq!(agy_msg(&a), Some(("assistant", "done".to_string())));
        assert_eq!(agy_msg(&serde_json::json!({ "type": "PLANNER_RESPONSE", "tool_calls": [] })), None);
        assert!(agy_transcript("../x").is_none());
    }

    #[test]
    fn agy_db_lists_top_level_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text NOT NULL DEFAULT '', preview text NOT NULL DEFAULT '', last_modified_time datetime NOT NULL, workspace_uris text NOT NULL, parent_conversation_id text NOT NULL DEFAULT '', nesting_depth integer NOT NULL DEFAULT 0);
             INSERT INTO conversation_summaries VALUES ('a-1', 'Fix it', 'please fix', '2026-11-20 03:17:40.0+00:00', '[\"file:///w\"]', '', 0);
             INSERT INTO conversation_summaries VALUES ('b-2', '', 'first words', '2026-11-20 04:00:00+00:00', '[\"file:///w\"]', '', 0);
             INSERT INTO conversation_summaries VALUES ('c-3', 'sub', '', '2026-11-20 05:00:00+00:00', '[\"file:///w\"]', 'a-1', 1);",
        )
        .unwrap();
        drop(conn);
        let v = agy_db(&db).unwrap();
        assert_eq!(v.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b-2", "a-1"], "子代理的不列，新的在前");
        assert_eq!((v[0].title.as_str(), v[0].workdir.as_str(), v[0].agent), ("first words", "/w", "agy"));
        assert_eq!(v[0].started_at, None, "没有 created_time 列时为 None");
    }

    #[test]
    fn agy_started_at_deep_search_and_log_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = root.join("conversation_summaries.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text NOT NULL DEFAULT '', preview text NOT NULL DEFAULT '', created_time datetime, last_modified_time datetime NOT NULL, workspace_uris text NOT NULL, parent_conversation_id text NOT NULL DEFAULT '', nesting_depth integer NOT NULL DEFAULT 0);
             INSERT INTO conversation_summaries VALUES ('conv-1', 'Login Bug', 'check login', '2026-11-20 02:00:00.0+00:00', '2026-11-20 03:17:40.0+00:00', '[\"file:///proj/a\"]', '', 0);
             INSERT INTO conversation_summaries VALUES ('conv-2', 'Other', 'hello', '0001-01-01 00:00:00+00:00', '2026-11-20 04:00:00+00:00', '[\"file:///proj/a\"]', '', 0);
             INSERT INTO conversation_summaries VALUES ('sub-3', 'Subagent', 'sub', '2026-11-20 04:05:00+00:00', '2026-11-20 04:10:00+00:00', '[\"file:///proj/a\"]', 'conv-1', 1);",
        )
        .unwrap();
        drop(conn);

        // 1. started_at 从 created_time 读出来（0001 年份当作 None）
        let convs = agy_db(&db).unwrap();
        let c1 = convs.iter().find(|c| c.id == "conv-1").unwrap();
        let c2 = convs.iter().find(|c| c.id == "conv-2").unwrap();
        assert_eq!(c1.started_at.as_deref().and_then(crate::util::parse_time_ms), agy_time_ms("2026-11-20 02:00:00.0+00:00"));
        assert_eq!(c2.started_at, None);

        // 2. deep=true 全文搜索 transcript.jsonl
        let mk_tr = |id: &str, lines: &[Value]| -> PathBuf {
            let p = root.join("brain").join(id).join(".system_generated").join("logs").join("transcript.jsonl");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, lines.iter().map(|v| v.to_string() + "\n").collect::<String>()).unwrap();
            p
        };
        let tr1 = mk_tr(
            "conv-1",
            &[
                serde_json::json!({ "type": "USER_INPUT", "created_at": "2026-11-20T02:00:05Z", "content": "<USER_REQUEST>\nplease inspect oauth_callback\n</USER_REQUEST>" }),
                serde_json::json!({ "type": "PLANNER_RESPONSE", "created_at": "2026-11-20T02:00:10Z", "content": "Found needle_token_42 in auth.rs" }),
            ],
        );
        let _tr2 = mk_tr("conv-2", &[serde_json::json!({ "type": "USER_INPUT", "content": "unrelated" })]);
        let tr_sub = mk_tr("sub-3", &[serde_json::json!({ "type": "USER_INPUT", "content": "needle_token_42" })]);

        let hits = agy_apply_deep(convs.clone(), Some("/proj/a"), Some("needle_token_42"), |id| {
            Some(root.join("brain").join(id).join(".system_generated").join("logs").join("transcript.jsonl"))
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "conv-1");
        assert!(hits[0].snippet.as_deref().is_some_and(|s| s.contains("needle_token_42")), "{:?}", hits[0].snippet);

        // 标题命中时即使 transcript 没命中也保留
        let title_hits = agy_apply_deep(convs, Some("/proj/a"), Some("other"), |id| {
            Some(root.join("brain").join(id).join(".system_generated").join("logs").join("transcript.jsonl"))
        });
        assert_eq!(title_hits.len(), 1);
        assert_eq!(title_hits[0].id, "conv-2");

        // 3. agy_files_in 跳过子代理；log_text 读取 id、title、workdir 和消息
        let files = agy_files_in(root);
        let ids: Vec<String> = files.iter().filter_map(|(p, _)| agy_path_info(p).map(|(id, _)| id)).collect();
        assert!(ids.contains(&"conv-1".to_string()) && ids.contains(&"conv-2".to_string()) && !ids.contains(&"sub-3".to_string()), "{ids:?}");

        let lt = log_text(&tr1, "agy").unwrap();
        assert_eq!((lt.id.as_str(), lt.title.as_str(), lt.workdir.as_str()), ("conv-1", "Login Bug", "/proj/a"));
        assert_eq!(lt.messages.len(), 2);
        assert_eq!((lt.messages[0].0, lt.messages[0].1.as_str()), ("user", "please inspect oauth_callback"));
        assert_eq!(lt.messages[0].2, crate::util::parse_time_ms("2026-11-20T02:00:05Z").unwrap());
        assert_eq!((lt.messages[1].0, lt.messages[1].1.as_str()), ("assistant", "Found needle_token_42 in auth.rs"));
        assert!(log_text(&tr_sub, "agy").is_none(), "子代理对话不进索引");
    }

    fn write(dir: &Path, name: &str, lines: &[Value]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, lines.iter().map(|v| v.to_string() + "\n").collect::<String>()).unwrap();
        p
    }

    #[test]
    fn folders_grouped_newest_first() {
        let conv = |agent: &'static str, id: &str, workdir: &str, ms: i64| Conv {
            source: Default::default(),
            agent,
            id: id.into(),
            title: id.into(),
            workdir: workdir.into(),
            branch: None,
            last: None,
            updated_at: ms.to_string(),
            updated_ms: ms,
            live: false,
            instance_id: None,
            archived_at: None,
            started_at: None,
            snippet: None,
            sdk: false,
            origin: None,
        };
        let all = vec![conv("claude", "a", "/w/app", 5), conv("codex", "b", "/w/lib/", 4), conv("codex", "c", "/w/app/", 3), conv("claude", "d", "/w/app", 2), conv("claude", "e", "", 1)];
        let f = group_folders(all.into_iter(), 2);
        assert_eq!(f.len(), 2, "没有目录的不算");
        assert_eq!((f[0].workdir.as_str(), f[0].total, f[0].updated_at.as_str()), ("/w/app", 3, "5"));
        assert_eq!((f[0].counts["claude"], f[0].counts["codex"]), (2, 1));
        assert_eq!(f[0].items.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["a", "c"], "末尾斜杠不同也是同一个文件夹，只留最近两个");
        assert_eq!(f[1].workdir, "/w/lib/");
    }

    #[test]
    fn claude_title_workdir_and_last() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(
            dir.path(),
            "96e9b84c-16d9-4bc7-ab76-f92861e5f141.jsonl",
            &[
                serde_json::json!({"type":"user","cwd":"/w/app","gitBranch":"main","entrypoint":"cli","timestamp":"2026-10-19T01:00:00Z","message":{"role":"user","content":"<command-name>/clear</command-name>"}}),
                serde_json::json!({"type":"user","cwd":"/w/app","gitBranch":"main","timestamp":"2026-10-19T01:00:01Z","message":{"role":"user","content":"修一下  登录\n页面"}}),
                serde_json::json!({"type":"assistant","cwd":"/w/app","timestamp":"2026-10-19T01:00:02Z","message":{"role":"assistant","content":[{"type":"text","text":"好的"}]}}),
                serde_json::json!({"type":"ai-title","aiTitle":"修登录页"}),
                serde_json::json!({"type":"user","cwd":"/w/app","gitBranch":"fix/login","timestamp":"2026-10-19T02:00:00Z","message":{"role":"user","content":[{"type":"tool_result","content":"x"}]}}),
                serde_json::json!({"type":"user","cwd":"/w/app","gitBranch":"fix/login","timestamp":"2026-10-19T02:00:01Z","message":{"role":"user","content":[{"type":"text","text":"再跑一次测试"}]}}),
            ],
        );
        let c = parse_claude(&p).unwrap();
        assert_eq!(c.id, "96e9b84c-16d9-4bc7-ab76-f92861e5f141");
        assert_eq!(c.title, "修登录页");
        assert_eq!(c.workdir, "/w/app");
        assert_eq!(c.branch.as_deref(), Some("fix/login"));
        assert_eq!(c.last.as_deref(), Some("再跑一次测试"));
        let msgs = tail_lines(&p, TAIL_BYTES, CLAUDE_MSGS).iter().filter_map(claude_msg).map(|(r, _)| r).collect::<Vec<_>>();
        assert_eq!(msgs, ["user", "assistant", "user"]);
    }

    #[test]
    fn claude_sdk_marked_and_empty_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let sdk = write(dir.path(), "a.jsonl", &[serde_json::json!({"type":"user","cwd":"/w","entrypoint":"sdk-cli","message":{"content":"hi"}})]);
        // 程序调用的记下来是 sdk，列表时只留看看对话模式自己起的
        assert!(parse_claude(&sdk).is_some_and(|c| c.sdk && c.origin.as_deref() == Some("claude_p")));
        assert!(!is_own("a"));
        let empty = write(dir.path(), "b.jsonl", &[serde_json::json!({"type":"mode","mode":"normal"})]);
        assert!(parse_claude(&empty).is_none());
    }

    #[test]
    fn codex_handoff_finds_user_between_long_context_and_tool_output() {
        let dir = tempfile::tempdir().unwrap();
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":"relay-thread","cwd":"/work","source":"cli"}});
        let padding = "x".repeat(HEAD_BYTES as usize * 3);
        let context = serde_json::json!({"type":"turn_context","payload":{"padding":padding}});
        let msg = serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"continue here"}]}});
        let path = write(dir.path(), "rollout-relay.jsonl", &[meta, context.clone(), msg, context]);
        assert_eq!(parse_codex(&path).unwrap().title, "continue here");
    }

    #[test]
    fn codex_meta_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let meta = |source: Value, ts: &str| serde_json::json!({"timestamp":"2026-10-08T03:21:02Z","type":"session_meta","payload":{"id":"01a11987-078c-7c91-9ef9-c10914660ea2","cwd":"/w/x","source":source,"thread_source":ts,"git":{"branch":"master"}}});
        let msg = |role: &str, kind: &str, text: &str, t: &str| serde_json::json!({"timestamp":t,"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":kind,"text":text}]}});
        let p = write(
            dir.path(),
            "rollout-2026-10-07T23-20-43-01a11987-078c-7c91-9ef9-c10914660ea2.jsonl",
            &[
                meta(Value::from("cli"), "user"),
                msg("user", "input_text", "<environment_context>…</environment_context>", "2026-10-08T03:21:03Z"),
                msg("user", "input_text", "连接 afs-analyzer 仓库", "2026-10-08T03:21:04Z"),
                msg("assistant", "output_text", "已连接", "2026-10-08T03:21:05Z"),
                msg("user", "input_text", "不需要推送", "2026-10-08T03:22:00Z"),
            ],
        );
        let c = parse_codex(&p).unwrap();
        assert_eq!((c.id.as_str(), c.workdir.as_str(), c.title.as_str()), ("01a11987-078c-7c91-9ef9-c10914660ea2", "/w/x", "连接 afs-analyzer 仓库"));
        assert_eq!(c.last.as_deref(), Some("不需要推送"));
        assert_eq!(c.branch.as_deref(), Some("master"));
        let sub = write(dir.path(), "rollout-sub.jsonl", &[meta(serde_json::json!({"subagent":{}}), "subagent"), msg("user", "input_text", "hi", "2026-10-08T03:21:04Z")]);
        assert!(parse_codex(&sub).is_none());
        // `codex exec` 的会话也解析出来，标上来源（列表默认不列，见 list_blocking）
        let exec = write(dir.path(), "rollout-exec.jsonl", &[meta(Value::from("exec"), "user"), msg("user", "input_text", "hi", "2026-10-08T03:21:04Z")]);
        assert_eq!(parse_codex(&exec).and_then(|c| c.origin).as_deref(), Some("codex_exec"));
        assert_eq!(c.origin, None, "TUI 起的是你自己的对话");

        // Codex 压缩过的旧记录：一样认得，读出来的一样
        let zst = p.with_file_name(format!("{}.zst", plain_name(&p)));
        std::fs::write(&zst, ruzstd::encoding::compress_to_vec(std::fs::read(&p).unwrap().as_slice(), ruzstd::encoding::CompressionLevel::Fastest)).unwrap();
        let z = parse_codex(&zst).unwrap();
        assert_eq!((z.id, z.title, z.last), (c.id, c.title, c.last));
        assert_eq!(tail_lines(&zst, 200, CODEX_MSGS), tail_lines(&p, 200, CODEX_MSGS));
        assert!(find_in_file(&zst, "afs-analyzer").is_some());
        assert!(is_rollout(&zst) && is_zst(&zst) && plain_name(&zst).ends_with("-01a11987-078c-7c91-9ef9-c10914660ea2.jsonl"));
    }

    #[test]
    fn codex_history_provider_ownership() {
        assert_eq!(codex_profile("official", Some("looklook-custom")), "custom");
        assert_eq!(codex_profile("official", Some("openai")), "official");
        assert_eq!(codex_profile("account2", Some("openai")), "account2");
        assert_eq!(codex_profile("official", Some("looklook-")), "official");
    }

    #[test]
    fn codex_origins() {
        // 本机真实数据里见过的 source / originator
        assert_eq!(codex_origin("cli", Some("codex-tui")), None);
        assert_eq!(codex_origin("vscode", Some("codex-tui")), None);
        assert_eq!(codex_origin("vscode", Some("codex_vscode")), None);
        assert_eq!(codex_origin("vscode", Some("Codex Desktop")), None);
        assert_eq!(codex_origin("vscode", Some("looklook")), None);
        assert_eq!(codex_origin("cli", None), None);
        assert_eq!(codex_origin("exec", Some("codex_exec")).as_deref(), Some("codex_exec"));
        assert_eq!(codex_origin("exec", Some("codex_sdk_ts")).as_deref(), Some("codex_sdk"));
        assert_eq!(codex_origin("mcp", Some("codex_mcp")).as_deref(), Some("codex_mcp"));
        assert_eq!(codex_origin("vscode", Some("Claude Code")).as_deref(), Some("claude_code"), "Claude Code 的 Codex 插件");
        assert_eq!(codex_origin("vscode", Some("t")).as_deref(), Some("app:t"), "别的程序直接连 app-server");
    }

    #[test]
    fn dirs_and_ids() {
        assert!(same_dir("/a/b/", "/a/b"));
        assert!(!same_dir("/a/b", "/a/bc"));
        assert!(!same_dir("", ""));
        assert_eq!(claude_slug("/workspace/ttyd/looklook-server"), "-workspace-ttyd-looklook-server");
        assert_eq!(claude_slug("/tmp/a.b_c"), "-tmp-a-b-c");
        assert!(valid_id("ses_01ABcd-9"));
        assert!(!valid_id("a b") && !valid_id("a;rm") && !valid_id(""));
    }

    #[test]
    fn tail_drops_partial_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(dir.path(), "t.jsonl", &[serde_json::json!({"a": "x".repeat(100)}), serde_json::json!({"b": 1})]);
        let v = tail_lines(&p, 20, &["\""]);
        assert_eq!(v, vec![serde_json::json!({"b": 1})]);
    }
    #[test]
    fn redact_log_scrubs_every_copy() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.jsonl");
        let lines = [
            serde_json::json!({ "type": "queue-operation", "content": "暗号是 紫色长颈鹿四十二，收到就行" }),
            serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": "<ctx>x</ctx>\n\n暗号是 紫色长颈鹿四十二，收到就行" }] } }),
            serde_json::json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "text", "text": "收到。" }] } }),
        ];
        std::fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        assert_eq!(redact_log(&p, "暗号是 紫色长颈鹿四十二，收到就行", "（已忘掉）").unwrap(), 2);
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(!after.contains("长颈鹿"), "{after}");
        assert!(after.contains("<ctx>x</ctx>") && after.contains("收到。"));
        // 截过的：按开头找，整段换掉
        std::fs::write(&p, format!("{}\n", serde_json::json!({ "type": "user", "message": { "content": "一二三四五六七八九十一二三四五六七八九十 后面还有很多字" } }))).unwrap();
        assert_eq!(redact_log(&p, "一二三四五六七八九十一二三四五六七八九十…", "X").unwrap(), 1);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("后面"));
    }

    #[tokio::test]
    async fn codex_unified_across_accounts_and_providers() {
        let dir = tempfile::tempdir().unwrap();
        let default_home = dir.path().join("default-codex");
        let data_home = dir.path().join("looklook-data");
        let acc1 = data_home.join("codex-accounts").join("acc1");
        let removed1 = data_home.join("codex-accounts").join("removed1");
        let workdir = "/w/unified";

        let write_rollout = |home: &Path, id: &str, provider: &str, text: &str| {
            let d = home.join("sessions/2026/12/15");
            std::fs::create_dir_all(&d).unwrap();
            write(
                &d,
                &format!("rollout-2026-12-15T10-00-00-{id}.jsonl"),
                &[
                    serde_json::json!({"timestamp":"2026-12-15T10:00:00Z","type":"session_meta","payload":{"id":id,"cwd":workdir,"source":"cli","originator":"looklook","model_provider":provider}}),
                    serde_json::json!({"timestamp":"2026-12-15T10:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}}),
                    serde_json::json!({"timestamp":"2026-12-15T10:00:02Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"收到"}]}}),
                ],
            )
        };

        let p_official = write_rollout(&default_home, "t-official", "openai", "默认账号消息");
        let p_provider = write_rollout(&default_home, "t-provider", "looklook-p1", "第三方接口消息");
        let p_acc1 = write_rollout(&acc1, "t-acc1", "openai", "独立账号消息");
        let p_removed = write_rollout(&removed1, "t-removed", "openai", "已移除账号消息");

        std::fs::write(
            default_home.join("session_index.jsonl"),
            format!("{}\n", serde_json::json!({"id":"t-provider","thread_name":"自定义第三方标题"})),
        )
        .unwrap();
        std::fs::write(
            acc1.join("session_index.jsonl"),
            format!("{}\n", serde_json::json!({"id":"t-acc1","thread_name":"独立账号自定义标题"})),
        )
        .unwrap();

        let homes = vec![default_home.clone(), acc1.clone(), removed1.clone()];
        let items = list(Query {
            workdir: Some(workdir.into()),
            agent: Some("codex".into()),
            codex_homes: homes.clone(),
            ..Default::default()
        })
        .await;
        assert_eq!(items.len(), 4);
        let by_id: HashMap<_, _> = items.iter().map(|c| (c.id.as_str(), c.title.as_str())).collect();
        assert_eq!(by_id.get("t-official"), Some(&"默认账号消息"));
        assert_eq!(by_id.get("t-provider"), Some(&"自定义第三方标题"));
        assert_eq!(by_id.get("t-acc1"), Some(&"独立账号自定义标题"));
        assert_eq!(by_id.get("t-removed"), Some(&"已移除账号消息"));

        assert_eq!(codex_rollout_origin(&p_official, &data_home), (None, Some("openai".into())));
        assert_eq!(codex_rollout_origin(&p_provider, &data_home), (None, Some("looklook-p1".into())));
        assert_eq!(codex_rollout_origin(&p_acc1, &data_home), (Some("acc1".into()), Some("openai".into())));
        assert_eq!(codex_rollout_origin(&p_removed, &data_home), (Some("removed1".into()), Some("openai".into())));

        let prev_acc = preview_in("codex".into(), "t-acc1".into(), false, None, homes.clone()).await.unwrap();
        assert_eq!(prev_acc[0].text, "独立账号消息");
        let prev_rem = preview_in("codex".into(), "t-removed".into(), false, None, homes).await.unwrap();
        assert_eq!(prev_rem[0].text, "已移除账号消息");
    }

}

/// Only for the model-facing reader. Keep the UI preview and assistant index unchanged.
pub(crate) fn read_clean_messages(c: &Conv) -> Option<Vec<(&'static str, String, i64)>> {
    let path = c.source.path.clone().or_else(|| (c.agent == "agy").then(|| agy_transcript(&c.id)).flatten())?;
    if c.agent == "codex" {
        let mut messages = vec![];
        for (part, limit) in crate::chat::codex_rollout::lineage(&path) {
            let mut bytes = read_log(&part)?;
            if let Some(end) = limit { bytes.truncate(end as usize); }
            for line in bytes.split(|b| *b == b'\n') {
                let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
                if let Some((role, text)) = codex_msg(&v) {
                    let ts = v["timestamp"].as_str().and_then(crate::util::parse_time_ms).unwrap_or_default();
                    messages.push((role, text, ts));
                }
            }
        }
        return Some(messages);
    }
    if c.agent == "agy" {
        return Some(log_text(&path, c.agent)?.messages);
    }
    let bytes = read_log(&path)?;
    let rows = bytes.split(|b| *b == b'\n').filter_map(|line| {
        let v: Value = serde_json::from_slice(line).ok()?;
        if v["isSidechain"] == true || v["type"] == "file-history-snapshot" { return None; }
        let parent = v["parentUuid"].as_str().or_else(|| v["logicalParentUuid"].as_str());
        let ts = v["timestamp"].as_str().and_then(crate::util::parse_time_ms).unwrap_or_default();
        Some((v["uuid"].as_str()?.to_owned(), parent.map(str::to_owned), claude_msg(&v).map(|(role,text)| (role,text,ts))))
    }).collect();
    Some(crate::chat::transcript::active_chain(rows))
}

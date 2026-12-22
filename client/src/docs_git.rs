//! 文档空间（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §5）：人指挥 AI 写文档、自动提交留痕、版本对比与回退、实时只读分享。
//!
//! - 文档模式：项目可以在 `project_docs_cfg` 显式标 `doc_mode`，未设置时按目录特征自动识别（不是代码仓库且有 `.md`/`.txt` 或空目录）。
//! - 自动提交：对话每轮结束、且在文档模式项目里改动了文件时自动提交（不是 git 仓库自动 `git init`）。
//!   作者设为发起成员（`GIT_AUTHOR_NAME` + `<open_id_or_id>@looklook`），正文带 `Looklook-Engine` / `Looklook-Member` / `Looklook-Files` 尾部标签。
//!   **普通代码仓库绝不自动提交**（仍走 `checkpoint.rs`）。
//! - 版本与回退：按 `git log` 解析人话版本历史；`doc_diff` 给统一 diff、前后全文和改动段落索引；
//!   `doc_rollback` 恢复目标版本并新建一条提交（作者 = 操作人），绝不改写历史。
//! - 只读分享：`doc_shares` 表记下令牌与路径，公开只读入口每次现读磁盘文件，改源文件后分享页立即跟着变。

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::LocalError;
use crate::git::{cap, failed, run_env};
use crate::members::{self, Caller, OWNER};
use crate::store::Store;

type R<T> = Result<T, LocalError>;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TREE_ENTRIES: usize = 2000;
const MAX_TREE_DEPTH: usize = 8;
const SUBJECT_MAX_CHARS: usize = 72;

/// 同一时间只做一次文档 git 写操作，避免连续两轮或手改抢 index 锁
static DOC_GIT_LOCK: Mutex<()> = Mutex::new(());

/// 代码仓库常见特征文件：命中任一项即判为研发项目，不自动识别为文档模式
const CODE_MARKERS: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "go.mod",
    "pyproject.toml",
    "setup.py",
    "requirements.txt",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "CMakeLists.txt",
    "Makefile",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "pubspec.yaml",
    "deno.json",
    "flake.nix",
    "tsconfig.json",
];

const CODE_EXTS: &[&str] = &["rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "c", "cc", "cpp", "h", "hpp", "rb", "php", "cs", "swift"];

const HIDDEN_DIRS: &[&str] = &[".git", "node_modules", ".worktree", "target", "dist", "build", "__pycache__", ".looklook-imports", ".next", ".venv", "venv"];

const DOC_EXTS: &[&str] = &["md", "markdown", "mdx", "txt"];

/// 确保文档相关表已建好（幂等；不改动 store.rs 的全局迁移序号，避免多分支冲突）
pub fn ensure_tables(store: &Store) -> R<()> {
    store
        .with(|c| {
            c.execute_batch(
                "CREATE TABLE IF NOT EXISTS project_docs_cfg (
                    project    TEXT PRIMARY KEY,
                    doc_mode   INTEGER NOT NULL DEFAULT 1,
                    updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS doc_last_edits (
                    project            TEXT NOT NULL,
                    rel_path           TEXT NOT NULL,
                    commit_sha         TEXT NOT NULL,
                    member_id          TEXT NOT NULL,
                    author_name        TEXT NOT NULL,
                    engine             TEXT NOT NULL,
                    prompt             TEXT NOT NULL,
                    timestamp_ms       INTEGER NOT NULL,
                    changed_blocks     INTEGER NOT NULL DEFAULT 0,
                    changed_paragraphs TEXT NOT NULL DEFAULT '[]',
                    PRIMARY KEY (project, rel_path)
                 );
                 CREATE TABLE IF NOT EXISTS doc_shares (
                    token      TEXT PRIMARY KEY,
                    project    TEXT NOT NULL,
                    rel_path   TEXT NOT NULL,
                    title      TEXT NOT NULL DEFAULT '',
                    created_by TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_doc_shares_project ON doc_shares(project);",
            )
        })
        .map_err(LocalError::from)
}

// ---------------- 文档模式识别与配置 ----------------

pub fn get_doc_mode_cfg(store: &Store, project: &Path) -> Option<bool> {
    let _ = ensure_tables(store);
    let key = members::project_key(&project.to_string_lossy());
    store
        .with(|c| c.query_row("SELECT doc_mode FROM project_docs_cfg WHERE project=?1", [&key], |r| r.get::<_, i64>(0)).optional())
        .ok()
        .flatten()
        .map(|v| v != 0)
}

pub fn set_doc_mode(store: &Store, project: &Path, enabled: bool) -> R<()> {
    ensure_tables(store)?;
    let key = members::project_key(&project.to_string_lossy());
    let now = crate::util::system_ms();
    store
        .with(|c| {
            c.execute(
                "INSERT INTO project_docs_cfg(project, doc_mode, updated_at) VALUES(?1,?2,?3)
                 ON CONFLICT(project) DO UPDATE SET doc_mode=excluded.doc_mode, updated_at=excluded.updated_at",
                params![key, enabled as i64, now],
            )
        })
        .map_err(LocalError::from)?;
    Ok(())
}

/// 判断目录是不是代码仓库（有构建清单或顶层就是代码文件）
pub fn is_code_repo(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    if CODE_MARKERS.iter().any(|m| dir.join(m).exists()) {
        return true;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || HIDDEN_DIRS.iter().any(|d| *d == name) {
            continue;
        }
        let p = entry.path();
        if p.is_file() {
            if let Some(ext) = p.extension().and_then(OsStr::to_str).map(|s| s.to_ascii_lowercase()) {
                if CODE_EXTS.contains(&ext.as_str()) || ext == "sln" || ext == "csproj" {
                    return true;
                }
            }
        }
    }
    false
}

/// 项目是否启用文档模式：先看显式配置；没配则看是不是看看文档空间初始化的仓库（`.git/looklook-docs`）；
/// 否则仅当**还不是现有 git 仓库**且不是代码仓库、且含 `.md`/`.txt`（或空目录）时自动识别为文档模式。
/// 这样开发者已有的 git 仓库绝不会被误判为文档模式而意外自动提交。
pub fn is_doc_mode(store: &Store, dir: &Path) -> bool {
    if let Some(v) = get_doc_mode_cfg(store, dir) {
        return v;
    }
    if !dir.is_dir() || is_code_repo(dir) {
        return false;
    }
    // 看看文档模式自己 init 出来的仓库带标记文件
    if dir.join(".git").join("looklook-docs").is_file() {
        return true;
    }
    // 已存在的外部 git 仓库默认按普通代码仓库处理（除非显式开 doc_mode）
    if dir.join(".git").exists() {
        return false;
    }
    let mut has_doc = false;
    let mut any_visible = false;
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || HIDDEN_DIRS.iter().any(|d| *d == name) {
            continue;
        }
        any_visible = true;
        let p = entry.path();
        if p.is_file() && is_doc_ext(&p) {
            has_doc = true;
            break;
        }
        if p.is_dir() {
            if let Ok(sub) = std::fs::read_dir(&p) {
                for s in sub.flatten() {
                    if s.path().is_file() && is_doc_ext(&s.path()) {
                        has_doc = true;
                        break;
                    }
                }
            }
            if has_doc {
                break;
            }
        }
    }
    has_doc || !any_visible
}

pub fn is_doc_ext(p: &Path) -> bool {
    p.extension().and_then(OsStr::to_str).is_some_and(|e| DOC_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

// ---------------- 路径校验与文档树 ----------------

/// 校验并拼接项目内的相对路径，防目录穿越和符号链接逃逸
pub fn resolve_doc_path(project: &Path, rel: &str) -> R<(PathBuf, String)> {
    if !project.is_dir() {
        return Err(LocalError::not_found().with("path", project.display().to_string()));
    }
    let norm = rel.trim().replace('\\', "/");
    let norm = norm.trim_start_matches('/');
    if norm.is_empty() || norm.contains('\0') {
        return Err(LocalError::invalid("path", "invalid"));
    }
    let mut parts = Vec::new();
    for comp in Path::new(norm).components() {
        match comp {
            Component::Normal(s) => {
                let seg = s.to_string_lossy();
                if seg.is_empty() || seg == "." || seg == ".." || seg == ".git" || seg == ".worktree" || seg == "node_modules" {
                    return Err(LocalError::invalid("path", "invalid"));
                }
                parts.push(seg.into_owned());
            }
            _ => return Err(LocalError::invalid("path", "invalid")),
        }
    }
    if parts.is_empty() {
        return Err(LocalError::invalid("path", "invalid"));
    }
    let clean_rel = parts.join("/");
    let root = project.canonicalize().unwrap_or_else(|_| project.to_path_buf());
    let full = root.join(&clean_rel);
    if full.exists() {
        let canon = full.canonicalize().map_err(|_| LocalError::invalid("path", "invalid"))?;
        if !canon.starts_with(&root) {
            return Err(LocalError::invalid("path", "outside_project"));
        }
        return Ok((canon, clean_rel));
    }
    // 文件还不存在时，检查已存在的最近父目录不能逃出项目
    let mut cur = full.parent();
    while let Some(d) = cur {
        if d.exists() {
            let canon = d.canonicalize().map_err(|_| LocalError::invalid("path", "invalid"))?;
            if !canon.starts_with(&root) {
                return Err(LocalError::invalid("path", "outside_project"));
            }
            break;
        }
        cur = d.parent();
    }
    Ok((full, clean_rel))
}

/// 校验并解析文档文件相对路径：禁止隐藏文件/目录（以 `.` 开头）且仅允许文档扩展名（`.md`/`.markdown`/`.mdx`/`.txt`）
pub fn resolve_doc_file(project: &Path, rel: &str) -> R<(PathBuf, String)> {
    let (full, clean_rel) = resolve_doc_path(project, rel)?;
    if clean_rel.split('/').any(|seg| seg.starts_with('.')) {
        return Err(LocalError::invalid("path", "invalid"));
    }
    if !is_doc_ext(&full) {
        return Err(LocalError::invalid("path", "not_doc"));
    }
    Ok((full, clean_rel))
}

/// 安全读取文档文件字节：仅允许常规文档文件，且大小不超过 `textfile::EDIT_MAX`（防大文件/特殊设备导致 OOM）
pub fn read_doc_bytes(full: &Path, clean_rel: &str) -> R<Vec<u8>> {
    use std::io::Read as _;
    if !is_doc_ext(full) {
        return Err(LocalError::invalid("path", "not_doc"));
    }
    let f = std::fs::File::open(full).map_err(|_| LocalError::not_found().with("path", clean_rel.to_string()))?;
    let meta = f.metadata().map_err(|_| LocalError::not_found().with("path", clean_rel.to_string()))?;
    if !meta.is_file() {
        return Err(LocalError::invalid("path", "not_file"));
    }
    let max = crate::textfile::EDIT_MAX;
    if meta.len() > max {
        return Err(LocalError::invalid("path", "too_large"));
    }
    let mut bytes = Vec::with_capacity(meta.len().min(64 * 1024) as usize);
    f.take(max + 1).read_to_end(&mut bytes).map_err(|_| LocalError::not_found().with("path", clean_rel.to_string()))?;
    if bytes.len() as u64 > max {
        return Err(LocalError::invalid("path", "too_large"));
    }
    Ok(bytes)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ms: i64,
}

/// 列出项目内的文档文件（`.md`、`.markdown`、`.mdx`、`.txt`），隐藏 `.git`、`node_modules`、`.worktree` 和隐藏目录
pub fn list_doc_tree(project: &Path) -> R<Vec<DocEntry>> {
    if !project.is_dir() {
        return Err(LocalError::not_found().with("path", project.display().to_string()));
    }
    let mut files = Vec::new();
    let mut dirs_with_docs: HashSet<String> = HashSet::new();
    walk_docs(project, project, 0, &mut files, &mut dirs_with_docs);
    let mut entries: Vec<DocEntry> = dirs_with_docs
        .into_iter()
        .map(|rel| {
            let full = project.join(&rel);
            let mtime = std::fs::metadata(&full).map(|m| crate::textfile::mtime_ms(&m)).unwrap_or(0);
            let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
            DocEntry { path: rel, name, is_dir: true, size: 0, mtime_ms: mtime }
        })
        .collect();
    entries.extend(files);
    entries.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
    Ok(entries)
}

fn walk_docs(root: &Path, dir: &Path, depth: usize, out: &mut Vec<DocEntry>, dirs_with_docs: &mut HashSet<String>) {
    if depth > MAX_TREE_DEPTH || out.len() >= MAX_TREE_ENTRIES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<_> = rd.flatten().collect();
    items.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for entry in items {
        if out.len() >= MAX_TREE_ENTRIES {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || HIDDEN_DIRS.iter().any(|d| *d == name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let full = entry.path();
        if ft.is_dir() {
            walk_docs(root, &full, depth + 1, out, dirs_with_docs);
        } else if ft.is_file() && is_doc_ext(&full) {
            let Ok(rel) = full.strip_prefix(root) else { continue };
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            let meta = entry.metadata().ok();
            let size = meta.as_ref().map_or(0, |m| m.len());
            let mtime_ms = meta.as_ref().map_or(0, crate::textfile::mtime_ms);
            // 记录所有祖先目录
            let mut cur = rel.parent();
            while let Some(p) = cur {
                let s = p.to_string_lossy().replace('\\', "/");
                if s.is_empty() {
                    break;
                }
                dirs_with_docs.insert(s);
                cur = p.parent();
            }
            out.push(DocEntry { path: rel_s, name, is_dir: false, size, mtime_ms });
        }
    }
}

// ---------------- 段落切分与改动定位 ----------------

/// 把 Markdown 文本按顶层块（标题、段落、代码块、列表、引用、表格、分隔线）切分，对应 `<article class="md">` 的直接子元素顺序
pub fn split_markdown_blocks(text: &str) -> Vec<String> {
    let norm = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut cur_kind: u8 = 0; // 0=none, 1=para, 2=list, 3=quote, 4=table

    let flush = |blocks: &mut Vec<String>, cur: &mut Vec<&str>, cur_kind: &mut u8| {
        if !cur.is_empty() {
            blocks.push(cur.join("\n"));
            cur.clear();
        }
        *cur_kind = 0;
    };

    for line in norm.lines() {
        let trimmed = line.trim();
        if let Some((fch, flen)) = fence {
            cur.push(line);
            let close_len = trimmed.chars().take_while(|&c| c == fch).count();
            if close_len >= flen && trimmed[close_len..].trim().is_empty() {
                flush(&mut blocks, &mut cur, &mut cur_kind);
                fence = None;
            }
            continue;
        }
        // 代码围栏开始
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fch = trimmed.chars().next().unwrap();
            let flen = trimmed.chars().take_while(|&c| c == fch).count();
            if flen >= 3 {
                flush(&mut blocks, &mut cur, &mut cur_kind);
                fence = Some((fch, flen));
                cur.push(line);
                continue;
            }
        }
        if trimmed.is_empty() {
            flush(&mut blocks, &mut cur, &mut cur_kind);
            continue;
        }
        // ATX 标题：独立成块
        if is_atx_heading(trimmed) {
            flush(&mut blocks, &mut cur, &mut cur_kind);
            blocks.push(line.to_string());
            continue;
        }
        // 水平分隔线（不在表格里时）
        if cur_kind != 4 && is_thematic_break(trimmed) {
            flush(&mut blocks, &mut cur, &mut cur_kind);
            blocks.push(line.to_string());
            continue;
        }
        let kind = if trimmed.starts_with('>') {
            3
        } else if is_list_line(trimmed) {
            2
        } else if trimmed.starts_with('|') || (trimmed.contains('|') && cur_kind == 4) {
            4
        } else {
            1
        };
        if cur_kind != 0 && cur_kind != kind {
            // 列表项续行或表格第二行（`|---|`）继续留在同一块
            let list_cont = cur_kind == 2 && (line.starts_with("  ") || line.starts_with('\t'));
            let table_start = cur_kind == 1 && kind == 4 && trimmed.starts_with('|');
            if !list_cont && !table_start {
                flush(&mut blocks, &mut cur, &mut cur_kind);
            }
        }
        if cur_kind == 0 {
            cur_kind = kind;
        }
        cur.push(line);
    }
    flush(&mut blocks, &mut cur, &mut cur_kind);
    blocks
}

fn is_atx_heading(s: &str) -> bool {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && s.as_bytes().get(hashes).is_some_and(|&b| b == b' ' || b == b'\t')
}

fn is_thematic_break(s: &str) -> bool {
    let no_sp: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if no_sp.len() < 3 {
        return false;
    }
    let ch = no_sp.chars().next().unwrap();
    matches!(ch, '-' | '*' | '_') && no_sp.chars().all(|c| c == ch)
}

fn is_list_line(s: &str) -> bool {
    if s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ") {
        return true;
    }
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && s.as_bytes().get(digits) == Some(&b'.') && s.as_bytes().get(digits + 1) == Some(&b' ')
}

/// 比较前后两版 Markdown，返回新版里改动或新增的顶层块索引（0-based）
pub fn changed_paragraph_indices(before: &str, after: &str) -> Vec<usize> {
    let a = split_markdown_blocks(before);
    let b = split_markdown_blocks(after);
    if a == b {
        return vec![];
    }
    if a.is_empty() {
        return (0..b.len()).collect();
    }
    if b.is_empty() {
        return vec![];
    }
    // 块数过多时按位置简化，避免 O(N*M) 内存爆炸
    if a.len().saturating_mul(b.len()) > 250_000 {
        let a_set: HashSet<&str> = a.iter().map(String::as_str).collect();
        return b.iter().enumerate().filter(|(_, s)| !a_set.contains(s.as_str())).map(|(i, _)| i).collect();
    }
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }
    let mut matched = vec![false; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            matched[j] = true;
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    matched.iter().enumerate().filter(|(_, &ok)| !ok).map(|(idx, _)| idx).collect()
}

// ---------------- 成员作者信息 ----------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAuthor {
    pub id: String,
    pub open_id: Option<String>,
    pub name: String,
}

impl MemberAuthor {
    pub fn display_name(&self) -> String {
        let n = self.name.trim();
        if !n.is_empty() {
            return n.to_string();
        }
        if self.id == OWNER {
            return "Owner".to_string();
        }
        self.id.clone()
    }

    pub fn email(&self) -> String {
        let local = self.open_id.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(&self.id);
        format!("{local}@looklook")
    }

    pub fn from_caller(caller: &Caller) -> Self {
        Self { id: caller.member.id.clone(), open_id: caller.member.open_id.clone(), name: caller.member.name.clone() }
    }
}

/// 从 `members` 表查成员信息（用于 Chat 后台任务，不依赖 `Members` 句柄）
pub fn lookup_author(store: &Store, member_id: &str) -> MemberAuthor {
    let row = store
        .with(|c| {
            c.query_row("SELECT id, open_id, name FROM members WHERE id=?1", [member_id], |r| {
                Ok(MemberAuthor { id: r.get(0)?, open_id: r.get(1)?, name: r.get(2)? })
            })
            .optional()
        })
        .ok()
        .flatten();
    if let Some(a) = row {
        return a;
    }
    if member_id != OWNER {
        return MemberAuthor { id: member_id.to_string(), open_id: Some(member_id.to_string()), name: member_id.to_string() };
    }
    MemberAuthor { id: OWNER.to_string(), open_id: None, name: "Owner".to_string() }
}

// ---------------- Git 辅助与自动提交 ----------------

fn git_ok(dir: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> R<String> {
    let out = run_env(dir, args, env, GIT_TIMEOUT)?;
    if !out.status.success() {
        return Err(failed(&out));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn author_env(author: &MemberAuthor) -> (String, String) {
    (author.display_name(), author.email())
}

fn is_valid_rev(rev: &str) -> bool {
    let r = rev.trim();
    !r.is_empty() && r.len() <= 80 && !r.starts_with('-') && r.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '^' | '~' | '_' | '-' | '.'))
}

/// 抽取第一句话，截断到 ~72 字符
pub fn first_sentence(prompt: &str) -> String {
    let cleaned = strip_context_blocks(prompt);
    let line = cleaned.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.is_empty() {
        return "更新文档".to_string();
    }
    let mut end = line.len();
    for (idx, ch) in line.char_indices() {
        if matches!(ch, '。' | '！' | '？' | '!' | '?') || (ch == '.' && line[idx + 1..].starts_with(' ')) {
            end = idx + ch.len_utf8();
            break;
        }
    }
    let sentence = line[..end].trim();
    let count = sentence.chars().count();
    if count <= SUBJECT_MAX_CHARS {
        sentence.to_string()
    } else {
        let mut s: String = sentence.chars().take(SUBJECT_MAX_CHARS - 1).collect();
        s.push('…');
        s
    }
}

fn strip_context_blocks(s: &str) -> String {
    let mut out = s.to_string();
    while let Some(start) = out.find("<looklook-context") {
        if let Some(end_rel) = out[start..].find("</looklook-context>") {
            let end = start + end_rel + "</looklook-context>".len();
            out.replace_range(start..end, "");
        } else {
            break;
        }
    }
    out
}

fn format_commit_message(subject: &str, engine: &str, member_id: &str, files: &[String]) -> String {
    let files_str = files.join(", ");
    format!("{subject}\n\nLooklook-Engine: {engine}\nLooklook-Member: {member_id}\nLooklook-Files: {files_str}\n")
}

/// 解析 `git status --porcelain -z` 里的改动文件路径
fn status_changed_files(dir: &Path) -> R<Vec<String>> {
    let raw = git_ok(dir, &["status", "--porcelain", "-z", "--untracked-files=all"], &[])?;
    let mut out = Vec::new();
    let mut it = raw.split('\0').filter(|s| !s.is_empty());
    while let Some(rec) = it.next() {
        if rec.len() < 4 {
            continue;
        }
        let xy = &rec[..2];
        let path = &rec[3..];
        if xy.starts_with('R') || xy.starts_with('C') {
            // rename/copy 后面跟一条原路径，跳过它
            let _ = it.next();
        }
        if !path.is_empty() && !path.starts_with(".looklook-imports/") {
            out.push(path.to_string());
        }
    }
    Ok(out)
}

fn has_head(dir: &Path) -> bool {
    run_env(dir, &["rev-parse", "--verify", "-q", "HEAD"], &[], GIT_TIMEOUT).is_ok_and(|o| o.status.success())
}

fn git_show_text(dir: &Path, rev: &str, rel_path: &str) -> Option<String> {
    let spec = format!("{rev}:{rel_path}");
    let out = run_env(dir, &["show", &spec], &[], GIT_TIMEOUT).ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 确保文档目录已经有 git 仓库；若刚 `git init` 且目录里原本就有文件，可选拍一条初始提交作对比基准
fn ensure_repo_locked(dir: &Path, author: &MemberAuthor, commit_existing: bool) -> R<()> {
    if dir.join(".git").exists() {
        return Ok(());
    }
    git_ok(dir, &["init", "-q"], &[])?;
    // 标记为看看文档空间自动初始化的仓库，后续即使没写进 project_docs_cfg 也认得出来
    let _ = std::fs::write(dir.join(".git").join("looklook-docs"), "1\n");
    // 忽略临时导入目录
    let gi = dir.join(".gitignore");
    if !gi.exists() {
        let _ = std::fs::write(&gi, ".looklook-imports/\n");
    }
    if commit_existing {
        let files = status_changed_files(dir)?;
        if !files.is_empty() {
            let (name, email) = author_env(author);
            let env = [
                ("GIT_AUTHOR_NAME", OsStr::new(&name)),
                ("GIT_AUTHOR_EMAIL", OsStr::new(&email)),
                ("GIT_COMMITTER_NAME", OsStr::new(&name)),
                ("GIT_COMMITTER_EMAIL", OsStr::new(&email)),
            ];
            git_ok(dir, &["add", "-A"], &env)?;
            let msg = format_commit_message("初始化文档空间", "init", &author.id, &files);
            let _ = git_ok(dir, &["commit", "-q", "-m", &msg], &env);
        }
    }
    Ok(())
}

/// 一轮对话开始前：如果是文档模式且还没有 git 仓库，先 `git init` 并把已有文档做初始提交，这样 AI 第一轮改动也能精准高亮段落
pub fn ensure_initialized_before_turn(store: &Store, project: &Path, member_id: &str) -> R<bool> {
    if !is_doc_mode(store, project) {
        return Ok(false);
    }
    let _busy = DOC_GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if project.join(".git").exists() && has_head(project) {
        return Ok(false);
    }
    let author = lookup_author(store, member_id);
    ensure_repo_locked(project, &author, true)?;
    Ok(true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LastEditInfo {
    pub commit: String,
    pub short: String,
    pub member_id: String,
    pub author_name: String,
    pub engine: String,
    pub prompt: String,
    pub timestamp_ms: i64,
    pub changed_blocks: usize,
    pub changed_paragraphs: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoCommitResult {
    pub commit: String,
    pub short: String,
    pub files: Vec<String>,
    pub author_name: String,
    pub member_id: String,
    pub engine: String,
    pub prompt: String,
    pub timestamp_ms: i64,
}

fn save_last_edit(store: &Store, project: &Path, rel_path: &str, info: &LastEditInfo) -> R<()> {
    ensure_tables(store)?;
    let key = members::project_key(&project.to_string_lossy());
    let paras = serde_json::to_string(&info.changed_paragraphs).unwrap_or_else(|_| "[]".into());
    store
        .with(|c| {
            c.execute(
                "INSERT INTO doc_last_edits(project, rel_path, commit_sha, member_id, author_name, engine, prompt, timestamp_ms, changed_blocks, changed_paragraphs)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                 ON CONFLICT(project, rel_path) DO UPDATE SET
                    commit_sha=excluded.commit_sha, member_id=excluded.member_id, author_name=excluded.author_name,
                    engine=excluded.engine, prompt=excluded.prompt, timestamp_ms=excluded.timestamp_ms,
                    changed_blocks=excluded.changed_blocks, changed_paragraphs=excluded.changed_paragraphs",
                params![
                    key,
                    rel_path,
                    info.commit,
                    info.member_id,
                    info.author_name,
                    info.engine,
                    info.prompt,
                    info.timestamp_ms,
                    info.changed_blocks as i64,
                    paras
                ],
            )
        })
        .map_err(LocalError::from)?;
    Ok(())
}

/// 查某篇文档最近一次改动的摘要（含高亮段落索引）
pub fn get_last_edit(store: &Store, project: &Path, rel_path: &str) -> Option<LastEditInfo> {
    let _ = ensure_tables(store);
    let key = members::project_key(&project.to_string_lossy());
    store
        .with(|c| {
            c.query_row(
                "SELECT commit_sha, member_id, author_name, engine, prompt, timestamp_ms, changed_blocks, changed_paragraphs
                 FROM doc_last_edits WHERE project=?1 AND rel_path=?2",
                params![key, rel_path],
                |r| {
                    let commit: String = r.get(0)?;
                    let short: String = commit.chars().take(8).collect();
                    let paras_raw: String = r.get(7)?;
                    let changed_paragraphs: Vec<usize> = serde_json::from_str(&paras_raw).unwrap_or_default();
                    Ok(LastEditInfo {
                        commit,
                        short,
                        member_id: r.get(1)?,
                        author_name: r.get(2)?,
                        engine: r.get(3)?,
                        prompt: r.get(4)?,
                        timestamp_ms: r.get(5)?,
                        changed_blocks: r.get::<_, i64>(6)?.max(0) as usize,
                        changed_paragraphs,
                    })
                },
            )
            .optional()
        })
        .ok()
        .flatten()
}

/// AI 一轮结束时自动提交文档改动（仅在文档模式项目里生效；普通代码仓库直接返回 `Ok(None)`）
pub fn auto_commit_turn(store: &Store, project: &Path, member_id: &str, engine: &str, prompt: &str) -> R<Option<AutoCommitResult>> {
    if !is_doc_mode(store, project) {
        return Ok(None);
    }
    let _busy = DOC_GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let author = lookup_author(store, member_id);
    ensure_repo_locked(project, &author, false)?;

    let files = status_changed_files(project)?;
    if files.is_empty() {
        return Ok(None);
    }

    let head_exists = has_head(project);
    let mut befores: Vec<(String, String)> = Vec::new();
    for f in &files {
        let before = if head_exists { git_show_text(project, "HEAD", f).unwrap_or_default() } else { String::new() };
        befores.push((f.clone(), before));
    }

    let subject = first_sentence(prompt);
    let engine_tag = if engine.trim().is_empty() { "claude" } else { engine.trim() };
    let msg = format_commit_message(&subject, engine_tag, &author.id, &files);
    let (name, email) = author_env(&author);
    let env = [
        ("GIT_AUTHOR_NAME", OsStr::new(&name)),
        ("GIT_AUTHOR_EMAIL", OsStr::new(&email)),
        ("GIT_COMMITTER_NAME", OsStr::new(&name)),
        ("GIT_COMMITTER_EMAIL", OsStr::new(&email)),
    ];

    git_ok(project, &["add", "-A"], &env)?;
    // 可能只有被 .gitignore 忽略的改动
    let staged = git_ok(project, &["diff", "--cached", "--name-only"], &env)?;
    if staged.trim().is_empty() {
        return Ok(None);
    }
    git_ok(project, &["commit", "-q", "-m", &msg], &env)?;
    let commit = git_ok(project, &["rev-parse", "HEAD"], &[])?.trim().to_string();
    let short: String = commit.chars().take(8).collect();
    let now = crate::util::system_ms();

    for (rel, before) in &befores {
        let after = std::fs::read_to_string(project.join(rel)).unwrap_or_default();
        let paras = changed_paragraph_indices(before, &after);
        let blocks = if paras.is_empty() && before != &after { 1 } else { paras.len() };
        let info = LastEditInfo {
            commit: commit.clone(),
            short: short.clone(),
            member_id: author.id.clone(),
            author_name: name.clone(),
            engine: engine_tag.to_string(),
            prompt: subject.clone(),
            timestamp_ms: now,
            changed_blocks: blocks,
            changed_paragraphs: paras,
        };
        let _ = save_last_edit(store, project, rel, &info);
    }

    Ok(Some(AutoCommitResult {
        commit,
        short,
        files,
        author_name: name,
        member_id: author.id,
        engine: engine_tag.to_string(),
        prompt: subject,
        timestamp_ms: now,
    }))
}

// ---------------- 手改文档 ----------------

#[derive(Debug, Clone, Serialize)]
pub struct WriteDocResult {
    pub path: String,
    pub mtime_ms: i64,
    pub commit: Option<String>,
    pub last_edit: Option<LastEditInfo>,
}

/// 手改保存文档；文档模式下以当前操作者为作者自动提交
pub fn write_doc_file(store: &Store, project: &Path, rel_path: &str, content: &str, caller: &Caller) -> R<WriteDocResult> {
    let (full, clean_rel) = resolve_doc_file(project, rel_path)?;
    let _busy = DOC_GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = std::fs::read_to_string(&full).unwrap_or_default();
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&full, content.as_bytes())?;
    let mtime_ms = std::fs::metadata(&full).map(|m| crate::textfile::mtime_ms(&m)).unwrap_or_else(|_| crate::util::system_ms());

    if !is_doc_mode(store, project) {
        return Ok(WriteDocResult { path: clean_rel, mtime_ms, commit: None, last_edit: None });
    }

    let author = MemberAuthor::from_caller(caller);
    ensure_repo_locked(project, &author, false)?;
    let (name, email) = author_env(&author);
    let env = [
        ("GIT_AUTHOR_NAME", OsStr::new(&name)),
        ("GIT_AUTHOR_EMAIL", OsStr::new(&email)),
        ("GIT_COMMITTER_NAME", OsStr::new(&name)),
        ("GIT_COMMITTER_EMAIL", OsStr::new(&email)),
    ];
    git_ok(project, &["add", "--", &clean_rel], &env)?;
    let staged = git_ok(project, &["diff", "--cached", "--name-only", "--", &clean_rel], &env)?;
    if staged.trim().is_empty() {
        let last = get_last_edit(store, project, &clean_rel);
        return Ok(WriteDocResult { path: clean_rel, mtime_ms, commit: last.as_ref().map(|l| l.commit.clone()), last_edit: last });
    }
    let subject = format!("手动编辑 {clean_rel}");
    let msg = format_commit_message(&subject, "manual", &author.id, &[clean_rel.clone()]);
    git_ok(project, &["commit", "-q", "-m", &msg, "--", &clean_rel], &env)?;
    let commit = git_ok(project, &["rev-parse", "HEAD"], &[])?.trim().to_string();
    let short: String = commit.chars().take(8).collect();
    let now = crate::util::system_ms();
    let paras = changed_paragraph_indices(&before, content);
    let blocks = if paras.is_empty() && before != content { 1 } else { paras.len() };
    let info = LastEditInfo {
        commit: commit.clone(),
        short,
        member_id: author.id,
        author_name: name,
        engine: "manual".to_string(),
        prompt: subject,
        timestamp_ms: now,
        changed_blocks: blocks,
        changed_paragraphs: paras,
    };
    let _ = save_last_edit(store, project, &clean_rel, &info);
    Ok(WriteDocResult { path: clean_rel, mtime_ms, commit: Some(commit), last_edit: Some(info) })
}

// ---------------- 版本历史、对比与回退 ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocHistoryEntry {
    pub commit: String,
    pub short: String,
    pub member_id: String,
    pub author_name: String,
    pub engine: String,
    pub prompt: String,
    pub timestamp_ms: i64,
    pub changed_blocks: usize,
    pub files: Vec<String>,
}

fn parse_trailers(body: &str, author_email: &str) -> (String, String, Vec<String>) {
    let mut engine = String::new();
    let mut member_id = String::new();
    let mut files = Vec::new();
    for line in body.lines() {
        let l = line.trim();
        if let Some(v) = l.strip_prefix("Looklook-Engine:") {
            engine = v.trim().to_string();
        } else if let Some(v) = l.strip_prefix("Looklook-Member:") {
            member_id = v.trim().to_string();
        } else if let Some(v) = l.strip_prefix("Looklook-Files:") {
            files = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
    }
    if member_id.is_empty() {
        if let Some(local) = author_email.strip_suffix("@looklook") {
            member_id = local.to_string();
        }
    }
    (engine, member_id, files)
}

/// 解析某篇文档的版本历史（人话格式：谁、何时、用哪个引擎、说了什么、改了几处）
pub fn doc_history(project: &Path, rel_path: &str, limit: usize) -> R<Vec<DocHistoryEntry>> {
    let (_, clean_rel) = resolve_doc_file(project, rel_path)?;
    if !project.join(".git").exists() || !has_head(project) {
        return Ok(vec![]);
    }
    let lim = limit.clamp(1, 100).to_string();
    let raw = git_ok(
        project,
        &["log", "-n", &lim, "--follow", "--format=%x1e%H%x1f%h%x1f%an%x1f%ae%x1f%at%x1f%s%x1f%b%x1d", "-p", "--unified=0", "--", &clean_rel],
        &[],
    )?;
    let mut out = Vec::new();
    for rec in raw.split('\x1e').filter(|s| !s.trim().is_empty()) {
        let (meta_part, patch_part) = match rec.split_once('\x1d') {
            Some((m, p)) => (m, p),
            None => (rec, ""),
        };
        let fields: Vec<&str> = meta_part.split('\x1f').collect();
        if fields.len() < 7 {
            continue;
        }
        let commit = fields[0].trim().to_string();
        let short = fields[1].trim().to_string();
        let author_name = fields[2].trim().to_string();
        let author_email = fields[3].trim();
        let ts_sec: i64 = fields[4].trim().parse().unwrap_or(0);
        let prompt = fields[5].trim().to_string();
        let body = fields[6];
        let (engine, member_id, mut files) = parse_trailers(body, author_email);
        if files.is_empty() {
            files.push(clean_rel.clone());
        }
        let hunks = patch_part.lines().filter(|l| l.starts_with("@@ ")).count();
        out.push(DocHistoryEntry {
            commit,
            short,
            member_id,
            author_name,
            engine,
            prompt,
            timestamp_ms: ts_sec * 1000,
            changed_blocks: hunks,
            files,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocDiff {
    pub commit: String,
    pub short: String,
    pub rel_path: String,
    pub diff: String,
    pub truncated: bool,
    pub before: String,
    pub after: String,
    pub changed_paragraphs: Vec<usize>,
    pub author_name: String,
    pub member_id: String,
    pub engine: String,
    pub prompt: String,
    pub timestamp_ms: i64,
}

/// 查某个提交里这篇文档的对比（统一 diff + 前后全文 + 改动段落索引）
pub fn doc_diff(project: &Path, rel_path: &str, commit: &str) -> R<DocDiff> {
    let (_, clean_rel) = resolve_doc_file(project, rel_path)?;
    if !is_valid_rev(commit) {
        return Err(LocalError::invalid("commit", "invalid"));
    }
    if !project.join(".git").exists() {
        return Err(LocalError::new("GIT_NOT_REPO"));
    }
    let meta_raw = git_ok(project, &["show", "-s", "--format=%H%x1f%h%x1f%an%x1f%ae%x1f%at%x1f%s%x1f%b", commit], &[])?;
    let fields: Vec<&str> = meta_raw.split('\x1f').collect();
    if fields.len() < 7 {
        return Err(LocalError::not_found());
    }
    let full_sha = fields[0].trim().to_string();
    let short = fields[1].trim().to_string();
    let author_name = fields[2].trim().to_string();
    let author_email = fields[3].trim();
    let ts_sec: i64 = fields[4].trim().parse().unwrap_or(0);
    let prompt = fields[5].trim().to_string();
    let (engine, member_id, _) = parse_trailers(fields[6], author_email);

    let after = git_show_text(project, &full_sha, &clean_rel).unwrap_or_default();
    let parent_rev = format!("{full_sha}^");
    let has_parent = run_env(project, &["rev-parse", "--verify", "-q", &parent_rev], &[], GIT_TIMEOUT).is_ok_and(|o| o.status.success());
    let before = if has_parent { git_show_text(project, &parent_rev, &clean_rel).unwrap_or_default() } else { String::new() };
    let diff_out = if has_parent {
        run_env(project, &["diff", "--no-ext-diff", &parent_rev, &full_sha, "--", &clean_rel], &[], GIT_TIMEOUT)?
    } else {
        run_env(project, &["show", "--format=", "--patch", &full_sha, "--", &clean_rel], &[], GIT_TIMEOUT)?
    };
    let capped = cap(&diff_out.stdout);
    let changed_paragraphs = changed_paragraph_indices(&before, &after);

    Ok(DocDiff {
        commit: full_sha,
        short,
        rel_path: clean_rel,
        diff: capped.text,
        truncated: capped.truncated,
        before,
        after,
        changed_paragraphs,
        author_name,
        member_id,
        engine,
        prompt,
        timestamp_ms: ts_sec * 1000,
    })
}

/// 回退文档到指定提交：恢复内容并新建一条提交（作者 = caller），不改写历史
pub fn doc_rollback(store: &Store, project: &Path, rel_path: &str, commit: &str, caller: &Caller) -> R<(DocHistoryEntry, String, i64)> {
    let (full_path, clean_rel) = resolve_doc_file(project, rel_path)?;
    if !is_valid_rev(commit) {
        return Err(LocalError::invalid("commit", "invalid"));
    }
    if !project.join(".git").exists() {
        return Err(LocalError::new("GIT_NOT_REPO"));
    }
    let _busy = DOC_GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let full_sha = git_ok(project, &["rev-parse", "--verify", commit], &[])?.trim().to_string();
    let target_short: String = full_sha.chars().take(8).collect();
    let spec = format!("{full_sha}:{clean_rel}");
    let out = run_env(project, &["show", &spec], &[], GIT_TIMEOUT)?;
    if !out.status.success() {
        return Err(LocalError::not_found().with("path", clean_rel));
    }
    let target_bytes = out.stdout;
    let target_text = String::from_utf8_lossy(&target_bytes).into_owned();
    let before = std::fs::read_to_string(&full_path).unwrap_or_default();

    if let Some(parent) = full_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&full_path, &target_bytes)?;
    let mtime_ms = std::fs::metadata(&full_path).map(|m| crate::textfile::mtime_ms(&m)).unwrap_or_else(|_| crate::util::system_ms());

    let author = MemberAuthor::from_caller(caller);
    let (name, email) = author_env(&author);
    let env = [
        ("GIT_AUTHOR_NAME", OsStr::new(&name)),
        ("GIT_AUTHOR_EMAIL", OsStr::new(&email)),
        ("GIT_COMMITTER_NAME", OsStr::new(&name)),
        ("GIT_COMMITTER_EMAIL", OsStr::new(&email)),
    ];
    git_ok(project, &["add", "--", &clean_rel], &env)?;
    let subject = format!("回退 {clean_rel} 到 {target_short}");
    let msg = format_commit_message(&subject, "rollback", &author.id, &[clean_rel.clone()]);
    // 允许即便内容和当前一致也记一条显式回退提交（或者只当有变化时提交；--allow-empty 保证回退动作总有明确提交记录）
    git_ok(project, &["commit", "-q", "--allow-empty", "-m", &msg], &env)?;
    let new_sha = git_ok(project, &["rev-parse", "HEAD"], &[])?.trim().to_string();
    let new_short: String = new_sha.chars().take(8).collect();
    let now = crate::util::system_ms();
    let paras = changed_paragraph_indices(&before, &target_text);
    let blocks = if paras.is_empty() && before != target_text { 1 } else { paras.len() };

    let info = LastEditInfo {
        commit: new_sha.clone(),
        short: new_short.clone(),
        member_id: author.id.clone(),
        author_name: name.clone(),
        engine: "rollback".to_string(),
        prompt: subject.clone(),
        timestamp_ms: now,
        changed_blocks: blocks,
        changed_paragraphs: paras,
    };
    let _ = save_last_edit(store, project, &clean_rel, &info);

    let entry = DocHistoryEntry {
        commit: new_sha,
        short: new_short,
        member_id: author.id,
        author_name: name,
        engine: "rollback".to_string(),
        prompt: subject,
        timestamp_ms: now,
        changed_blocks: blocks,
        files: vec![clean_rel],
    };
    Ok((entry, target_text, mtime_ms))
}

// ---------------- 实时只读文档分享 ----------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocShare {
    pub token: String,
    pub project: String,
    pub rel_path: String,
    pub title: String,
    pub created_by: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedDocContent {
    pub token: String,
    pub title: String,
    pub rel_path: String,
    pub content: String,
    pub mtime_ms: i64,
    pub created_at: i64,
}

fn share_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DocShare> {
    Ok(DocShare {
        token: r.get(0)?,
        project: r.get(1)?,
        rel_path: r.get(2)?,
        title: r.get(3)?,
        created_by: r.get(4)?,
        created_at: r.get(5)?,
    })
}

/// 生成实时只读分享链接（同一篇文档可建多个或复用；这里每次新建独立令牌，方便单独撤销）
pub fn create_share(store: &Store, project: &Path, rel_path: &str, title: Option<&str>, created_by: &str) -> R<DocShare> {
    ensure_tables(store)?;
    let (full, clean_rel) = resolve_doc_file(project, rel_path)?;
    if !full.is_file() {
        return Err(LocalError::not_found().with("path", clean_rel));
    }
    let token = data_encoding::BASE64URL_NOPAD.encode(&crate::util::random_bytes::<16>());
    let proj_key = members::project_key(&project.to_string_lossy());
    let title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| clean_rel.rsplit('/').next().unwrap_or(&clean_rel).to_string());
    let now = crate::util::system_ms();
    let share = DocShare {
        token: token.clone(),
        project: proj_key,
        rel_path: clean_rel,
        title,
        created_by: created_by.to_string(),
        created_at: now,
    };
    store
        .with(|c| {
            c.execute(
                "INSERT INTO doc_shares(token, project, rel_path, title, created_by, created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![share.token, share.project, share.rel_path, share.title, share.created_by, share.created_at],
            )
        })
        .map_err(LocalError::from)?;
    Ok(share)
}

pub fn list_shares(store: &Store, project: &Path, rel_path: Option<&str>) -> R<Vec<DocShare>> {
    ensure_tables(store)?;
    let proj_key = members::project_key(&project.to_string_lossy());
    let rel_clean = rel_path.map(|s| s.trim().replace('\\', "/").trim_start_matches('/').to_string()).filter(|s| !s.is_empty());
    store
        .with(|c| {
            if let Some(rel) = rel_clean {
                let mut st = c.prepare("SELECT token,project,rel_path,title,created_by,created_at FROM doc_shares WHERE project=?1 AND rel_path=?2 ORDER BY created_at DESC")?;
                let rows = st.query_map(params![proj_key, rel], share_row)?.collect::<rusqlite::Result<Vec<_>>>();
                rows
            } else {
                let mut st = c.prepare("SELECT token,project,rel_path,title,created_by,created_at FROM doc_shares WHERE project=?1 ORDER BY created_at DESC")?;
                let rows = st.query_map([proj_key], share_row)?.collect::<rusqlite::Result<Vec<_>>>();
                rows
            }
        })
        .map_err(LocalError::from)
}

pub fn get_share(store: &Store, token: &str) -> R<Option<DocShare>> {
    ensure_tables(store)?;
    store
        .with(|c| {
            c.query_row("SELECT token,project,rel_path,title,created_by,created_at FROM doc_shares WHERE token=?1", [token], share_row).optional()
        })
        .map_err(LocalError::from)
}

pub fn revoke_share(store: &Store, token: &str) -> R<bool> {
    ensure_tables(store)?;
    let n = store.with(|c| c.execute("DELETE FROM doc_shares WHERE token=?1", [token])).map_err(LocalError::from)?;
    Ok(n > 0)
}

/// 公开只读读取分享文档：每次直接从磁盘现读，源文件一改、分享页立刻更新
pub fn read_shared_doc(store: &Store, token: &str) -> R<SharedDocContent> {
    let share = get_share(store, token)?.ok_or_else(LocalError::not_found)?;
    let project = PathBuf::from(&share.project);
    let (full, clean_rel) = resolve_doc_file(&project, &share.rel_path)?;
    let bytes = read_doc_bytes(&full, &clean_rel)?;
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let mtime_ms = std::fs::metadata(&full).map(|m| crate::textfile::mtime_ms(&m)).unwrap_or(0);
    Ok(SharedDocContent {
        token: share.token,
        title: share.title,
        rel_path: clean_rel,
        content,
        mtime_ms,
        created_at: share.created_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::members::{Member, Role, Source};

    fn test_caller(id: &str, open_id: Option<&str>, name: &str, role: Role) -> Caller {
        Caller::internal(
            Member {
                id: id.into(),
                open_id: open_id.map(String::from),
                name: name.into(),
                avatar: String::new(),
                role,
                source: Source::Invite,
                joined_at: 0,
                groups: vec![],
            },
            false,
        )
    }

    #[test]
    fn doc_mode_auto_detect_and_override() {
        let store = Store::memory().unwrap();
        // 含 .md 的普通目录 → 自动识别为文档模式
        let doc_dir = tempfile::tempdir().unwrap();
        std::fs::write(doc_dir.path().join("prd.md"), "# PRD\n").unwrap();
        assert!(is_doc_mode(&store, doc_dir.path()));

        // 代码仓库（Cargo.toml / package.json）→ 不是文档模式
        let code_dir = tempfile::tempdir().unwrap();
        std::fs::write(code_dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        std::fs::write(code_dir.path().join("README.md"), "# hi\n").unwrap();
        assert!(!is_doc_mode(&store, code_dir.path()));

        // 显式覆盖
        set_doc_mode(&store, code_dir.path(), true).unwrap();
        assert!(is_doc_mode(&store, code_dir.path()));
        set_doc_mode(&store, doc_dir.path(), false).unwrap();
        assert!(!is_doc_mode(&store, doc_dir.path()));
    }

    #[test]
    fn markdown_blocks_and_changed_paragraphs() {
        let before = "# 标题\n\n第一段内容\n\n- 条目一\n- 条目二\n\n```js\nconst a = 1;\n\nconst b = 2;\n```\n\n尾段\n";
        let after = "# 标题\n\n第一段改了\n\n- 条目一\n- 条目二\n\n```js\nconst a = 1;\n\nconst b = 2;\n```\n\n新增一段\n\n尾段\n";
        let blocks_b = split_markdown_blocks(before);
        let blocks_a = split_markdown_blocks(after);
        assert_eq!(blocks_b.len(), 5);
        assert_eq!(blocks_a.len(), 6);
        let changed = changed_paragraph_indices(before, after);
        assert_eq!(changed, vec![1, 4]);
    }

    #[test]
    fn auto_commit_history_diff_and_rollback() {
        if crate::shells::which("git").is_none() {
            return;
        }
        let store = Store::memory().unwrap();
        // 插一个带飞书 open_id 的成员
        store
            .with(|c| {
                c.execute(
                    "INSERT INTO members(id, open_id, name, avatar, role, source, joined_at, groups) VALUES('ou_sunian', 'ou_sunian', '苏念', '', 'member', 'invite', 100, '[]')",
                    [],
                )
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("plan.md"), "# 交付计划\n\n周期四周。\n\n风险可控。\n").unwrap();

        // 第一轮前初始化基线
        assert!(ensure_initialized_before_turn(&store, &root, "ou_sunian").unwrap());
        assert!(root.join(".git").is_dir());

        // AI 修改了 plan.md
        std::fs::write(root.join("plan.md"), "# 交付计划\n\n周期压到两周。\n\n风险可控。\n").unwrap();
        let res = auto_commit_turn(&store, &root, "ou_sunian", "claude", "把交付节奏压到两周。并补充里程碑").unwrap().unwrap();
        assert_eq!(res.author_name, "苏念");
        assert_eq!(res.engine, "claude");
        assert_eq!(res.prompt, "把交付节奏压到两周。");
        assert_eq!(res.files, vec!["plan.md"]);

        // 核对 git author 与 trailer
        let log_meta = git_ok(&root, &["show", "-s", "--format=%an|%ae|%cn|%ce|%B", &res.commit], &[]).unwrap();
        assert!(log_meta.contains("苏念|ou_sunian@looklook|苏念|ou_sunian@looklook|"), "got: {log_meta}");
        assert!(log_meta.contains("Looklook-Engine: claude"));
        assert!(log_meta.contains("Looklook-Member: ou_sunian"));
        assert!(log_meta.contains("Looklook-Files: plan.md"));

        // 核对 last_edit 与高亮段落
        let last = get_last_edit(&store, &root, "plan.md").unwrap();
        assert_eq!(last.changed_paragraphs, vec![1]);
        assert_eq!(last.changed_blocks, 1);

        // 没改动时不重复提交
        assert!(auto_commit_turn(&store, &root, "ou_sunian", "claude", "没改").unwrap().is_none());

        // 版本历史与对比
        let hist = doc_history(&root, "plan.md", 20).unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].engine, "claude");
        assert_eq!(hist[0].author_name, "苏念");
        let diff = doc_diff(&root, "plan.md", &res.commit).unwrap();
        assert!(diff.diff.contains("-周期四周。"));
        assert!(diff.diff.contains("+周期压到两周。"));
        assert_eq!(diff.changed_paragraphs, vec![1]);

        // 回退到初始版本：新建提交，不改写历史
        let initial_sha = hist[1].commit.clone();
        let admin = test_caller("owner", Some("ou_boss"), "老板", Role::Admin);
        let (rb_entry, content, _) = doc_rollback(&store, &root, "plan.md", &initial_sha, &admin).unwrap();
        assert!(content.contains("周期四周。"));
        assert!(rb_entry.prompt.starts_with("回退 plan.md 到 "));
        assert_eq!(rb_entry.author_name, "老板");
        assert_eq!(rb_entry.engine, "rollback");
        let hist2 = doc_history(&root, "plan.md", 20).unwrap();
        assert_eq!(hist2.len(), 3, "回退不能改写历史，应新增一条提交");
    }

    #[test]
    fn never_auto_commit_code_repo() {
        if crate::shells::which("git").is_none() {
            return;
        }
        let store = Store::memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), "{}\n").unwrap();
        std::fs::write(dir.path().join("README.md"), "# code\n").unwrap();
        assert!(auto_commit_turn(&store, dir.path(), OWNER, "claude", "改了 readme").unwrap().is_none());
        assert!(!dir.path().join(".git").exists(), "代码项目不能自动 git init/commit");
    }

    #[test]
    fn tree_hides_git_and_node_modules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join(".worktree/t1")).unwrap();
        std::fs::create_dir_all(root.join("方案")).unwrap();
        std::fs::write(root.join(".git/note.md"), "hidden").unwrap();
        std::fs::write(root.join("node_modules/pkg/README.md"), "hidden").unwrap();
        std::fs::write(root.join(".worktree/t1/a.md"), "hidden").unwrap();
        std::fs::write(root.join(".secret.md"), "hidden").unwrap();
        std::fs::write(root.join("README.md"), "# root").unwrap();
        std::fs::write(root.join("方案/设计.md"), "# design").unwrap();
        std::fs::write(root.join("notes.txt"), "plain").unwrap();
        std::fs::write(root.join("image.png"), b"png").unwrap();

        let entries = list_doc_tree(root).unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"README.md"));
        assert!(paths.contains(&"notes.txt"));
        assert!(paths.contains(&"方案"));
        assert!(paths.contains(&"方案/设计.md"));
        assert!(!paths.iter().any(|p| p.contains(".git") || p.contains("node_modules") || p.contains(".worktree") || p.contains(".secret") || p.contains("image.png")));
    }

    #[test]
    fn live_share_reflects_disk_edits_and_revokes() {
        let store = Store::memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("spec.md"), "# V1\n").unwrap();

        let share = create_share(&store, &root, "spec.md", Some("产品方案"), "owner").unwrap();
        let live1 = read_shared_doc(&store, &share.token).unwrap();
        assert_eq!(live1.content, "# V1\n");
        assert_eq!(live1.title, "产品方案");

        // 改源文件后，分享页立刻读到最新版
        std::fs::write(root.join("spec.md"), "# V2 已更新\n").unwrap();
        let live2 = read_shared_doc(&store, &share.token).unwrap();
        assert_eq!(live2.content, "# V2 已更新\n");

        // 撤销后不可访问
        assert!(revoke_share(&store, &share.token).unwrap());
        assert!(read_shared_doc(&store, &share.token).is_err());
    }

    #[test]
    fn path_traversal_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve_doc_path(dir.path(), "../etc/passwd").is_err());
        assert!(resolve_doc_path(dir.path(), ".git/config").is_err());
        assert!(resolve_doc_path(dir.path(), "a/../../b.md").is_err());
        assert!(resolve_doc_path(dir.path(), "").is_err());
    }
}

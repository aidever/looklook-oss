//! 本设备的技能管理（AI 助手页 → 技能）：列出各 AI 工具在用户级目录里装的技能，看内容，删掉不要的。
//!
//! 只看用户级目录（项目里的 `.claude/skills` 不在这里管）。每个技能是一个带 `SKILL.md` 的子目录：
//!
//! | 根目录 | 谁会读 | 能删 |
//! | --- | --- | --- |
//! | `<Claude 配置目录>/skills` | Claude Code | 能；`synced/` 是 claude.ai 同步的，不列 |
//! | `$CODEX_HOME/skills` | Codex | 能；`.system/` 单独列成“内置”，只能看 |
//! | `~/.agents/skills` | Codex | 能 |
//! | `~/.gemini/config/skills` | Antigravity | 能 |
//! | Claude Code 用户级插件的 `<安装目录>/skills` | Claude Code | 只能看（要删得卸载插件） |
//!
//! 对话页的 /skills 另外带上会话的项目目录（`?instance=`）：从工作目录往上到 Git 仓库根，每一层的 `.claude/skills`
//! （Claude Code）、`.agents/skills`（Codex、Antigravity），只能看
//! （是仓库里的文件，改、删走文件标签或 git）。
//!
//! 同一个技能目录可能出现在几个根下面（软链、公共目录），按真实路径去重，`tools` 里列出所有会用到它的工具。
//! 删除不是真删：挪到 `<数据目录>/skill-trash/<秒>-<序号>/`（`meta.json` 记原位置），7 天后清掉，期间能撤销；
//! 技能本身是软链时只删链接（回收站只记它指向哪）。
//! 接口只认 `根/目录名`，不接受路径，在这里重新拼出来并检查。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::chat::commands::{frontmatter, read_head, valid_name};
use crate::error::LocalError;
use crate::store::Store;

const TRASH: &str = "skill-trash";
const TRASH_KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
/// 团队共享技能目录（`<data_dir>/team-skills/`）
pub const TEAM_DIR: &str = "team-skills";
/// 团队技能元信息（记录是谁分享的）
const TEAM_META: &str = ".meta.json";
/// 项目置顶快捷技能在 Store 里的键
pub const PINS_KEY: &str = "skills.project_pins";
/// 每个项目最多置顶多少个快捷技能
pub const MAX_PROJECT_PINS: usize = 6;
/// 详情里 SKILL.md 最多给这么多
const BODY_MAX: u64 = 256 * 1024;
/// 数文件、列文件时最多看这么多个（技能目录里偶尔会有 node_modules 之类）
const WALK_MAX: usize = 2000;
const LIST_FILES_MAX: usize = 300;

/// 团队共享技能目录路径
pub fn team_dir(home: &Path) -> PathBuf {
    home.join(TEAM_DIR)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    User,
    Team,
    System,
    Plugin,
    /// 会话项目里的（只能看）
    Project,
}

impl Source {
    pub fn scope(self) -> &'static str {
        match self {
            Source::Team => "team",
            Source::Project => "project",
            Source::System => "system",
            Source::Plugin => "plugin",
            Source::User => "personal",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TeamSkillMeta {
    #[serde(default)]
    shared_by: String,
    #[serde(default)]
    shared_at: i64,
}

#[derive(Debug, Clone)]
struct Root {
    /// 接口里的根标识：`claude`、`codex`、`agents`、`agy`、`codex-system`、`agy-builtin`、`plugin.<名字>`
    key: String,
    dir: PathBuf,
    tools: Vec<&'static str>,
    source: Source,
    plugin: Option<String>,
    /// 这些子目录不算技能（claude 的 `synced/`）
    skip: &'static [&'static str],
}

/// 各工具的配置目录（测试里换成临时目录）
#[derive(Debug, Clone)]
struct Dirs {
    claude: PathBuf,
    codex: PathBuf,
    agents: PathBuf,
    /// Antigravity（agy）：`~/.gemini/config`
    agy: PathBuf,
    /// Antigravity（agy）数据目录：`~/.gemini/antigravity-cli`
    agy_data: PathBuf,
    /// 团队共享技能目录（`<data_dir>/team-skills/`）
    team: Option<PathBuf>,
    /// 会话的项目：工作目录往上到 Git 仓库根（含）的每一层，近的在前；不带项目时为空
    project: Vec<PathBuf>,
}

impl Dirs {
    fn real() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Dirs {
            claude: Agent::Claude.dir(),
            codex: Agent::Codex.dir(),
            agents: home.join(".agents"),
            agy: Agent::Agy.dir(),
            agy_data: crate::agents::agy_data_dir(),
            team: None,
            project: vec![],
        }
    }

    fn with_team(mut self, home: &Path) -> Self {
        self.team = Some(team_dir(home));
        self
    }

    /// 带上会话的项目目录
    fn with_project(mut self, workdir: Option<&Path>) -> Self {
        self.project = workdir.map(project_levels).unwrap_or_default();
        self
    }

    fn roots(&self) -> Vec<Root> {
        let user = |key: &str, dir: PathBuf, tools: Vec<&'static str>| Root { key: key.into(), dir, tools, source: Source::User, plugin: None, skip: &[] };
        let mut out = vec![];
        if let Some(td) = &self.team {
            out.push(Root { key: "team".into(), dir: td.clone(), tools: vec!["claude", "codex", "agy"], source: Source::Team, plugin: None, skip: &[] });
        }
        out.extend([
            Root { skip: &["synced"], ..user("claude", self.claude.join("skills"), vec!["claude"]) },
            user("codex", self.codex.join("skills"), vec!["codex"]),
            user("agents", self.agents.join("skills"), vec!["codex"]),
            user("agy", self.agy.join("skills"), vec!["agy"]),
            Root { source: Source::System, ..user("codex-system", self.codex.join("skills").join(".system"), vec!["codex"]) },
            Root { source: Source::System, ..user("agy-builtin", self.agy_data.join("builtin").join("skills"), vec!["agy"]) },
        ]);
        // 项目里的：键带层数（0 = 工作目录），同一个项目每次拼出来一样，详情接口能按键找回来
        for (n, d) in self.project.iter().enumerate() {
            let proj = |key: &str, dir: PathBuf, tools: Vec<&'static str>| Root { source: Source::Project, ..user(&format!("project{n}-{key}"), dir, tools) };
            out.push(proj("claude", d.join(".claude").join("skills"), vec!["claude"]));
            out.push(proj("agents", d.join(".agents").join("skills"), vec!["codex", "agy"]));
        }
        for (name, path) in claude_plugins(&self.claude) {
            out.push(Root {
                key: format!("plugin.{name}"),
                dir: path.join("skills"),
                tools: vec!["claude"],
                source: Source::Plugin,
                plugin: Some(name),
                skip: &[],
            });
        }
        out
    }
}

/// 工作目录往上到 Git 仓库根（有 `.git` 的那层）的每一层；不在仓库里时只有工作目录本身。最多 20 层
fn project_levels(workdir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for d in workdir.ancestors().take(20) {
        out.push(d.to_path_buf());
        if d.join(".git").exists() {
            return out;
        }
    }
    vec![workdir.to_path_buf()]
}

/// Claude Code 用户级装的插件：`plugins/installed_plugins.json` 里 scope 是 user 的（项目级的归项目管）
fn claude_plugins(claude: &Path) -> Vec<(String, PathBuf)> {
    let Ok(text) = std::fs::read_to_string(claude.join("plugins").join("installed_plugins.json")) else { return vec![] };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return vec![] };
    let Some(map) = v.get("plugins").and_then(|p| p.as_object()) else { return vec![] };
    let mut out = vec![];
    for (id, entries) in map {
        let name = id.split('@').next().unwrap_or(id).to_string();
        if name.is_empty() || name.contains(['/', '\\']) {
            continue;
        }
        let user = entries.as_array().into_iter().flatten().find(|e| e.get("scope").and_then(|s| s.as_str()) == Some("user"));
        if let Some(p) = user.and_then(|e| e.get("installPath")).and_then(|p| p.as_str()) {
            if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, PathBuf::from(p)));
            }
        }
    }
    out.sort();
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    /// `根/目录名`
    pub id: String,
    pub name: String,
    pub description: String,
    pub tools: Vec<&'static str>,
    pub source: Source,
    /// 分组范围：`personal` | `team` | `project` | `system` | `plugin`
    pub scope: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    pub path: String,
    /// 技能目录本身是软链
    pub link: bool,
    pub files: usize,
    pub bytes: u64,
    /// 修改时间（毫秒）
    pub mtime: Option<i64>,
    pub deletable: bool,
    /// 看看自己装的（MCP 那张卡片管的“自动 / 先问”）
    pub ours: bool,
}

fn read_team_meta(dir: &Path) -> BTreeMap<String, TeamSkillMeta> {
    std::fs::read_to_string(dir.join(TEAM_META)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_team_meta(dir: &Path, meta: &BTreeMap<String, TeamSkillMeta>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(meta).unwrap_or_default();
    std::fs::write(dir.join(TEAM_META), bytes)
}

fn ok_dir_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', '\0']) && name.len() <= 200
}

fn list_in(dirs: &Dirs) -> Vec<Item> {
    let team_meta = dirs.team.as_deref().map(read_team_meta).unwrap_or_default();
    let mut out: Vec<(PathBuf, Item)> = vec![];
    for root in dirs.roots() {
        let Ok(rd) = std::fs::read_dir(&root.dir) else { continue };
        let mut names: Vec<String> = rd.flatten().filter_map(|e| e.file_name().to_str().map(String::from)).collect();
        names.sort();
        for dir_name in names {
            if !ok_dir_name(&dir_name) || root.skip.contains(&dir_name.as_str()) {
                continue;
            }
            let path = root.dir.join(&dir_name);
            let skill_md = path.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if let Some((_, it)) = out.iter_mut().find(|(r, _)| *r == real) {
                for t in &root.tools {
                    if !it.tools.contains(t) {
                        it.tools.push(t);
                    }
                }
                continue;
            }
            let text = read_head(&skill_md);
            let (fm, body) = frontmatter(&text);
            let name = fm.get("name").filter(|n| valid_name(n)).cloned().unwrap_or_else(|| dir_name.clone());
            let description = describe(&text, fm.get("description").map(String::as_str), body);
            let (files, bytes) = measure(&path);
            let mtime = std::fs::metadata(&skill_md).and_then(|m| m.modified()).ok().and_then(ms);
            let link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
            let ours = root.source == Source::User && crate::agents::Skill::ours(&dir_name);
            let shared_by = if root.source == Source::Team {
                team_meta.get(&dir_name).map(|m| m.shared_by.clone()).filter(|s| !s.is_empty())
            } else {
                None
            };
            out.push((
                real,
                Item {
                    id: format!("{}/{}", root.key, dir_name),
                    name,
                    description,
                    tools: root.tools.clone(),
                    source: root.source,
                    scope: root.source.scope(),
                    shared_by,
                    plugin: root.plugin.clone(),
                    path: path.display().to_string(),
                    link,
                    files,
                    bytes,
                    mtime,
                    deletable: matches!(root.source, Source::User | Source::Team),
                    ours,
                },
            ));
        }
    }
    out.into_iter().map(|(_, it)| it).collect()
}

/// 说明：frontmatter 的 `description`（支持 `>` / `|` 折行写法），没有就用正文第一行
fn describe(text: &str, desc: Option<&str>, body: &str) -> String {
    let s = match desc {
        Some(d) if d.starts_with('>') || d.starts_with('|') => {
            let mut lines = text.lines().skip_while(|l| !l.starts_with("description:")).skip(1);
            let mut parts = vec![];
            for l in lines.by_ref() {
                if !l.starts_with([' ', '\t']) {
                    break;
                }
                parts.push(l.trim());
            }
            parts.join(" ")
        }
        Some(d) => d.to_string(),
        None => body.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("").to_string(),
    };
    s.chars().take(300).collect()
}

fn ms(t: SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// 文件数和总大小（不跟着目录里面的软链走，最多看 WALK_MAX 个）
fn measure(dir: &Path) -> (usize, u64) {
    let mut files = vec![];
    walk(dir, Path::new(""), 0, &mut files, WALK_MAX);
    (files.len(), files.iter().map(|(_, n)| n).sum())
}

fn walk(dir: &Path, rel: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>, max: usize) {
    if depth > 8 || out.len() >= max {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= max {
            return;
        }
        let Ok(ft) = e.file_type() else { continue };
        let r = rel.join(e.file_name());
        if ft.is_dir() {
            walk(&e.path(), &r, depth + 1, out, max);
        } else if ft.is_file() {
            out.push((r, e.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
}

/// 按 `根/目录名` 找回技能目录；目录名不合法、根不存在、不是技能都算没有
fn resolve(dirs: &Dirs, root: &str, name: &str) -> Result<(Root, PathBuf), LocalError> {
    let root = dirs.roots().into_iter().find(|r| r.key == root).ok_or_else(LocalError::not_found)?;
    if !ok_dir_name(name) || root.skip.contains(&name) {
        return Err(LocalError::not_found());
    }
    let path = root.dir.join(name);
    if !path.join("SKILL.md").is_file() {
        return Err(LocalError::not_found());
    }
    Ok((root, path))
}

#[derive(Debug, Serialize)]
pub struct Detail {
    pub item: Item,
    /// SKILL.md 正文（太长时截断）
    pub body: String,
    pub truncated: bool,
    /// 目录里的文件（相对路径、大小）
    pub files: Vec<(String, u64)>,
    pub more_files: bool,
}

fn detail_in(dirs: &Dirs, root: &str, name: &str) -> Result<Detail, LocalError> {
    let (_, path) = resolve(dirs, root, name)?;
    let id = format!("{root}/{name}");
    let item = list_in(dirs).into_iter().find(|it| it.id == id || Path::new(&it.path) == path).ok_or_else(LocalError::not_found)?;
    let raw = {
        use std::io::Read;
        let mut buf = vec![];
        std::fs::File::open(path.join("SKILL.md"))?.take(BODY_MAX + 1).read_to_end(&mut buf)?;
        buf
    };
    let truncated = raw.len() as u64 > BODY_MAX;
    let mut body = String::from_utf8_lossy(&raw[..raw.len().min(BODY_MAX as usize)]).into_owned();
    if truncated {
        // 截断处可能切开了一个字：去掉替换字符
        body = body.trim_end_matches('\u{FFFD}').to_string();
    }
    let mut files = vec![];
    walk(&path, Path::new(""), 0, &mut files, LIST_FILES_MAX + 1);
    let more_files = files.len() > LIST_FILES_MAX;
    files.truncate(LIST_FILES_MAX);
    let files = files.into_iter().map(|(p, n)| (p.to_string_lossy().replace('\\', "/"), n)).collect();
    Ok(Detail { item, body, truncated, files, more_files })
}

/// 回收站里一条：`<秒>-<序号>/meta.json` 记着原来在哪，`skill/` 是挪过来的目录；软链只记 `link`（指向哪），没有 `skill/`
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct TrashMeta {
    root: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<PathBuf>,
}

/// 删除：挪进回收站，返回回收站条目名（撤销用）
fn delete_in(dirs: &Dirs, trash_root: &Path, root: &str, name: &str, now: SystemTime) -> Result<String, LocalError> {
    let (root, path) = resolve(dirs, root, name)?;
    if root.source != Source::User {
        return Err(LocalError::new("FORBIDDEN"));
    }
    purge(trash_root, now);
    std::fs::create_dir_all(trash_root)?;
    let secs = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (entry, dir) = (1..)
        .map(|n| format!("{secs}-{n}"))
        .map(|e| (e.clone(), trash_root.join(e)))
        .find(|(_, d)| !d.exists())
        .expect("unbounded");
    std::fs::create_dir(&dir)?;
    let is_link = std::fs::symlink_metadata(&path)?.file_type().is_symlink();
    let meta = TrashMeta { root: root.key.clone(), name: name.to_string(), link: if is_link { Some(std::fs::read_link(&path)?) } else { None } };
    std::fs::write(dir.join("meta.json"), serde_json::to_vec(&meta).map_err(|_| LocalError::new("INTERNAL"))?)?;
    let moved = if is_link {
        // 只删链接，指向的目录不动
        remove_link(&path)
    } else {
        move_dir(&path, &dir.join("skill"))
    };
    if let Err(e) = moved {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e.into());
    }
    tracing::info!(skill = %path.display(), trash = %dir.display(), "技能已移到回收站");
    Ok(entry)
}

/// 撤销删除：从回收站挪回原处（原处已经又有同名的就不动）
fn restore_in(dirs: &Dirs, trash_root: &Path, entry: &str) -> Result<(), LocalError> {
    if !entry.chars().all(|c| c.is_ascii_digit() || c == '-') || entry.is_empty() {
        return Err(LocalError::not_found());
    }
    let dir = trash_root.join(entry);
    let meta: TrashMeta = std::fs::read(dir.join("meta.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(LocalError::not_found)?;
    let root = dirs.roots().into_iter().find(|r| r.key == meta.root && r.source == Source::User).ok_or_else(LocalError::not_found)?;
    if !ok_dir_name(&meta.name) || root.skip.contains(&meta.name.as_str()) {
        return Err(LocalError::not_found());
    }
    let dest = root.dir.join(&meta.name);
    if std::fs::symlink_metadata(&dest).is_ok() {
        return Err(LocalError::new("SKILL_EXISTS").with("name", &meta.name));
    }
    std::fs::create_dir_all(&root.dir)?;
    match &meta.link {
        Some(target) => make_link(target, &dest)?,
        None => move_dir(&dir.join("skill"), &dest)?,
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // 跨盘（数据目录和家目录不在一个分区）：复制过去再删
    copy_dir(from, to)?;
    std::fs::remove_dir_all(from)
}

fn make_link(target: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
    #[cfg(windows)]
    return std::os::windows::fs::symlink_dir(target, at);
}

fn remove_link(p: &Path) -> std::io::Result<()> {
    // Windows 上指向目录的链接（含 junction）要用 remove_dir
    std::fs::remove_file(p).or_else(|_| std::fs::remove_dir(p))
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let ft = e.file_type()?;
        let dest = to.join(e.file_name());
        if ft.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else if ft.is_file() {
            std::fs::copy(e.path(), &dest)?;
        } else if ft.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(e.path())?, &dest)?;
        }
    }
    Ok(())
}

/// 清掉回收站里放了超过 7 天的
fn purge(trash_root: &Path, now: SystemTime) {
    let Ok(rd) = std::fs::read_dir(trash_root) else { return };
    let cutoff = now.checked_sub(TRASH_KEEP).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(secs) = name.to_str().and_then(|n| n.split('-').next()).and_then(|s| s.parse::<u64>().ok()) else { continue };
        if secs < cutoff {
            let p = e.path();
            let r = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            if let Err(err) = r {
                tracing::warn!(path = %p.display(), %err, "清理技能回收站失败");
            }
        }
    }
}

// ---------------- 团队技能（<data_dir>/team-skills/）与项目置顶 ----------------

/// 把个人 / 项目技能复制到团队技能目录（`name` 可传 `root/dir` 或纯技能名）
fn share_in(dirs: &Dirs, team_root: &Path, name: &str, shared_by: &str) -> Result<Item, LocalError> {
    let q = name.trim();
    if q.is_empty() {
        return Err(LocalError::invalid("name", "required"));
    }
    let src_dir = if let Some((root_key, dir_name)) = q.split_once('/') {
        let (root, path) = resolve(dirs, root_key, dir_name)?;
        if root.source == Source::Team {
            return Err(LocalError::invalid("name", "already_team"));
        }
        (dir_name.to_string(), path)
    } else {
        let items = list_in(dirs);
        let found = items
            .into_iter()
            .find(|it| it.source != Source::Team && (it.name == q || it.id.rsplit_once('/').is_some_and(|(_, d)| d == q)))
            .ok_or_else(LocalError::not_found)?;
        let dir_name = found.id.rsplit_once('/').map(|(_, d)| d.to_string()).unwrap_or_else(|| found.name.clone());
        (dir_name, PathBuf::from(&found.path))
    };
    let (dir_name, src_path) = src_dir;
    if !ok_dir_name(&dir_name) {
        return Err(LocalError::invalid("name", "invalid"));
    }
    let real_src = std::fs::canonicalize(&src_path).unwrap_or(src_path);
    std::fs::create_dir_all(team_root)?;
    let dest = team_root.join(&dir_name);
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    copy_dir(&real_src, &dest)?;
    let mut meta = read_team_meta(team_root);
    meta.insert(dir_name.clone(), TeamSkillMeta { shared_by: shared_by.to_string(), shared_at: crate::util::system_ms() });
    write_team_meta(team_root, &meta)?;
    let with_team = Dirs { team: Some(team_root.to_path_buf()), ..dirs.clone() };
    let id = format!("team/{dir_name}");
    list_in(&with_team).into_iter().find(|it| it.id == id).ok_or_else(|| LocalError::new("INTERNAL"))
}

/// 删除团队技能（仅管理员或原分享者）
fn delete_team_in(team_root: &Path, name: &str, caller_id: &str, is_admin: bool) -> Result<(), LocalError> {
    let dir_name = name.strip_prefix("team/").unwrap_or(name).trim();
    if !ok_dir_name(dir_name) {
        return Err(LocalError::not_found());
    }
    let path = team_root.join(dir_name);
    if !path.join("SKILL.md").is_file() {
        return Err(LocalError::not_found());
    }
    let mut meta = read_team_meta(team_root);
    let sharer = meta.get(dir_name).map(|m| m.shared_by.as_str()).unwrap_or("");
    if !is_admin && (sharer.is_empty() || sharer != caller_id) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "admin"));
    }
    std::fs::remove_dir_all(&path)?;
    meta.remove(dir_name);
    let _ = write_team_meta(team_root, &meta);
    Ok(())
}

/// 项目置顶快捷技能列表
pub fn project_pins(store: &Store, project: &str) -> Vec<String> {
    let key = crate::members::project_key(project);
    if key.is_empty() {
        return vec![];
    }
    all_project_pins(store).remove(&key).unwrap_or_default()
}

pub fn all_project_pins(store: &Store) -> BTreeMap<String, Vec<String>> {
    store.get(PINS_KEY).ok().flatten().unwrap_or_default()
}

/// 设置某项目的置顶快捷技能（去重、最多 [`MAX_PROJECT_PINS`] 个）
pub fn set_project_pins(store: &Store, project: &str, skills: Vec<String>) -> Result<Vec<String>, LocalError> {
    let key = crate::members::project_key(project);
    if key.is_empty() {
        return Err(LocalError::invalid("project", "required"));
    }
    let mut clean = vec![];
    for s in skills {
        let s = s.trim().to_string();
        if !s.is_empty() && !clean.contains(&s) {
            clean.push(s);
            if clean.len() >= MAX_PROJECT_PINS {
                break;
            }
        }
    }
    let mut all = all_project_pins(store);
    if clean.is_empty() {
        all.remove(&key);
    } else {
        all.insert(key, clean.clone());
    }
    store.set(PINS_KEY, &all)?;
    Ok(clean)
}

/// 只列出 `<data_dir>/team-skills/` 里的团队技能（同步、轻量，供启动会话挂载用）
pub fn list_team_sync(home: &Path) -> Vec<Item> {
    let td = team_dir(home);
    if !td.is_dir() {
        return vec![];
    }
    let dirs = Dirs {
        claude: PathBuf::new(),
        codex: PathBuf::new(),
        agents: PathBuf::new(),
        agy: PathBuf::new(),
        agy_data: PathBuf::new(),
        team: Some(td),
        project: vec![],
    };
    list_in(&dirs)
}

/// Claude Code 启动参数：若团队技能目录不为空，生成临时插件外壳并用 `--plugin-dir` 挂载（不碰项目 git 工作树）
pub fn claude_team_plugin_args(home: &Path) -> Vec<String> {
    let items = list_team_sync(home);
    if items.is_empty() {
        return vec![];
    }
    let td = team_dir(home);
    let plugin_dir = home.join("run").join("team-skills-plugin");
    let manifest_dir = plugin_dir.join(".claude-plugin");
    if std::fs::create_dir_all(&manifest_dir).is_err() {
        return vec![];
    }
    let manifest = manifest_dir.join("plugin.json");
    if !manifest.is_file() {
        let _ = std::fs::write(
            &manifest,
            r#"{"name":"looklook-team","version":"1.0.0","description":"Looklook team shared skills"}"#,
        );
    }
    let link = plugin_dir.join("skills");
    if std::fs::symlink_metadata(&link).is_err() {
        let _ = make_link(&td, &link);
    }
    vec!["--plugin-dir".into(), plugin_dir.display().to_string()]
}

/// Codex / agy 用的团队技能列表：(技能名, 简介, SKILL.md 绝对路径)
pub fn team_skills_entries(home: &Path) -> Vec<(String, String, String)> {
    list_team_sync(home)
        .into_iter()
        .map(|it| {
            let md = PathBuf::from(&it.path).join("SKILL.md").display().to_string();
            (it.name, it.description, md)
        })
        .collect()
}

/// 给 Codex / agy 新会话附带的团队技能索引提示（不改项目 git 工作树，上限约 1500 字）
pub fn team_skills_prompt_hint(home: &Path) -> Option<String> {
    let entries = team_skills_entries(home);
    if entries.is_empty() {
        return None;
    }
    let mut s = String::from("团队共享技能（需要时直接读取对应 SKILL.md 按说明执行）：\n");
    for (name, desc, md) in entries {
        let line = if desc.is_empty() { format!("- {name} ({md})\n") } else { format!("- {name}: {desc} ({md})\n") };
        if s.len() + line.len() > 1500 {
            break;
        }
        s.push_str(&line);
    }
    Some(s)
}

// ---------------- 对外 ----------------

pub async fn list(home: PathBuf, project: Option<PathBuf>) -> Vec<Item> {
    tokio::task::spawn_blocking(move || {
        purge(&home.join(TRASH), SystemTime::now());
        list_in(&Dirs::real().with_team(&home).with_project(project.as_deref()))
    })
    .await
    .unwrap_or_default()
}

pub async fn detail(home: PathBuf, root: String, name: String, project: Option<PathBuf>) -> Result<Detail, LocalError> {
    tokio::task::spawn_blocking(move || detail_in(&Dirs::real().with_team(&home).with_project(project.as_deref()), &root, &name))
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?
}

pub async fn delete(home: PathBuf, root: String, name: String) -> Result<String, LocalError> {
    tokio::task::spawn_blocking(move || delete_in(&Dirs::real(), &home.join(TRASH), &root, &name, SystemTime::now()))
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?
}

pub async fn restore(home: PathBuf, entry: String) -> Result<(), LocalError> {
    tokio::task::spawn_blocking(move || restore_in(&Dirs::real(), &home.join(TRASH), &entry)).await.map_err(|_| LocalError::new("INTERNAL"))?
}

pub async fn share(home: PathBuf, name: String, shared_by: String, project: Option<PathBuf>) -> Result<Item, LocalError> {
    tokio::task::spawn_blocking(move || {
        let dirs = Dirs::real().with_team(&home).with_project(project.as_deref());
        share_in(&dirs, &team_dir(&home), &name, &shared_by)
    })
    .await
    .map_err(|_| LocalError::new("INTERNAL"))?
}

pub async fn delete_team(home: PathBuf, name: String, caller_id: String, is_admin: bool) -> Result<(), LocalError> {
    tokio::task::spawn_blocking(move || delete_team_in(&team_dir(&home), &name, &caller_id, is_admin))
        .await
        .map_err(|_| LocalError::new("INTERNAL"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(dir: &Path, name: &str, md: &str) {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("SKILL.md"), md).unwrap();
    }

    fn setup() -> (tempfile::TempDir, Dirs) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let dirs = Dirs {
            claude: p.join(".claude"),
            codex: p.join(".codex"),
            agents: p.join(".agents"),
            agy: p.join(".gemini").join("config"),
            agy_data: p.join(".gemini").join("antigravity-cli"),
            team: None,
            project: vec![],
        };
        (d, dirs)
    }

    #[test]
    fn lists_sources_and_skips() {
        let (d, dirs) = setup();
        let cs = dirs.claude.join("skills");
        skill(&cs, "pdf", "---\nname: pdf-tools\ndescription: >\n  处理 PDF\n  和表格\n---\n正文");
        skill(&cs, "looklook-pages-ask", "---\nname: looklook-pages-ask\ndescription: x\n---\n");
        skill(&cs.join("synced"), "s1", "# synced");
        skill(&cs, ".trash", "# hidden");
        std::fs::create_dir_all(cs.join("empty")).unwrap();
        skill(&dirs.codex.join("skills").join(".system"), "imagegen", "# 画图\n");
        let plug = d.path().join("cache/foo/1.0.0");
        skill(&plug.join("skills"), "faq", "---\ndescription: 常见问题\n---\n");
        std::fs::create_dir_all(dirs.claude.join("plugins")).unwrap();
        let ip = serde_json::json!({ "version": 2, "plugins": {
            "foo@market": [{ "scope": "user", "installPath": plug }],
            "bar@market": [{ "scope": "project", "installPath": d.path().join("nope") }],
        }});
        std::fs::write(dirs.claude.join("plugins/installed_plugins.json"), ip.to_string()).unwrap();

        let items = list_in(&dirs);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["claude/looklook-pages-ask", "claude/pdf", "codex-system/imagegen", "plugin.foo/faq"]);
        let pdf = &items[1];
        assert_eq!((pdf.name.as_str(), pdf.description.as_str()), ("pdf-tools", "处理 PDF 和表格"));
        assert!(pdf.deletable && !pdf.ours && items[0].ours);
        assert_eq!(pdf.tools, ["claude"]);
        assert!(!items[2].deletable && items[2].source == Source::System && items[2].description == "画图");
        assert_eq!((items[3].source, items[3].plugin.as_deref(), items[3].deletable), (Source::Plugin, Some("foo"), false));
    }

    #[test]
    fn lists_project_skills_up_to_repo_root() {
        let (d, dirs) = setup();
        let repo = d.path().join("repo");
        let wd = repo.join("pkg/app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        skill(&wd.join(".claude/skills"), "near", "---\ndescription: 近的\n---\n");
        skill(&repo.join(".agents/skills"), "root", "# 仓库根的");
        // 仓库外面的不算
        skill(&d.path().join(".claude/skills"), "outside", "# 外面");
        let dirs = dirs.with_project(Some(&wd));
        let items = list_in(&dirs);
        let ids: Vec<&str> = items.iter().filter(|i| i.source == Source::Project).map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["project0-claude/near", "project2-agents/root"]);
        assert!(items.iter().filter(|i| i.source == Source::Project).all(|i| !i.deletable));
        assert_eq!(detail_in(&dirs, "project2-agents", "root").unwrap().item.tools, ["codex", "agy"]);
        assert!(delete_in(&dirs, &d.path().join("trash"), "project0-claude", "near", SystemTime::now()).is_err());
        // 不带项目时没有
        assert!(list_in(&Dirs { project: vec![], ..dirs }).iter().all(|i| i.source != Source::Project));
    }

    #[cfg(unix)]
    #[test]
    fn dedupes_links_and_deletes_only_link() {
        let (d, dirs) = setup();
        skill(&dirs.agents.join("skills"), "shared", "# 共用");
        std::fs::create_dir_all(dirs.claude.join("skills")).unwrap();
        std::os::unix::fs::symlink(dirs.agents.join("skills/shared"), dirs.claude.join("skills/shared")).unwrap();
        let items = list_in(&dirs);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "claude/shared");
        assert!(items[0].link);
        assert_eq!(items[0].tools, ["claude", "codex"]);
        let trash = d.path().join("trash");
        let entry = delete_in(&dirs, &trash, "claude", "shared", SystemTime::now()).unwrap();
        assert!(std::fs::symlink_metadata(dirs.claude.join("skills/shared")).is_err());
        assert!(dirs.agents.join("skills/shared/SKILL.md").is_file());
        restore_in(&dirs, &trash, &entry).unwrap();
        assert!(std::fs::symlink_metadata(dirs.claude.join("skills/shared")).unwrap().file_type().is_symlink());
        assert!(!trash.join(&entry).exists());
    }

    #[test]
    fn delete_moves_to_trash_and_purges() {
        let (d, dirs) = setup();
        skill(&dirs.agy.join("skills"), "a", "# a");
        std::fs::write(dirs.agy.join("skills/a/x.txt"), "1234").unwrap();
        let trash = d.path().join("trash");
        let old = SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
        delete_in(&dirs, &trash, "agy", "a", old).unwrap();
        assert!(!dirs.agy.join("skills/a").exists());
        assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 1);
        // 再删一个（现在）：8 天前那个被清掉
        skill(&dirs.agy.join("skills"), "b", "# b");
        delete_in(&dirs, &trash, "agy", "b", SystemTime::now()).unwrap();
        let left: Vec<String> = std::fs::read_dir(&trash).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        assert_eq!(left.len(), 1);
        let meta: TrashMeta = serde_json::from_slice(&std::fs::read(trash.join(&left[0]).join("meta.json")).unwrap()).unwrap();
        assert_eq!((meta.root.as_str(), meta.name.as_str()), ("agy", "b"));
        // 撤销：挪回原处，文件都在；原处又有同名的就拒绝
        skill(&dirs.agy.join("skills"), "c", "# c");
        let e = delete_in(&dirs, &trash, "agy", "c", SystemTime::now()).unwrap();
        skill(&dirs.agy.join("skills"), "c", "# 新的");
        assert_eq!(restore_in(&dirs, &trash, &e).unwrap_err().code, "SKILL_EXISTS");
        std::fs::remove_dir_all(dirs.agy.join("skills/c")).unwrap();
        restore_in(&dirs, &trash, &e).unwrap();
        assert_eq!(std::fs::read_to_string(dirs.agy.join("skills/c/SKILL.md")).unwrap(), "# c");
        for bad in ["../x", "", "a/b"] {
            assert!(restore_in(&dirs, &trash, bad).is_err());
        }
    }

    #[test]
    fn rejects_bad_targets() {
        let (d, dirs) = setup();
        let trash = d.path().join("trash");
        skill(&dirs.codex.join("skills").join(".system"), "imagegen", "# x");
        skill(&dirs.claude.join("skills").join("synced"), "s", "# x");
        skill(&dirs.claude.join("skills"), "ok", "# x");
        let now = SystemTime::now();
        for (root, name) in [("codex-system", "imagegen"), ("codex", ".system"), ("claude", "synced"), ("claude", ".."), ("claude", "../skills"), ("nope", "ok"), ("claude", "missing")] {
            assert!(delete_in(&dirs, &trash, root, name, now).is_err(), "{root}/{name}");
        }
        assert!(dirs.codex.join("skills/.system/imagegen").is_dir());
        let det = detail_in(&dirs, "claude", "ok").unwrap();
        assert_eq!(det.body, "# x");
        assert_eq!(det.files, [("SKILL.md".to_string(), 3)]);
    }

    #[test]
    fn lists_agy_builtin_skills_as_system() {
        let (d, dirs) = setup();
        let trash = d.path().join("trash");
        skill(&dirs.agy.join("skills"), "user-skill", "---\ndescription: 用户装的\n---\n");
        skill(&dirs.agy_data.join("builtin").join("skills"), "run-workflow", "---\nname: run-workflow\ndescription: 内置工作流\n---\n正文");
        let items = list_in(&dirs);
        let user = items.iter().find(|i| i.id == "agy/user-skill").expect("user agy skill");
        assert_eq!((user.source, user.deletable), (Source::User, true));
        assert_eq!(user.tools, ["agy"]);
        let builtin = items.iter().find(|i| i.id == "agy-builtin/run-workflow").expect("agy builtin skill");
        assert_eq!((builtin.name.as_str(), builtin.description.as_str()), ("run-workflow", "内置工作流"));
        assert_eq!((builtin.source, builtin.deletable), (Source::System, false));
        assert_eq!(builtin.tools, ["agy"]);
        assert_eq!(detail_in(&dirs, "agy-builtin", "run-workflow").unwrap().item.id, "agy-builtin/run-workflow");
        assert!(delete_in(&dirs, &trash, "agy-builtin", "run-workflow", SystemTime::now()).is_err(), "内置技能不可删");
    }

    #[test]
    fn team_skills_share_delete_pins_and_mount() {
        let (d, mut dirs) = setup();
        let home = d.path().join("home");
        let td = team_dir(&home);
        dirs.team = Some(td.clone());
        skill(&dirs.claude.join("skills"), "deploy", "---\nname: deploy\ndescription: 一键发布\n---\n运行发布脚本");
        // 分享到团队技能目录
        let shared = share_in(&dirs, &td, "claude/deploy", "m_alice").unwrap();
        assert_eq!(shared.id, "team/deploy");
        assert_eq!(shared.source, Source::Team);
        assert_eq!(shared.scope, "team");
        assert_eq!(shared.shared_by.as_deref(), Some("m_alice"));
        assert_eq!(shared.tools, ["claude", "codex", "agy"]);
        // 列出包含团队技能
        let all = list_in(&dirs);
        assert!(all.iter().any(|it| it.id == "team/deploy" && it.scope == "team"));
        // Claude --plugin-dir 挂载 & Codex/agy 提示
        let args = claude_team_plugin_args(&home);
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--plugin-dir");
        assert!(Path::new(&args[1]).join(".claude-plugin/plugin.json").is_file());
        let hint = team_skills_prompt_hint(&home).unwrap();
        assert!(hint.contains("deploy") && hint.contains("一键发布"), "{hint}");
        // 项目置顶技能（去重 + 最多 MAX_PROJECT_PINS 个）
        let store = Store::open(&d.path().join("s.db")).unwrap();
        let pins = set_project_pins(
            &store,
            "/repo/shop",
            vec!["deploy".into(), "deploy".into(), "s2".into(), "s3".into(), "s4".into(), "s5".into(), "s6".into(), "s7".into()],
        )
        .unwrap();
        assert_eq!(pins.len(), MAX_PROJECT_PINS);
        assert_eq!(project_pins(&store, "/repo/shop"), pins);
        // 删除权限：非原分享者的普通成员被拒，原分享者可删；管理员可删任意
        assert_eq!(delete_team_in(&td, "deploy", "m_bob", false).unwrap_err().code, "ROLE_FORBIDDEN");
        delete_team_in(&td, "deploy", "m_alice", false).unwrap();
        assert!(list_team_sync(&home).is_empty());
        // 再分享一次，管理员可直接删除
        share_in(&dirs, &td, "deploy", "m_alice").unwrap();
        delete_team_in(&td, "team/deploy", "owner", true).unwrap();
        assert!(list_team_sync(&home).is_empty());
    }
}

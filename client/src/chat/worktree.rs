//! 通用任务工作树（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §6.2）：
//! Claude Code / Codex / Antigravity 三种引擎共用，按任务在仓库下建 `.worktree/<slug>`，分支 `task/<slug>`。
//!
//! 流程：
//! - 开跑：[`create_task_worktree`] 从默认分支（`main` / `master` / `HEAD`）拉出工作树，并把 `.worktree/` 写进 `.git/info/exclude`（不污染 `git status`）；
//! - 进行中：[`changed_files`]、[`diff_stat`] 给看板详情、交接提示词看改了哪些文件；
//! - 验收通过：[`rebase_and_merge`] 在工作树里 rebase 到主分支，再 fast-forward 合进主分支（有冲突时中止 rebase 并返回冲突文件列表，方便交给 AI 或人处理）；
//! - 收尾：[`remove_worktree`] 删掉工作树目录和任务分支。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::error::LocalError;

type R<T> = Result<T, LocalError>;

const TIMEOUT: Duration = Duration::from_secs(120);

/// 建好（或复用）的任务工作树
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TaskWorktree {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_branch: String,
    pub head: String,
}

/// 尝试 rebase 并合入主分支的结果
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MergeResult {
    pub merged: bool,
    pub base_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 工作树改动摘要（任务详情用）
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct DiffStat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    pub files: Vec<String>,
    pub stat: String,
    pub ahead: u32,
    pub dirty: bool,
}

fn fail(what: &str, detail: impl std::fmt::Display) -> LocalError {
    LocalError::new("WORKTREE_FAILED").with("detail", format!("{what}: {detail}"))
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> R<String> {
    git_env(dir, args, &[])
}

pub(crate) fn git_env(dir: &Path, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> R<String> {
    let out = crate::git::run_env(dir, args, env, TIMEOUT)?;
    if !out.status.success() {
        return Err(crate::git::failed(&out));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\n', '\r']).to_string())
}

pub(crate) fn canon(p: &Path) -> PathBuf {
    dunce_canon(p).unwrap_or_else(|| p.to_path_buf())
}

/// 去掉 Windows 的 `\\?\` 前缀
pub(crate) fn dunce_canon(p: &Path) -> Option<PathBuf> {
    let c = std::fs::canonicalize(p).ok()?;
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if !rest.starts_with("UNC\\") {
                return Some(PathBuf::from(rest));
            }
        }
    }
    Some(c)
}

/// `cwd` 所在仓库的根目录；不是仓库（或没装 git）时 `None`
pub fn repo_root(cwd: &Path) -> Option<PathBuf> {
    crate::git::toplevel(cwd).ok().flatten().map(|p| canon(&p))
}

/// 是不是一个有至少一次提交的 git 仓库（空仓库没有 HEAD，无法开 worktree）
pub fn is_git_repo(dir: &Path) -> bool {
    let Some(root) = repo_root(dir) else { return false };
    git(&root, &["rev-parse", "--verify", "HEAD^{commit}"]).is_ok()
}

/// 把任务 id 变成安全的目录/分支后缀（只保留字母、数字、`-`、`_`）
pub fn slugify(task_id: &str) -> String {
    let mut out = String::new();
    for ch in task_id.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let out = out.trim_matches(['-', '_']).to_string();
    if out.is_empty() {
        format!("t-{}", crate::util::random_id(8).to_ascii_lowercase())
    } else {
        out
    }
}

/// 仓库的默认主分支：优先本地 `main` / `master`，其次 `origin/HEAD` 指向的本地分支，最后当前分支或 `HEAD`
pub fn default_branch(repo: &Path) -> R<String> {
    let root = repo_root(repo).ok_or_else(|| LocalError::new("GIT_NOT_REPO").with("path", repo.display().to_string()))?;
    for cand in ["main", "master"] {
        if git(&root, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{cand}")]).is_ok() {
            return Ok(cand.to_string());
        }
    }
    if let Ok(sym) = git(&root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        if let Some(name) = sym.strip_prefix("origin/") {
            if git(&root, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{name}")]).is_ok() {
                return Ok(name.to_string());
            }
        }
    }
    if let Ok(cur) = git(&root, &["symbolic-ref", "--short", "HEAD"]) {
        if !cur.is_empty() {
            return Ok(cur);
        }
    }
    Ok("HEAD".to_string())
}

/// 把 `.worktree/` 加进仓库本地的 `.git/info/exclude`，避免工作树目录把 `git status` 弄脏
fn ensure_worktree_excluded(root: &Path) {
    let Ok(common) = git(root, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) else { return };
    let info_dir = PathBuf::from(common).join("info");
    let _ = std::fs::create_dir_all(&info_dir);
    let exclude = info_dir.join("exclude");
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    if existing.lines().any(|l| matches!(l.trim(), ".worktree" | ".worktree/" | "/.worktree" | "/.worktree/")) {
        return;
    }
    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(".worktree/\n");
    let _ = std::fs::write(&exclude, next);
}

/// 在 `<repo>/.worktree/<slug>` 上建（或复用）一个任务工作树，分支为 `task/<slug>`
pub fn create_task_worktree(repo: &Path, task_id: &str) -> R<TaskWorktree> {
    let root = repo_root(repo).ok_or_else(|| LocalError::new("GIT_NOT_REPO").with("path", repo.display().to_string()))?;
    create_at(root,task_id,None)
}

pub(crate) fn branch_directory(cwd: &str) -> R<String> {
    let dir = canon(Path::new(cwd));
    let root = repo_root(&dir).ok_or_else(|| LocalError::new("GIT_NOT_REPO"))?;
    let sub = dir.strip_prefix(&root).map_err(|_| LocalError::new("GIT_NOT_REPO"))?;
    let head = git(&root, &["rev-parse","HEAD"])?;
    let wt = create_at(root.clone(), &crate::util::random_id(20), Some(head))?;
    Ok(wt.path.join(sub).to_string_lossy().into_owned())
}

fn create_at(root: PathBuf, task_id:&str, base:Option<String>) -> R<TaskWorktree> {
    let base_branch = match base { Some(head)=>head,None=>default_branch(&root)? };
    let slug = slugify(task_id);
    let branch = format!("task/{slug}");
    let wt_base = root.join(".worktree");
    let wt_path = wt_base.join(&slug);
    ensure_worktree_excluded(&root);

    // 已经存在且是合法工作树：直接复用
    if wt_path.join(".git").exists() {
        let head = git(&wt_path, &["rev-parse", "HEAD"])?;
        let cur_branch = git(&wt_path, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_else(|_| branch.clone());
        return Ok(TaskWorktree { repo: root, path: canon(&wt_path), branch: cur_branch, base_branch, head });
    }

    std::fs::create_dir_all(&wt_base).map_err(|e| fail("cannot create .worktree dir", e))?;
    let wt_s = wt_path.to_string_lossy().into_owned();
    let branch_exists = git(&root, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
    if branch_exists {
        git(&root, &["worktree", "add", &wt_s, &branch])?;
    } else {
        git(&root, &["worktree", "add", "-b", &branch, &wt_s, &base_branch])?;
    }
    let head = git(&wt_path, &["rev-parse", "HEAD"])?;
    Ok(TaskWorktree { repo: root, path: canon(&wt_path), branch, base_branch, head })
}

/// 列出工作树里改动过的文件（相对于主分支已提交的改动 + 工作区未提交 / 未跟踪的文件）
pub fn changed_files(wt: &Path) -> R<Vec<String>> {
    if !wt.is_dir() {
        return Err(LocalError::not_found().with("path", wt.display().to_string()));
    }
    let mut files = BTreeSet::new();
    let base = default_branch(wt).unwrap_or_else(|_| "HEAD".into());
    if base != "HEAD" {
        if let Ok(out) = git(wt, &["diff", "--name-only", &format!("{base}...HEAD")]) {
            for line in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                files.insert(line.to_string());
            }
        }
    }
    if let Ok(out) = git(wt, &["status", "--porcelain"]) {
        for line in out.lines() {
            if line.len() <= 3 {
                continue;
            }
            let path = line[3..].trim();
            // 重命名格式 `old -> new`
            let path = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
            if !path.is_empty() {
                files.insert(path.to_string());
            }
        }
    }
    Ok(files.into_iter().collect())
}

/// 工作树改动详情（分支、文件列表、`git diff --stat`、领先提交数、有没有未提交改动）
pub fn diff_stat(wt: &Path) -> R<DiffStat> {
    if !wt.is_dir() {
        return Err(LocalError::not_found().with("path", wt.display().to_string()));
    }
    let branch = git(wt, &["symbolic-ref", "--short", "HEAD"]).ok().filter(|s| !s.is_empty());
    let base = default_branch(wt).ok();
    let files = changed_files(wt).unwrap_or_default();
    let dirty = git(wt, &["status", "--porcelain"]).map(|s| !s.trim().is_empty()).unwrap_or(false);
    let mut ahead = 0u32;
    let mut stat_parts = Vec::new();
    if let Some(b) = base.as_deref().filter(|b| *b != "HEAD") {
        if let Ok(cnt) = git(wt, &["rev-list", "--count", &format!("{b}..HEAD")]) {
            ahead = cnt.trim().parse().unwrap_or(0);
        }
        if let Ok(s) = git(wt, &["diff", "--stat", &format!("{b}...HEAD")]) {
            if !s.trim().is_empty() {
                stat_parts.push(s);
            }
        }
    }
    if dirty {
        if let Ok(s) = git(wt, &["diff", "--stat"]) {
            if !s.trim().is_empty() {
                stat_parts.push(s);
            }
        }
    }
    Ok(DiffStat { branch, base_branch: base, files, stat: stat_parts.join("\n"), ahead, dirty })
}

/// 机器没配全局 git 身份时给 commit / rebase 补一个兜底身份（已配的不覆盖）
fn fallback_identity_env(wt: &Path) -> Vec<(&'static str, &'static std::ffi::OsStr)> {
    let has_name = git(wt, &["config", "user.name"]).map(|s| !s.trim().is_empty()).unwrap_or(false);
    let has_email = git(wt, &["config", "user.email"]).map(|s| !s.trim().is_empty()).unwrap_or(false);
    let name_val = std::ffi::OsStr::new("Looklook");
    let email_val = std::ffi::OsStr::new("looklook@local");
    let mut env: Vec<(&'static str, &'static std::ffi::OsStr)> = Vec::new();
    if !has_name {
        env.push(("GIT_AUTHOR_NAME", name_val));
        env.push(("GIT_COMMITTER_NAME", name_val));
    }
    if !has_email {
        env.push(("GIT_AUTHOR_EMAIL", email_val));
        env.push(("GIT_COMMITTER_EMAIL", email_val));
    }
    env
}

/// 工作树里有未提交改动时自动补一次提交，免得 rebase 因工作区脏而失败
fn commit_dirty_if_needed(wt: &Path) -> R<()> {
    let status = git(wt, &["status", "--porcelain"])?;
    if status.trim().is_empty() {
        return Ok(());
    }
    git(wt, &["add", "-A"])?;
    let env = fallback_identity_env(wt);
    git_env(wt, &["commit", "-m", "chore: finalize task changes before merge"], &env)?;
    Ok(())
}

/// 在工作树里把 `branch` rebase 到主分支，再 fast-forward 合进主分支。
/// 如果 rebase 遇到冲突，会中止 rebase 保持工作树干净，并在 `MergeResult` 里返回冲突文件列表。
pub fn rebase_and_merge(repo: &Path, wt: &Path, branch: &str) -> R<MergeResult> {
    let root = repo_root(repo).ok_or_else(|| LocalError::new("GIT_NOT_REPO").with("path", repo.display().to_string()))?;
    if !wt.is_dir() {
        return Err(LocalError::not_found().with("path", wt.display().to_string()));
    }
    let base_branch = default_branch(&root)?;
    if base_branch == "HEAD" {
        return Err(fail("cannot merge into detached HEAD", root.display()));
    }
    if branch == base_branch {
        let head = git(&root, &["rev-parse", "HEAD"]).ok();
        return Ok(MergeResult { merged: true, base_branch, head, conflicts: vec![], detail: None });
    }

    commit_dirty_if_needed(wt)?;

    // rebase 到主分支（补兜底 committer 身份，防止机器没配全局 git user.name/email 时失败）
    let id_env = fallback_identity_env(wt);
    let rebase_out = crate::git::run_env(wt, &["rebase", &base_branch], &id_env, TIMEOUT)?;
    if !rebase_out.status.success() {
        let conflicts: Vec<String> = git(wt, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        let stderr = String::from_utf8_lossy(&rebase_out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&rebase_out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        // 中止 rebase，让工作树恢复正常状态，方便 AI 或人重新处理
        let _ = crate::git::run_env(wt, &["rebase", "--abort"], &[], TIMEOUT);
        return Ok(MergeResult { merged: false, base_branch, head: None, conflicts, detail: Some(detail) });
    }

    // fast-forward 合入主分支
    let cur_main = git(&root, &["symbolic-ref", "--short", "HEAD"]).ok();
    if cur_main.as_deref() == Some(base_branch.as_str()) {
        git(&root, &["merge", "--ff-only", branch])?;
    } else {
        // 主工作区当前不在主分支上：用本地 fast-forward fetch 更新 refs/heads/<base_branch>
        git(&root, &["fetch", ".", &format!("{branch}:{base_branch}")])?;
    }
    let head = git(&root, &["rev-parse", &format!("refs/heads/{base_branch}")]).ok();
    Ok(MergeResult { merged: true, base_branch, head, conflicts: vec![], detail: None })
}

/// 清理任务工作树和它的任务分支
pub fn remove_worktree(repo: &Path, wt: &Path, branch: &str) -> R<()> {
    let Some(root) = repo_root(repo) else { return Ok(()) };
    if wt.exists() {
        let wt_s = wt.to_string_lossy().into_owned();
        if git(&root, &["worktree", "remove", "--force", &wt_s]).is_err() {
            let _ = std::fs::remove_dir_all(wt);
            let _ = git(&root, &["worktree", "prune"]);
        }
    } else {
        let _ = git(&root, &["worktree", "prune"]);
    }
    if !branch.is_empty() && branch != "main" && branch != "master" {
        let _ = git(&root, &["branch", "-D", branch]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.com")
            .env("GIT_COMMITTER_NAME", "tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        sh(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        sh(dir, &["add", "."]);
        sh(dir, &["commit", "-qm", "init"]);
    }

    #[test]
    fn slugify_normalizes_ids() {
        assert_eq!(slugify("t_Ab12-xy"), "t_ab12-xy");
        assert_eq!(slugify("  feat/foo bar!  "), "feat-foo-bar");
        assert!(!slugify("///").is_empty());
    }

    #[test]
    fn create_changed_merge_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("demo");
        init_repo(&repo);
        assert!(is_git_repo(&repo));
        assert_eq!(default_branch(&repo).unwrap(), "main");

        let wt = create_task_worktree(&repo, "t_alpha01").unwrap();
        assert_eq!(wt.branch, "task/t_alpha01");
        assert_eq!(wt.base_branch, "main");
        assert!(wt.path.ends_with(".worktree/t_alpha01"));
        assert!(wt.path.join("README.md").is_file());

        // 再次调用幂等复用
        let wt2 = create_task_worktree(&repo, "t_alpha01").unwrap();
        assert_eq!(wt.path, wt2.path);

        // .worktree 已被忽略，不污染主仓库 git status
        assert!(git(&repo, &["status", "--porcelain"]).unwrap().trim().is_empty());

        // 在 worktree 里改文件 + 新增文件
        std::fs::write(wt.path.join("feature.txt"), "v1\n").unwrap();
        sh(&wt.path, &["add", "feature.txt"]);
        sh(&wt.path, &["commit", "-qm", "add feature"]);
        std::fs::write(wt.path.join("uncommitted.txt"), "wip\n").unwrap();

        let files = changed_files(&wt.path).unwrap();
        assert_eq!(files, vec!["feature.txt".to_string(), "uncommitted.txt".to_string()]);
        let st = diff_stat(&wt.path).unwrap();
        assert_eq!(st.ahead, 1);
        assert!(st.dirty);
        assert_eq!(st.branch.as_deref(), Some("task/t_alpha01"));

        // 主分支也往前走了一步（无冲突文件）
        std::fs::write(repo.join("other.txt"), "main change\n").unwrap();
        sh(&repo, &["add", "other.txt"]);
        sh(&repo, &["commit", "-qm", "main advance"]);

        // rebase + fast-forward 合入 main
        let res = rebase_and_merge(&repo, &wt.path, &wt.branch).unwrap();
        assert!(res.merged, "should merge cleanly: {res:?}");
        assert_eq!(res.base_branch, "main");
        assert!(repo.join("feature.txt").is_file());
        assert!(repo.join("uncommitted.txt").is_file());
        assert!(repo.join("other.txt").is_file());

        // 清理 worktree 和分支
        remove_worktree(&repo, &wt.path, &wt.branch).unwrap();
        assert!(!wt.path.exists());
        assert!(git(&repo, &["show-ref", "--verify", "refs/heads/task/t_alpha01"]).is_err());
    }

    #[test]
    fn merge_reports_conflicts_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("conflict-repo");
        init_repo(&repo);

        let wt = create_task_worktree(&repo, "t_conflict").unwrap();
        std::fs::write(wt.path.join("README.md"), "from task\n").unwrap();
        sh(&wt.path, &["add", "README.md"]);
        sh(&wt.path, &["commit", "-qm", "task edit"]);

        std::fs::write(repo.join("README.md"), "from main\n").unwrap();
        sh(&repo, &["add", "README.md"]);
        sh(&repo, &["commit", "-qm", "main edit"]);

        let res = rebase_and_merge(&repo, &wt.path, &wt.branch).unwrap();
        assert!(!res.merged);
        assert_eq!(res.conflicts, vec!["README.md".to_string()]);
        // rebase 已被中止，工作树依然干净可用
        assert!(git(&wt.path, &["status", "--porcelain"]).unwrap().trim().is_empty());
    }

    #[test]
    fn non_repo_returns_false_and_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!is_git_repo(tmp.path()));
        assert!(create_task_worktree(tmp.path(), "t_1").is_err());
    }
}

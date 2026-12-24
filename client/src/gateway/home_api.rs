//! 团队首页“我的”与“全部项目”零填报事实接口（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §6.5、§10）。
//!
//! `GET /api/home/summary` 聚合当前成员的待办与全部项目的实时运行事实：
//! - `my_tasks`：指给我且未完成的任务
//! - `my_reviews`：待我验收的任务
//! - `my_ask_human`：等我回答的业务问题（`ask_human`）
//! - `my_sessions`：我的会话（不含他人私密会话）
//! - `projects`：全部项目的零填报事实——正在跑几个会话、几个在等人（卡在谁手里多久）、今日提交数与活跃分支、预览链接

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::Value;

use crate::error::LocalError;
use crate::gateway::App;
use crate::members::{self, Caller, Perm};
use crate::tasks::{self, Task, TaskFilter, TaskStatus};

pub fn routes() -> Router<App> {
    Router::new().route("/home/summary", get(summary))
}

#[derive(Debug, Serialize)]
pub struct HomeSummary {
    pub solo: bool,
    pub my_tasks: Vec<Task>,
    pub my_reviews: Vec<Task>,
    pub my_ask_human: Vec<crate::feishu::mcp_people::PendingQuestion>,
    pub my_sessions: Vec<MySession>,
    pub projects: Vec<ProjectFact>,
}

#[derive(Debug, Serialize)]
pub struct MySession {
    pub id: String,
    pub name: String,
    pub workdir: String,
    pub launch: String,
    pub running: bool,
    pub state: String,
    pub task_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct WaitingItem {
    pub session_id: String,
    pub title: String,
    pub owner_id: String,
    pub owner_name: String,
    pub stuck_ms: i64,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct ProjectFact {
    pub path: String,
    pub name: String,
    pub running_sessions: usize,
    pub waiting_sessions: Vec<WaitingItem>,
    pub open_tasks: usize,
    pub pending_review: usize,
    pub today_commits: usize,
    pub active_branch: Option<String>,
    pub preview_url: Option<String>,
    pub bound_groups: usize,
    pub doc_mode: bool,
}

async fn summary(State(app): State<App>, caller: Caller) -> Result<Json<HomeSummary>, LocalError> {
    let now = crate::util::system_ms();
    let solo = app.members.is_solo();
    let all_tasks = app.tasks.list(&TaskFilter::default())?;

    let my_tasks: Vec<Task> = all_tasks
        .iter()
        .filter(|t| t.status != TaskStatus::Done && t.assignee == caller.id())
        .cloned()
        .collect();
    let my_reviews: Vec<Task> = all_tasks
        .iter()
        .filter(|t| t.status == TaskStatus::PendingReview && tasks::can_review(&caller, t))
        .cloned()
        .collect();

    let my_ask_human: Vec<_> = app
        .notify
        .ask_human
        .list()
        .into_iter()
        .filter(|q| {
            let target = q.target_member_id.as_deref().unwrap_or("");
            target.is_empty() || target == caller.id() || caller.is_admin()
        })
        .collect();

    let instances = app.instances.list().await.unwrap_or_default();
    let mut my_sessions = Vec::new();
    let mut proj_map: BTreeMap<String, ProjectFact> = BTreeMap::new();

    // 1. 收集已知项目（项目团队表 + 任务 + 可见会话）
    for pt in app.members.projects() {
        let _ = ensure_proj(&app, &mut proj_map, &pt.project);
    }
    for t in &all_tasks {
        if let Some(pf) = ensure_proj(&app, &mut proj_map, &t.project) {
            if t.status != TaskStatus::Done {
                pf.open_tasks += 1;
            }
            if t.status == TaskStatus::PendingReview {
                pf.pending_review += 1;
            }
            if pf.preview_url.is_none() {
                if let Some(url) = t.preview_url.as_ref().filter(|u| !u.trim().is_empty()) {
                    pf.preview_url = Some(url.clone());
                }
            }
        }
    }

    // 2. 统计会话：自己的会话列表 + 各项目正在跑/等人处理状态
    let member_names: HashMap<String, String> = app
        .members
        .list()
        .into_iter()
        .map(|m| {
            let n = if m.name.is_empty() { m.id.clone() } else { m.name };
            (m.id, n)
        })
        .collect();

    for v in &instances {
        if !members::can(&app, &caller, Perm::ReadSession(&v.row.id)) {
            continue;
        }
        let owner_id = members::session_owner(&app, &v.row.id);
        let chat = v.chat_ui.then(|| app.chat.brief(&v.row.id)).flatten();
        let board_state = if !v.running {
            "stopped".to_string()
        } else if let Some(b) = chat.as_ref().and_then(|c| c["board"].as_str()) {
            b.to_string()
        } else if v.busy == Some(true) {
            "working".to_string()
        } else {
            "idle".to_string()
        };
        let title = if !v.row.name.trim().is_empty() {
            v.row.name.clone()
        } else {
            v.row.id.clone()
        };

        if owner_id == caller.id() {
            my_sessions.push(MySession {
                id: v.row.id.clone(),
                name: title.clone(),
                workdir: v.row.workdir.clone(),
                launch: v.row.launch.clone(),
                running: v.running,
                state: board_state.clone(),
                task_id: v.task_id.clone(),
                updated_at: v.row.updated_at.clone(),
            });
        }

        if let Some(pf) = ensure_proj(&app, &mut proj_map, &v.row.workdir) {
            if v.running {
                pf.running_sessions += 1;
            }
            let turn_failed = chat.as_ref().and_then(|c| c.pointer("/turn/outcome").and_then(Value::as_str)) == Some("failed");
            if board_state == "attn" || turn_failed || v.error.is_some() {
                let since = chat
                    .as_ref()
                    .and_then(|c| c["since"].as_i64())
                    .filter(|&x| x > 0)
                    .unwrap_or(now);
                let stuck_ms = (now - since).max(0);
                let reason = if let Some(e) = &v.error {
                    e.clone()
                } else if turn_failed {
                    "failed".to_string()
                } else {
                    "attn".to_string()
                };
                pf.waiting_sessions.push(WaitingItem {
                    session_id: v.row.id.clone(),
                    title,
                    owner_name: member_names.get(&owner_id).cloned().unwrap_or_else(|| owner_id.clone()),
                    owner_id,
                    stuck_ms,
                    reason,
                });
            }
        }
    }

    my_sessions.sort_by(|a, b| b.running.cmp(&a.running).then_with(|| b.updated_at.cmp(&a.updated_at)));
    my_sessions.truncate(20);

    // 3. 并发补齐每个项目的今日提交数与活跃分支（最多取前 20 个，避免大机器拖慢首页）
    let mut projects: Vec<ProjectFact> = proj_map.into_values().collect();
    projects.sort_by(|a, b| {
        b.waiting_sessions
            .len()
            .cmp(&a.waiting_sessions.len())
            .then_with(|| b.running_sessions.cmp(&a.running_sessions))
            .then_with(|| b.open_tasks.cmp(&a.open_tasks))
            .then_with(|| a.name.cmp(&b.name))
    });

    let paths_for_git: Vec<String> = projects.iter().take(20).map(|p| p.path.clone()).collect();
    let git_results = tokio::task::spawn_blocking(move || {
        paths_for_git
            .into_iter()
            .map(|p| {
                let (branch, commits) = quick_git_facts(Path::new(&p));
                (p, branch, commits)
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();

    for (path, branch, commits) in git_results {
        if let Some(pf) = projects.iter_mut().find(|p| p.path == path) {
            pf.active_branch = branch;
            pf.today_commits = commits;
        }
    }

    Ok(Json(HomeSummary { solo, my_tasks, my_reviews, my_ask_human, my_sessions, projects }))
}

fn ensure_proj<'a>(app: &App, map: &'a mut BTreeMap<String, ProjectFact>, raw_path: &str) -> Option<&'a mut ProjectFact> {
    let key = members::project_key(raw_path);
    if key.is_empty() {
        return None;
    }
    Some(map.entry(key.clone()).or_insert_with(|| {
        let name = Path::new(&key)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&key)
            .to_string();
        let pt = app.members.project(&key);
        let doc_mode = crate::docs_git::is_doc_mode(&app.store, Path::new(&key));
        ProjectFact {
            path: key,
            name,
            running_sessions: 0,
            waiting_sessions: Vec::new(),
            open_tasks: 0,
            pending_review: 0,
            today_commits: 0,
            active_branch: None,
            preview_url: None,
            bound_groups: pt.groups.len(),
            doc_mode,
        }
    }))
}

/// 快速读一个目录的当前分支和今天提交数（不是 git 仓库返回 `(None, 0)`）
fn quick_git_facts(dir: &Path) -> (Option<String>, usize) {
    if !dir.is_dir() {
        return (None, 0);
    }
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .output();
    let Ok(out) = out else { return (None, 0) };
    if !out.status.success() {
        return (None, 0);
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let branch = (!branch.is_empty()).then_some(branch);
    let log = std::process::Command::new("git")
        .args(["rev-list", "--count", "--since=midnight", "HEAD"])
        .current_dir(dir)
        .output();
    let commits = log
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<usize>().ok())
        .unwrap_or(0);
    (branch, commits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_git_facts_non_repo_and_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(quick_git_facts(dir.path()), (None, 0));
        let run = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "t@looklook")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "t@looklook")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "hi").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
        let (branch, commits) = quick_git_facts(dir.path());
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(commits, 1);
    }

    /// 设计稿 §15 端到端验收场景（用三档真实角色 Admin / Member / Viewer + 假飞书跑通全部 6 条验收场景）
    #[tokio::test]
    async fn acceptance_section_15_all_six_scenarios() {
        use std::sync::Arc;
        use std::time::Duration;
        use crate::assistant_memory::{self, Actor, By, Edit, SHARED_SPACE};
        use crate::docs_git;
        use crate::feishu::fake::Fake;
        use crate::feishu::minutes::{import_meeting_minutes, MeetingEnded, MinutesOutcome, PollConfig};
        use crate::guard;
        use crate::members::{Caller, Members, Perm, ProjectTeam, Role, OWNER};
        use crate::paths::Paths;
        use crate::store::Store;
        use crate::tasks::{CreateTask, TaskFilter, TaskStatus, Tasks};

        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let paths = Paths { home: home.path().into(), ttyd: None, mux: None, termd: None, fonts: None, trzsz: None };
        let account = crate::account::Account::new(store.clone(), paths.clone(), "http://127.0.0.1:1", "").unwrap();
        let instances = crate::instances::Instances::new(store.clone(), paths.clone());
        let chat = crate::chat::Chat::new(store.clone(), paths.clone(), instances.clone());
        let members = Members::new(store.clone());
        let tasks = Tasks::new(store.clone());
        let metrics = crate::metrics::Metrics::new();
        let app: App = Arc::new(crate::gateway::Inner {
            direct: crate::direct_tls::Direct::new(store.clone(), 1),
            shared: Arc::new(crate::shared_pcs::SharedPcs::new(store.clone())),
            members: members.clone(),
            tasks: tasks.clone(),
            translator: crate::translator::Translator::new(store.clone(), paths.home.clone(), metrics.egress.clone()),
            account: account.clone(),
            instances,
            updater: crate::updater::Updater::new(store.clone(), paths.clone(), account.clone(), tokio_util::sync::CancellationToken::new()),
            metrics,
            relay_watch: crate::relay_watch::RelayWatch::new(account.clone()),
            transfers: crate::transfer::Transfers::new(paths.clone()),
            chat,
            store: store.clone(),
            paths: paths.clone(),
            ui_addr: "127.0.0.1:0".parse().unwrap(),
            http: crate::gateway::proxy_client(),
            access: Default::default(),
            limiter: Default::default(),
            resolved: Default::default(),
            lan_ips: vec![],
            remote: Default::default(),
            rtc: Default::default(),
            outbound: Default::default(),
            ssh_transfer: Default::default(),
            sync: Default::default(),
            notify: Default::default(),
            plugins: crate::plugins::Plugins::new(paths.clone(), account, ""),
        });

        // 三个角色：管理员（owner）、研发（ou_dev: Member）、产品（ou_pm: Viewer）
        assert!(members.is_solo());
        let inv_dev = members.create_invite(Role::Member, OWNER, 3_600_000).unwrap();
        let dev_m = members.use_invite(&inv_dev.token, "ou_dev", "陈默", "").unwrap();
        let inv_pm = members.create_invite(Role::Viewer, OWNER, 3_600_000).unwrap();
        let pm_m = members.use_invite(&inv_pm.token, "ou_pm", "苏念", "").unwrap();
        assert!(!members.is_solo());
        assert_eq!(members.count(), 3);

        let admin = members.owner_caller();
        let dev = Caller::internal(dev_m.clone(), false);
        let pm = Caller::internal(pm_m.clone(), false);

        // ---- 场景 1：文档项目自动提交、改动高亮、只读活分享、管理员回退（协作者只能看） ----
        let doc_dir = tempfile::tempdir().unwrap();
        let doc_proj = members::project_key(&doc_dir.path().display().to_string());
        std::fs::write(doc_dir.path().join("plan.md"), "# 方案\n\n周期四周。\n").unwrap();
        let _ = docs_git::auto_commit_turn(&store, doc_dir.path(), OWNER, "claude", "初始化方案").unwrap();
        assert!(!members::can(&app, &pm, Perm::EditDocs(&doc_proj)), "默认协作者不能改文档");
        members
            .set_project(ProjectTeam { project: doc_proj.clone(), owners: vec![dev.id().into()], groups: vec!["oc_g1".into()], viewer_can_edit: true })
            .unwrap();
        assert!(!members::can(&app, &pm, Perm::EditDocs(&doc_proj)), "协作者只能问、不能动手：开着 viewer_can_edit 也不能改");
        assert!(!members::can(&app, &pm, Perm::NewChat), "协作者不能开会话");
        assert!(!members::can(&app, &pm, Perm::Terminal), "协作者不能开终端");
        std::fs::write(doc_dir.path().join("plan.md"), "# 方案\n\n交付节奏压到两周。\n").unwrap();
        let c2 = docs_git::auto_commit_turn(&store, doc_dir.path(), dev.id(), "claude", "把交付节奏压到两周").unwrap().unwrap();
        assert_eq!(c2.member_id, dev.id());
        let hist = docs_git::doc_history(doc_dir.path(), "plan.md", 10).unwrap();
        assert!(hist.len() >= 2);
        let prev_sha = hist[1].commit.clone();
        // 管理员回退到上一版
        let _rb = docs_git::doc_rollback(&store, doc_dir.path(), "plan.md", &prev_sha, &admin).unwrap();
        assert!(std::fs::read_to_string(doc_dir.path().join("plan.md")).unwrap().contains("周期四周"));

        // ---- 场景 2：产品建任务 → 研发 worktree 干完 → 推待验收带预览链接 → 产品通过 → 研发合入清 worktree ----
        let repo = tempfile::tempdir().unwrap();
        let run_git = |cwd: &Path, args: &[&str]| {
            let st = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_AUTHOR_NAME", "陈默")
                .env("GIT_AUTHOR_EMAIL", "ou_dev@looklook")
                .env("GIT_COMMITTER_NAME", "陈默")
                .env("GIT_COMMITTER_EMAIL", "ou_dev@looklook")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(repo.path(), &["init", "-b", "main"]);
        std::fs::write(repo.path().join("app.txt"), "v1\n").unwrap();
        run_git(repo.path(), &["add", "."]);
        run_git(repo.path(), &["commit", "-m", "init"]);

        let t = tasks
            .create(
                &pm,
                CreateTask {
                    project: repo.path().display().to_string(),
                    title: "实现导出功能".into(),
                    description: Some("支持导出 Markdown".into()),
                    acceptance: Some("点击导出可下载".into()),
                    assignee: Some(dev.id().into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(t.status, TaskStatus::Todo);
        // 模拟研发开跑建立 worktree 并在其中提交改动
        let wt = crate::chat::worktree::create_task_worktree(repo.path(), &t.id).unwrap();
        let mut t_run = tasks.require_get(&t.id).unwrap();
        t_run.status = TaskStatus::InProgress;
        t_run.worktree_path = Some(wt.path.display().to_string());
        t_run.worktree_branch = Some(wt.branch.clone());
        let _ = tasks.update(&dev, &t.id, crate::tasks::UpdateTask { status: Some(TaskStatus::InProgress), ..Default::default() }).unwrap();
        std::fs::write(wt.path.join("app.txt"), "v2-export\n").unwrap();
        run_git(&wt.path, &["add", "."]);
        run_git(&wt.path, &["commit", "-m", "add export"]);
        let _sub = tasks::submit_review(&app, &dev, &t.id, Some("已完成导出"), Some("https://preview.test/export")).await.unwrap();
        let rev = tasks::review(&app, &pm, &t.id, true, None).await.unwrap();
        assert_eq!(rev.task.status, TaskStatus::Done);
        // 合并 worktree 到 main 并清理 worktree
        let merged = crate::chat::worktree::rebase_and_merge(repo.path(), &wt.path, &wt.branch).unwrap();
        assert!(merged.merged);
        crate::chat::worktree::remove_worktree(repo.path(), &wt.path, &wt.branch).unwrap();
        assert!(!wt.path.exists(), "合入后 worktree 已清理");
        assert_eq!(std::fs::read_to_string(repo.path().join("app.txt")).unwrap(), "v2-export\n");

        // ---- 场景 3：全权执行 + guard 只有拒绝规则，命中直接拒绝不问人 ----
        let mut g = guard::load(&store);
        g.builtin_on.push("rm_wide".into());
        guard::save(&app, &g).unwrap();
        let g = guard::load(&store);
        assert!(guard::check(&g, "rm -rf /").is_some(), "硬红线直接拒绝");
        assert!(guard::check(&g, "cargo test").is_none(), "普通命令直接放行");

        // ---- 场景 4：共享记忆待确认 → 项目负责人同意 → 新会话注入摘要 ----
        let proj_page = format!("---\nname: doc\ndescription: 文档空间约定\npath: {doc_proj}\n---\n\n发布前必须跑全量测试。\n");
        let who = Actor { by: By::Brain, why: "沉淀规范".into(), member_id: Some(pm.id().into()), project: Some(doc_proj.clone()), ..Default::default() };
        let out = assistant_memory::apply_in(&paths, SHARED_SPACE, Edit::Put { page: "projects/doc".into(), text: proj_page }, &who, &[]).unwrap();
        let pend = out.pending.expect("共享空间写入必须进待确认");
        assert!(!assistant_memory::can_approve_shared_pending(&app, &pm, &pend), "普通协作者不能批待确认");
        assert!(assistant_memory::can_approve_shared_pending(&app, &dev, &pend), "项目负责人可以批本项目的待确认");
        let _ = assistant_memory::pending_confirm_in(&paths, SHARED_SPACE, &pend.id).unwrap();
        let summary = crate::gateway::assistant::shared_project_summary(&paths, &doc_proj).unwrap_or_default();
        assert!(summary.contains("发布前必须跑全量测试"), "确认后新会话自动注入摘要应包含该约定");

        // ---- 场景 5：飞书普通会议结束 → 录制轮询 → 妙记自动进 <项目>/妙记/ ----
        let fake = Fake::start().await;
        let api = crate::feishu::Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let meeting = MeetingEnded { meeting_id: "meeting_ok".into(), topic: "版本评审".into(), date: "2026-12-06".into(), participants: vec!["ou_pm".into()] };
        let m_out = import_meeting_minutes(
            &api,
            &meeting,
            "oc_g1",
            &doc_proj,
            "https://team.test",
            "",
            false,
            PollConfig { initial_delay: Duration::ZERO, retry_interval: Duration::from_millis(5), max_wait: Duration::from_secs(2) },
        )
        .await
        .unwrap();
        let MinutesOutcome::Imported { path: min_path, .. } = m_out else { panic!("expected Imported, got {m_out:?}") };
        assert!(min_path.exists() && min_path.to_string_lossy().contains("妙记"));

        // ---- 场景 6：移除另外两个成员 → 回到单人样式（is_solo=true），任务和共享记忆保留 ----
        members.remove("ou_dev").unwrap();
        members.remove("ou_pm").unwrap();
        assert!(members.is_solo(), "回到 1 人团队");
        assert_eq!(tasks.list(&TaskFilter::default()).unwrap().len(), 1, "任务数据保留");
        assert!(crate::gateway::assistant::shared_project_summary(&paths, &doc_proj).is_some(), "共享记忆保留");
    }
}

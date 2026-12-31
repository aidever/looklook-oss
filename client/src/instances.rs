//! 终端实例由 looklook-termd 保持，关闭浏览器或重启客户端不会结束里面的任务。
//! 网关用 `/i/{id}/…` 接入；不再启动旧后端或迁移旧进程。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tokio::process::Command;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::LocalError;
use crate::paths::Paths;
use crate::settings::Settings;
use crate::store::{InstanceRow, Store};
use crate::termd_client::TermdClient;
use crate::util::{now_rfc3339, random_id};
use term_proto::{CaptureMode, CreateSessionReq, SessionInfo};

pub const PORT_RANGE: (u16, u16) = (41000, 41999);
const LAUNCHES: &[&str] = &["shell", "codex", "claude", "agy", "custom"];
const ORPHAN_SWEEP: Duration = Duration::from_secs(60);
/// 有对话界面的启动类型（Claude Code：docs/CLAUDE_UI.md；Codex：docs/CODEX_UI.md）；
/// 前端 `src-ui/shared/chat.js` 的 `CHAT_LAUNCHES` 要一起改。
pub const CHAT_LAUNCHES: &[&str] = &["claude", "codex", "agy"];

fn has_chat(launch: &str) -> bool {
    CHAT_LAUNCHES.contains(&launch)
}

pub(crate) fn require_workdir(dir: &str) -> Result<(), LocalError> {
    if Path::new(dir).is_absolute() {
        match std::fs::metadata(dir) {
            Ok(m) if m.is_dir() => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(LocalError::new("WORKDIR_DENIED").with("path", dir));
            }
            _ => {}
        }
    }
    Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", dir))
}

pub struct Instances {
    store: Arc<Store>,
    paths: Paths,
    pub termd: Arc<TermdClient>,
    shell: String,
    /// Reserve database IDs/ports when creating a record. Never hold it over daemon IO.
    create_op: tokio::sync::Mutex<()>,
    session_ops: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    /// 终端新建/删除时加一：账户据此去抖上报终端列表（多设备路由表，服务端 docs/05 §5）
    changed: tokio::sync::watch::Sender<u64>,
    /// 会话停掉时发出会话 id：对话模式的程序不由 termd 管理（Codex 共用的 app-server、Claude Code stream-json 进程），
    /// 要由对话那边放下（见 `Chat::watch_stops`），否则会话停了对话还占着（别的程序打开提示被占用）
    stopped: tokio::sync::broadcast::Sender<String>,
    /// 新建时填的“第一句话”：只在第一次建会话时用一次（重启、开机自启不会再发），见 [`Instances::ensure_session`]
    first_prompt: Mutex<HashMap<String, String>>,
    /// 新建时要接着的以前的对话：同第一句话，只在第一次建会话时用一次
    first_resume: Mutex<HashMap<String, Resume>>,
    /// 上次看会话里在跑什么的结果（见 [`Instances::probe_all`]）
    titles: Mutex<Probed>,
    /// 上次把“打开过”写进数据库的时间（[`Instances::mark_opened`] 一分钟最多写一次）
    opened: Mutex<HashMap<String, Instant>>,
    /// 用户最近一次输入的时间（毫秒）和上次写进数据库的时间，见 [`Instances::note_input`]
    inputs: Mutex<HashMap<String, (i64, i64)>>,
}

/// 用户最近一次在这个会话里输入的时间（毫秒）：终端里打字、粘贴，对话里发消息、回答确认、停下。
/// 会话列表按它排（AI 在后台输出不算，列表不会跟着跳）
fn input_key(id: &str) -> String {
    format!("instance_input.{id}")
}

/// 输入时间多久最多写一次数据库（内存里每次都更新；客户端重启最多丢这么久）
const INPUT_SAVE_MS: i64 = 15_000;

/// 最近一次在界面上打开这个会话的时间（毫秒，界面开着它时每几分钟报一次）：自动停掉很久没打开的会话用（idle_stop.rs）
/// 谁开的这个会话：成员 id（members.rs；以前存的是操作员名字，启动时迁成成员 id）。没记下的算主人的
fn by_key(id: &str) -> String {
    format!("instance_by.{id}")
}

/// “仅自己可见”：只有会话主人和管理员看得见（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §4）
fn private_key(id: &str) -> String {
    format!("instance_private.{id}")
}

/// 属于哪个任务（tasks.rs 填，§6）
fn task_key(id: &str) -> String {
    format!("instance_task.{id}")
}

/// 接管前的主人（接管时记下，界面显示“从谁那里接管”）
fn prev_by_key(id: &str) -> String {
    format!("instance_prev_by.{id}")
}

/// 操作人署名：去掉控制字符和看不见的排版字符（零宽、方向控制），空白并成一个，最多 32 个字。
pub fn clean_operator(s: &str) -> String {
    let invisible = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
    let kept: String = s.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !invisible(*c)).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(32).collect::<String>().trim_end().to_string()
}

fn keep_running_key(id: &str) -> String {
    format!("instance_keep_running.{id}")
}

fn opened_key(id: &str) -> String {
    format!("instance_opened.{id}")
}

/// 很久没打开被自动停掉时正在写的对话：下次启动接着它（只用一次）
pub(crate) fn idle_resume_key(id: &str) -> String {
    format!("instance_idle_resume.{id}")
}

/// 终端前台面板（见 [`Instances::panes`]）
struct PaneInfo {
    pid: u32,
    /// 前台程序名
    command: String,
    title: Option<String>,
}

/// 停止前读取的一台终端，而不是重建整个会话列表。
#[derive(Debug, PartialEq, Eq)]
struct IdlePane {
    pid: u32,
    command: String,
    activity_at: i64,
    blocked: bool,
}

/// [`Instances::probe_all`] 的结果：终端 ID → …
#[derive(Default)]
struct Probed {
    at: Option<Instant>,
    titles: HashMap<String, String>,
    convs: HashMap<String, String>,
    tools: HashMap<String, &'static str>,
    busy: HashMap<String, bool>,
    fg: HashMap<String, String>,
}

impl Probed {
    fn fill(&self, v: &mut View) {
        let id = &v.row.id;
        v.agent_title = self.titles.get(id).cloned();
        v.conv_id = self.convs.get(id).cloned();
        v.tool = self.tools.get(id).copied();
        v.busy = self.busy.get(id).copied();
        v.fg = self.fg.get(id).cloned();
    }
}

/// 接着以前的对话（会话页的“以前的对话”，见 history.rs）：`fork` 为复制一份接着，原来的不动
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub id: String,
    #[serde(default)]
    pub fork: bool,
}

/// 这个终端接着的是哪个对话（`instance_resume.{id}`），以前的对话列表据此标出“已在看看里”
pub fn resume_key(id: &str) -> String {
    format!("instance_resume.{id}")
}

#[derive(Debug, Serialize)]
pub struct View {
    #[serde(flatten)]
    pub row: InstanceRow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<i64>,
    /// 会话已启动，可以打开
    pub running: bool,
    /// 跑在 looklook-termd 上（`looklook attach`、用本机终端打开要它；别的电脑上的会话据此决定给不给这个选项）
    pub termd: bool,
    /// 终端会话里的进程还在
    pub task_alive: Option<bool>,
    pub started_at: Option<String>,
    pub last_activity_at: Option<String>,
    /// 用户最近一次在这里输入的时间（见 [`Instances::note_input`]）；没记过时 null
    pub input_at: Option<String>,
    pub error: Option<String>,
    pub url: String,
    /// 以全部权限启动（仅 Codex / Claude Code / Antigravity）
    pub full_access: bool,
    /// 用户已确认以 root 身份带全部权限启动
    pub root_confirmed: bool,
    /// Claude Code 带对话界面启动（docs/CLAUDE_UI.md）
    pub chat_ui: bool,
    /// 名字是用户自己起的（新建时填了名称、之后改过名）；界面上 agent 的会话名为主，它为辅
    pub name_custom: bool,
    /// agent 自己的会话名：对话标题（/rename、自动标题），否则 agent 设置的终端标题（见 [`Instances::probe_all`]）
    pub agent_title: Option<String>,
    /// 现在在跑的 AI 工具（session_probe.rs 认出来的，普通终端里手动起的也算）；没有时 null
    pub tool: Option<&'static str>,
    /// 在忙：AI 工具在回复、跑工具，普通终端有命令在跑（不在提示符）；不知道时 null
    pub busy: Option<bool>,
    /// 普通终端在跑的前台程序（`npm`、`vim`…）；在提示符或认不出时 null
    pub fg: Option<String>,
    /// 正在写的是哪个对话（history.rs 的会话号，同样见 [`Instances::probe_all`]）；不知道时 null
    pub conv_id: Option<String>,
    /// 在 Docker 容器里运行（docker.rs）
    pub container: Option<crate::docker::Container>,
    /// Claude Code 用哪个账号 / 接口（claude_profiles.rs）；新建时记下的，没记下时 null
    pub claude_profile: Option<String>,
    /// Codex 用哪个配置（codex_profiles.rs）；新建时记下的，没记下时 null
    pub codex_profile: Option<String>,
    /// Antigravity 用哪个账号（agy_profiles.rs）；新建时记下的，没记下时 null
    pub agy_profile: Option<String>,
    /// 谁开的（成员 id，members.rs）；没记下时 null（算主人的）。接管后是接管的人
    pub created_by: Option<String>,
    /// 属于哪个任务（tasks.rs）；不属于任务时 null
    pub task_id: Option<String>,
    /// 仅自己可见（只有主人和管理员能看）
    pub private: bool,
    pub keep_running: bool,
}

/// 启动选项（不在 SQLite 的 instances 表里，单独存在 kv：`instance_opts.{id}`）。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Opts {
    #[serde(default)]
    pub full_access: bool,
    #[serde(default)]
    pub root_confirmed: bool,
    /// Claude Code：注入 hooks 启动，管理台多一个“对话”视图（docs/CLAUDE_UI.md）
    #[serde(default)]
    pub chat_ui: bool,
    /// 名字是用户自己起的
    #[serde(default)]
    pub name_custom: bool,
    /// 对话模式的 Claude Code 由看看通过 stream-json 驱动（docs/CLAUDE_SDK.md），终端里是 shell。
    /// 新建的都是；之前建的（TUI + hooks）保持原样，在编辑里重新打开对话界面后才换
    #[serde(default)]
    pub sdk: bool,
    /// 该会话是否运行在 `looklook-termd` 上（旧记录读不到此字段时为 false，用于升级）。
    #[serde(default)]
    pub termd: bool,
}

/// 第一句话最长多少个字符（太长的请在会话里粘贴）
const PROMPT_MAX: usize = 4000;

fn opts_key(id: &str) -> String {
    format!("instance_opts.{id}")
}

/// 会话所在的 Docker 容器（只在新建时设置）
fn container_key(id: &str) -> String {
    format!("instance_container.{id}")
}

/// agent 会话名多久重新算一次（要读对话记录、问 termd）
const TITLE_TTL: Duration = Duration::from_secs(5);

/// Codex 也有对话界面了（docs/CODEX_UI.md）。之前 Codex 终端的 `chat_ui` 是被强制关掉的，不是用户选的，
/// 所以升级后给已有的 Codex 终端打开一次（和新建时的默认一样），下次启动生效；之后用户关掉的不再动。
fn enable_codex_chat_once(store: &Store) {
    const DONE: &str = "migrate.codex_chat_ui";
    if store.get::<bool>(DONE).ok().flatten().is_some() {
        return;
    }
    let Ok(rows) = store.instances() else { return };
    for r in rows.iter().filter(|r| r.launch == "codex") {
        let mut o: Opts = store.get(&opts_key(&r.id)).ok().flatten().unwrap_or_default();
        if !o.chat_ui {
            o.chat_ui = true;
            let _ = store.set(&opts_key(&r.id), &o);
        }
    }
    let _ = store.set(DONE, &true);
}

#[derive(Debug, Default, Deserialize)]
pub struct Input {
    /// Only a trusted local branch or orchestration operation may supply lineage.
    #[serde(skip)]
    pub project_parent: Option<String>,
    /// 由网关核对过的随手聊专用父目录。每份会话单独存文件。
    #[serde(skip)]
    pub quick_directory: bool,
    pub name: Option<String>,
    pub workdir: Option<String>,
    pub launch: Option<String>,
    pub command: Option<String>,
    pub shell: Option<String>,
    pub auto_start: Option<bool>,
    pub full_access: Option<bool>,
    pub root_confirmed: Option<bool>,
    pub chat_ui: Option<bool>,
    /// 第一句话（会话页开始页的输入框）：AI 工具作为启动参数交给它，普通终端当作启动后运行的命令。只在新建时有效
    pub prompt: Option<String>,
    /// 接着以前的对话（只在新建时有效，和第一句话不能同时用）
    pub resume: Option<Resume>,
    /// 名字是用户自己填的（不是按第一句话、对话标题取的）
    pub name_custom: Option<bool>,
    /// 在 Docker 容器里运行：容器名和容器里的目录（只在新建时有效）
    pub container: Option<ContainerInput>,
    /// Claude Code 用哪个账号 / 接口（claude_profiles.rs）；不填用当前默认。只在新建时有效
    pub claude_profile: Option<String>,
    /// Codex 用哪个配置（codex_profiles.rs）；不填用当前默认。只在新建时有效
    #[serde(default)]
    pub codex_profile: Option<String>,
    /// Antigravity 用哪个账号（agy_profiles.rs）；不填用当前默认。只在新建时有效，只管对话模式（终端里的 agy 没法换账号目录）
    #[serde(default)]
    pub agy_profile: Option<String>,
    /// `agy_profile` 是 `"auto"` 时按哪个模型的额度挑账号（草稿页选的模型；不填按 agy 默认的 Gemini）
    #[serde(default)]
    pub agy_model: Option<String>,
    /// 谁开的：成员 id。网关按当前请求的成员填（界面传来的不算），只在新建时有效
    #[serde(default)]
    pub created_by: Option<String>,
    /// 属于哪个任务（tasks.rs 建会话时填），只在新建时有效
    #[serde(default)]
    pub task_id: Option<String>,
    /// 仅自己可见，只在新建时有效（之后用 [`Instances::set_private`]）
    #[serde(default)]
    pub private: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ContainerInput {
    pub name: String,
    pub dir: String,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Instances {
    pub fn new(store: Arc<Store>, paths: Paths) -> Arc<Self> {
        let termd = Arc::new(TermdClient::new(paths.clone()));
        tracing::info!(termd = ?paths.termd, "终端后端");
        if termd.available() {
            enable_codex_chat_once(&store);
        }
        crate::claude_profiles::migrate(&store, &paths.home);
        crate::codex_profiles::migrate(&store, &paths.home);
        Arc::new(Self {
            store,
            paths,
            termd,
            shell: crate::shells::login_shell(),
            create_op: tokio::sync::Mutex::new(()),
            session_ops: Mutex::new(HashMap::new()),
            changed: tokio::sync::watch::channel(0).0,
            stopped: tokio::sync::broadcast::channel(64).0,
            first_prompt: Mutex::new(HashMap::new()),
            first_resume: Mutex::new(HashMap::new()),
            titles: Mutex::new(Probed::default()),
            opened: Mutex::new(HashMap::new()),
            inputs: Mutex::new(HashMap::new()),
        })
    }

    async fn session_op(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let op = {
            let mut ops = lock(&self.session_ops);
            if let Some(op) = ops.get(id).and_then(Weak::upgrade) {
                op
            } else {
                // Drop lock entries for completed operations; waiting callers keep a strong Arc.
                ops.retain(|_, op| op.strong_count() > 0);
                let op = Arc::new(tokio::sync::Mutex::new(()));
                ops.insert(id.to_owned(), Arc::downgrade(&op));
                op
            }
        };
        op.lock_owned().await
    }

    pub fn is_persistent(&self) -> bool { self.termd.available() }

    fn is_persistent_for(&self, _id: &str) -> bool { self.is_persistent() }

    pub fn instance_name(&self, id: &str) -> Option<String> {
        self.store.instance(id).ok().flatten().map(|r| r.name)
    }

    /// 已启动会话的目标 ID。
    pub async fn endpoint(&self, id: &str) -> Option<String> {
        let row = self.store.instance(id).ok().flatten()?;
        row.want_running.then_some(row.id)
    }

    /// 订阅“终端列表变了”（新建、删除）。
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn bump(&self) {
        self.changed.send_modify(|v| *v += 1);
    }

    /// 下次列会话时重新看对话标题（对话改了名，不等 5 秒的缓存过期）
    pub fn refresh_titles(&self) {
        lock(&self.titles).at = None;
    }

    pub fn shell(&self) -> &str {
        &self.shell
    }

    pub fn session_name(id: &str) -> String {
        format!("ll_{id}")
    }

    // ---------------- 查询 ----------------

    pub async fn list(&self) -> Result<Vec<View>, LocalError> {
        let mut rows = self.store.instances()?;
        // 助理的大脑（含各成员个人助理、共享助理线程）与跑腿都是隐藏会话，不列在会话列表里
        rows.retain(|r| r.archived_at.is_none() && !crate::assistant::is_hidden(&self.store, &r.id));
        let termd = self.termd_sessions_map().await;
        let mut views: Vec<View> = rows.into_iter().map(|r| self.view_with(r, &termd)).collect();
        let stale = lock(&self.titles).at.is_none_or(|at| at.elapsed() >= TITLE_TTL);
        if stale {
            let probed = self.probe_all(&views).await;
            *lock(&self.titles) = probed;
            let cache = lock(&self.titles);
            for v in &mut views {
                cache.fill(v);
            }
        }
        Ok(views)
    }

    pub fn archived(&self) -> Result<Vec<View>, LocalError> {
        let mut views: Vec<_> = self.store.instances()?.into_iter()
            .filter(|r| r.archived_at.is_some() && !crate::assistant::is_hidden(&self.store, &r.id))
            .map(|r| self.view_with(r, &HashMap::new())).collect();
        views.sort_by_key(|v| std::cmp::Reverse(v.row.archived_at));
        Ok(views)
    }

    pub fn archived_view(&self, id: &str) -> Result<Option<View>, LocalError> {
        Ok(self.store.instance_including_archived(id)?.filter(|r| r.archived_at.is_some()).map(|r| self.view_with(r, &HashMap::new())))
    }

    pub async fn get(&self, id: &str) -> Result<View, LocalError> {
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        Ok(self.view_with(row, &self.termd_sessions_map().await))
    }

    async fn termd_sessions_map(&self) -> HashMap<String, SessionInfo> {
        self.termd
            .list_sessions_if_running()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect()
    }

    /// 这个会话是不是本机的（`127.0.0.1` 直接处理，不往其他电脑转发）。
    pub fn exists(&self, id: &str) -> bool {
        self.store.instance_including_archived(id).ok().flatten().is_some()
    }

    /// 本机全部会话的 id（补齐 `/api/rtc/devices` 里本机的 `terminals`，不等平台下一轮心跳）。
    pub fn ids(&self) -> Vec<String> {
        self.store.instances().map(|rows| rows.into_iter().map(|r| r.id).collect()).unwrap_or_default()
    }

    fn view_with(&self, row: InstanceRow, termd: &HashMap<String, SessionInfo>) -> View {
        let opts = self.opts(&row.id);
        let session = termd.get(&row.id);
        let task_alive = Some(session.is_some_and(|s| s.alive));
        let running = row.want_running && session.is_some();
        let started_at = session.map(|s| crate::util::fmt_ms(s.created_at_ms));
        let last_activity_at = session.map(|s| crate::util::fmt_ms(s.last_output_at_ms));
        let workspace_id = self.store.with(|db| {
            db.query_row("SELECT workspace_id FROM instances WHERE id=?1", [&row.id], |r| r.get(0))
        }).unwrap_or_default();
        let mut v = View {
            workspace_id,
            termd: true,
            full_access: opts.full_access,
            root_confirmed: opts.root_confirmed,
            chat_ui: opts.chat_ui,
            name_custom: opts.name_custom,
            agent_title: None,
            conv_id: None,
            tool: None,
            busy: None,
            fg: None,
            claude_profile: crate::claude_profiles::pinned(&self.store, &row.id),
            codex_profile: crate::codex_profiles::pinned(&self.store, &row.id),
            agy_profile: crate::agy_profiles::pinned(&self.store, &row.id),
            created_by: self.store.get::<String>(&by_key(&row.id)).ok().flatten(),
            task_id: self.task_id(&row.id),
            private: self.is_private(&row.id),
            keep_running: self.keep_running(&row.id),
            container: self.container(&row.id),
            running,
            task_alive,
            started_at,
            last_activity_at,
            input_at: self.input_at(&row.id).map(crate::util::fmt_ms),
            error: None,
            url: format!("/i/{}/", row.id),
            row,
        };
        if v.row.archived_at.is_some() {
            v.agent_title = self.store.get(&format!("archive_title.{}", v.row.id)).ok().flatten();
        } else {
            lock(&self.titles).fill(&mut v);
        }
        v
    }

    /// 谁开的（成员 id）；没记下时 None（算主人的，见 `members::session_owner`）
    pub fn created_by(&self, id: &str) -> Option<String> {
        self.store.get::<String>(&by_key(id)).ok().flatten().filter(|s| !s.is_empty())
    }

    /// 换会话的主人（接管）：记下原来的主人，返回原来的（没记下的是主人 `owner`）
    pub fn set_created_by(&self, id: &str, member: &str) -> Result<String, LocalError> {
        let prev = self.created_by(id).unwrap_or_else(|| crate::actor::OWNER.to_string());
        self.store.set(&by_key(id), &member)?;
        if prev != member {
            self.store.set(&prev_by_key(id), &prev)?;
        }
        Ok(prev)
    }

    /// 接管前的主人（没被接管过是 None）
    pub fn prev_created_by(&self, id: &str) -> Option<String> {
        self.store.get::<String>(&prev_by_key(id)).ok().flatten()
    }

    pub fn keep_running(&self, id: &str) -> bool {
        self.store.get::<bool>(&keep_running_key(id)).map(|v| v.unwrap_or(false)).unwrap_or(true)
    }

    pub async fn set_keep_running(&self, id: &str, on: bool) -> Result<(), LocalError> {
        let _g = self.session_op(id).await;
        self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        self.store.set(&keep_running_key(id), &on)?;
        self.bump();
        Ok(())
    }

    pub fn is_private(&self, id: &str) -> bool {
        self.store.get::<bool>(&private_key(id)).ok().flatten().unwrap_or(false)
    }

    pub fn set_private(&self, id: &str, on: bool) -> Result<(), LocalError> {
        if on {
            self.store.set(&private_key(id), &true)?;
        } else {
            self.store.remove(&private_key(id))?;
        }
        Ok(())
    }

    /// 属于哪个任务
    pub fn task_id(&self, id: &str) -> Option<String> {
        self.store.get::<String>(&task_key(id)).ok().flatten().filter(|s| !s.is_empty())
    }

    /// 挂到某个任务下（None = 不属于任务）。tasks.rs 用
    pub fn set_task(&self, id: &str, task: Option<&str>) -> Result<(), LocalError> {
        match task.map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => self.store.set(&task_key(id), &t)?,
            None => self.store.remove(&task_key(id))?,
        }
        Ok(())
    }

    pub fn container(&self, id: &str) -> Option<crate::docker::Container> {
        self.store.get::<crate::docker::Container>(&container_key(id)).ok().flatten()
    }

    /// 看每个在跑的会话里现在在跑什么（session_probe.rs）：哪个 AI 工具、会话名、忙不忙。
    /// 会话名：
    /// 1. 对话标题（history.rs：/rename > 自动标题 > 摘要 > 第一句话）。是哪个对话：对话界面 hooks 记下的会话号、
    ///    接着以前的对话时的会话号、工具自己说的（Claude Code 的 sessions 文件、Codex 开着的记录文件）；都没有时，
    ///    同一文件夹里只有这一个该工具的会话，就取工具进程启动之后**开始**的最新那个对话（不按最近有动静的取，
    ///    不然别处的对话一有动静，名字就跟着变）。
    /// 2. agent 设置的终端标题（例如 Claude Code 的“✳ 修登录页”），去掉前面的状态符号。
    /// 容器里的会话看不到进程、拿不到对话记录，只用会话的类型和 2。
    async fn probe_all(&self, views: &[View]) -> Probed {
        let mut out = Probed { at: Some(Instant::now()), ..Default::default() };
        let live: Vec<&View> = views.iter().filter(|v| v.task_alive == Some(true)).collect();
        if live.is_empty() {
            return out;
        }
        let panes = self.panes().await;
        let claude_dirs = self.claude_dirs();
        // 拍进程表、读文件：放到阻塞线程里
        let targets: Vec<(String, u32)> =
            live.iter().filter(|v| v.container.is_none()).filter_map(|v| Some((v.row.id.clone(), panes.get(&Self::session_name(&v.row.id))?.pid))).collect();
        let probes: HashMap<String, crate::session_probe::Found> = tokio::task::spawn_blocking(move || {
            let snap = crate::session_probe::Snapshot::take();
            let dets = crate::session_probe::detectors();
            targets
                .into_iter()
                .filter_map(|(id, pid)| {
                    let tree: Vec<&crate::session_probe::ProcInfo> = snap.get(pid).into_iter().chain(snap.descendants(pid)).collect();
                    let ctx = crate::session_probe::Ctx { tree: &tree, claude_dirs: &claude_dirs };
                    Some((id, crate::session_probe::probe(&dets, &ctx)?))
                })
                .collect()
        })
        .await
        .unwrap_or_default();
        // 每个会话的工具：认出来的；看不到进程的（容器里、没有可观察的前台）按会话类型
        let tool_of = |v: &View| -> Option<&'static str> {
            self.resolve_tool(v, probes.get(&v.row.id), panes.contains_key(&Self::session_name(&v.row.id)))
        };
        let mut convs = vec![];
        let codex_homes = crate::history::codex_homes_for(&self.paths.home);
        for agent in crate::history::AGENTS {
            if live.iter().any(|v| v.container.is_none() && tool_of(v) == Some(agent)) {
                let accounts = if agent == "codex" { crate::history::index::accounts(&self.store, &self.paths.home) } else { vec![] };
                convs.extend(crate::history::list(crate::history::Query {
                    agent: Some(agent.to_string()),
                    limit: Some(500),
                    codex_homes: if agent == "codex" { codex_homes.clone() } else { vec![] },
                    accounts,
                    ..Default::default()
                }).await);
            }
        }
        let bound: HashMap<&str, String> = live
            .iter()
            .filter(|v| v.container.is_none())
            .filter_map(|v| {
                let id = v.row.id.as_str();
                let conv = self.resolve_bound(v, probes.get(id))?;
                Some((id, conv))
            })
            .collect();
        let taken: HashSet<&str> = bound.values().map(String::as_str).collect();
        let ui_driven = |v: &View| self.agy_acp_mode(&v.row) || self.claude_sdk_mode(&v.row) || self.codex_app_mode(&v.row);
        for v in &live {
            let id = v.row.id.as_str();
            let tool = tool_of(v);
            let pane = panes.get(&Self::session_name(id));
            if let Some(t) = tool {
                out.tools.insert(id.to_string(), t);
            }
            // 在忙：工具自己说的；普通终端看前台程序是不是 shell（对话模式的 agy 终端标签只是普通 shell，不拿它的探测结果当忙状态）
            match (tool, probes.get(id)) {
                (Some(_), Some(f)) if !self.agy_acp_mode(&v.row) => {
                    if let Some(b) = f.busy {
                        out.busy.insert(id.to_string(), b);
                    }
                }
                (None, _) => {
                    if let Some(p) = pane.filter(|p| !p.command.is_empty()) {
                        let idle = crate::session_probe::is_shell(&p.command);
                        out.busy.insert(id.to_string(), !idle);
                        if !idle {
                            out.fg.insert(id.to_string(), p.command.clone());
                        }
                    }
                }
                _ => {}
            }
            let conv = match tool.filter(|t| crate::history::AGENTS.contains(t)) {
                None => None,
                Some(_) if v.container.is_some() => None,
                Some(t) => match bound.get(id) {
                    Some(c) => convs.iter().find(|x| x.agent == t && &x.id == c),
                    // 对话模式（ACP / SDK / app-server）没绑定对话前不按文件夹猜，避免错用同目录终端会话的对话
                    None if ui_driven(v) => None,
                    None => {
                        // 同一文件夹里同一工具没认出对话的终端会话只有这一个时，取工具启动之后开始的最新那个对话
                        let peers = live
                            .iter()
                            .filter(|o| !ui_driven(o) && tool_of(o) == Some(t) && !bound.contains_key(o.row.id.as_str()) && crate::history::same_dir(&o.row.workdir, &v.row.workdir))
                            .count();
                        let since = probes.get(id).map(|f| f.since as i64 * 1000).or_else(|| v.started_at.as_deref().and_then(crate::util::parse_time_ms)).unwrap_or(i64::MAX);
                        let started = |c: &crate::history::Conv| c.started_at.as_deref().and_then(crate::util::parse_time_ms);
                        (peers == 1)
                            .then(|| {
                                convs
                                    .iter()
                                    .filter(|x| x.agent == t && !taken.contains(x.id.as_str()) && crate::history::same_dir(&x.workdir, &v.row.workdir))
                                    .filter_map(|x| Some((started(x)?, x)))
                                    .filter(|(at, _)| *at >= since - 5000)
                                    .max_by_key(|(at, _)| *at)
                                    .map(|(_, x)| x)
                            })
                            .flatten()
                    }
                },
            };
            if let Some(c) = conv {
                out.convs.insert(id.to_string(), c.id.clone());
                // 用量统计：这段 Claude Code 对话用的哪个账号 / 接口（对话记录里没有，都写在同一个 projects/ 里）
                if c.agent == "claude" {
                    let acc = probes.get(id).and_then(|f| f.account.as_ref());
                    let key = crate::usage_stats::claude_account_key(&self.store, &self.paths.home, acc, Some(id));
                    crate::usage_stats::note_conv(&self.store, &c.id, &key);
                }
            }
            // 普通终端在提示符时 shell 的标题不算（clean_pane_title 已去掉常见的）；对话模式 agy 的终端标签是普通 shell，不用它的标题
            let pane_title = if self.agy_acp_mode(&v.row) { None } else { pane.and_then(|p| p.title.clone()).filter(|_| tool.is_some()) };
            let title = conv.map(|c| {
                if c.agent == "claude" {
                    crate::history::local_claude_title(&self.store, &c.id).unwrap_or_else(|| c.title.clone())
                } else {
                    c.title.clone()
                }
            }).filter(|t| !t.trim().is_empty()).or(pane_title);
            if let Some(t) = title {
                out.titles.insert(id.to_string(), clip_title(&t));
            }
        }
        out
    }

    /// 判断会话对应的 AI 工具：对话模式的 agy（ACP）始终是 `"agy"`；
    /// 终端里没认出进程时，stream-json 的 Claude Code、app-server 的 Codex 也归回对应工具，容器 / 无面板按启动类型。
    fn resolve_tool(&self, v: &View, probed: Option<&crate::session_probe::Found>, has_pane: bool) -> Option<&'static str> {
        if self.agy_acp_mode(&v.row) {
            return Some("agy");
        }
        match probed {
            Some(f) => Some(f.tool),
            // 对话模式的 Claude Code（stream-json）、Codex（app-server）是看看的子进程，不在终端里：终端里只有普通 shell，对话号看对话界面记下的
            None if self.claude_sdk_mode(&v.row) => Some("claude"),
            None if self.codex_app_mode(&v.row) => Some("codex"),
            None if v.container.is_some() || !has_pane => {
                crate::history::AGENTS.iter().find(|a| **a == v.row.launch).copied()
            }
            None => None,
        }
    }

    /// 确定会话绑定的对话号：
    /// - 对话模式（`agy_acp_mode` / `claude_sdk_mode` / `codex_app_mode`）：优先用对话界面绑定的会话号（不被壳终端里手动跑的其他工具干扰）；
    /// - 终端会话（`!v.chat_ui` 等）：工具自己说的最准（终端里 `/resume`、`/clear` 换了对话也跟得上），其次对话界面记下的、接着的。
    fn resolve_bound(&self, v: &View, probed: Option<&crate::session_probe::Found>) -> Option<String> {
        let id = v.row.id.as_str();
        if self.agy_acp_mode(&v.row) || (v.chat_ui && (self.claude_sdk_mode(&v.row) || self.codex_app_mode(&v.row))) {
            crate::chat::binding(&self.store, id)
                .map(|b| b.session_id)
                .or_else(|| self.store.get::<String>(&resume_key(id)).ok().flatten())
        } else {
            probed
                .and_then(|f| f.conv.clone())
                .or_else(|| crate::chat::binding(&self.store, id).map(|b| b.session_id))
                .or_else(|| self.store.get::<String>(&resume_key(id)).ok().flatten())
        }
    }

    /// Claude Code 的配置目录：本机默认的和每个另外登录的官方账号的（claude_profiles.rs 的 account_dir）
    fn claude_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![crate::chat::models::config_dir()];
        if let Ok(rd) = std::fs::read_dir(self.paths.home.join("claude-accounts")) {
            dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
        }
        dirs
    }

    /// 每个 termd 会话当前面板：进程号、前台程序、agent 用 OSC 设置的标题（没设置过的、shell 的提示符标题为 None）
    async fn panes(&self) -> HashMap<String, PaneInfo> {
        let mut m = HashMap::new();
        if let Some(sessions) = self.termd.list_sessions_if_running().await {
            let host = crate::util::host_name();
            for s in sessions.into_iter().filter(|s| s.alive && s.child_pid > 0) {
                let title = s.title.as_deref().and_then(|t| clean_pane_title(t, &host));
                m.insert(
                    Self::session_name(&s.id),
                    PaneInfo {
                        pid: s.child_pid,
                        command: s.fg_process.unwrap_or_default(),
                        title,
                    },
                );
            }
        }
        m
    }

    pub fn opts(&self, id: &str) -> Opts {
        self.store.get::<Opts>(&opts_key(id)).ok().flatten().unwrap_or_default()
    }

    fn validate(&self, row: &mut InstanceRow) -> Result<(), LocalError> {
        row.name = row.name.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        if row.name.is_empty() {
            return Err(LocalError::invalid("name", "required"));
        }
        if !LAUNCHES.contains(&row.launch.as_str()) {
            return Err(LocalError::invalid("launch", "invalid"));
        }
        row.command = row.command.trim().to_string();
        if row.launch == "custom" && row.command.is_empty() {
            return Err(LocalError::invalid("command", "required"));
        }
        if row.command.len() > 2000 || row.command.contains('\n') {
            return Err(LocalError::invalid("command", "too_long"));
        }
        row.shell = crate::shells::validate(&row.shell)?;
        row.workdir = expand_home(row.workdir.trim());
        // 普通实例允许先保存配置，启动或接续历史时再检查目录。
        let wd = Path::new(&row.workdir);
        if row.workdir.is_empty() || !wd.is_absolute() || (wd.exists() && !wd.is_dir()) {
            return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", &row.workdir));
        }
        Ok(())
    }

    /// 新建容器里的会话：容器名、目录合法，容器在运行，要用的 AI 工具容器里装了。
    async fn check_container(c: &ContainerInput, launch: &str) -> Result<crate::docker::Container, LocalError> {
        let (name, dir) = (c.name.trim(), c.dir.trim().trim_end_matches('/'));
        let dir = if dir.is_empty() { "/" } else { dir };
        if !crate::docker::valid_name(name) {
            return Err(LocalError::invalid("container", "invalid"));
        }
        if !crate::docker::valid_dir(dir) {
            return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", dir));
        }
        if !matches!(launch, "shell" | "claude" | "codex" | "custom") {
            return Err(LocalError::invalid("launch", "invalid"));
        }
        let p = crate::docker::probe(name).await?;
        if crate::history::AGENTS.contains(&launch) && !p.tools.iter().any(|t| t == launch) {
            return Err(LocalError::new("TOOL_NOT_IN_CONTAINER").with("tool", launch).with("container", name));
        }
        Ok(crate::docker::Container { name: name.to_string(), dir: dir.to_string(), root: p.root })
    }

    /// 全部权限选项：只对 Codex / Claude Code / Antigravity 有意义；root 运行时必须确认。
    fn validate_opts(row: &InstanceRow, opts: &mut Opts) -> Result<(), LocalError> {
        if !has_chat(&row.launch) {
            opts.chat_ui = false;
        }
        if !matches!(row.launch.as_str(), "codex" | "claude" | "agy") {
            opts.full_access = false;
            opts.root_confirmed = false;
            return Ok(());
        }
        // 选了“以全部权限打开”就是确认：以 root 运行时不再另外确认（Claude Code 自动加上 IS_SANDBOX=1）
        opts.root_confirmed = opts.full_access;
        Ok(())
    }

    pub async fn create(&self, input: Input) -> Result<View, LocalError> {
        let launch = input.launch.clone().unwrap_or_else(|| "shell".into());
        // 容器：先探测（最多几秒，不占着新建锁）
        let container = match &input.container {
            Some(c) => Some(Self::check_container(c, &launch).await?),
            None => None,
        };
        let _g = self.create_op.lock().await;
        let settings = Settings::load(&self.store);
        let now = now_rfc3339();
        let workdir = input.workdir.filter(|w| !w.trim().is_empty());
        let workdir = if let Some(r) = &input.resume {
            let managed = if launch == "codex" { crate::chat::codex_chat::saved_thread_cwd(&self.store, &r.id)? } else { None };
            match managed.or(workdir) {
                Some(dir) => dir,
                None => crate::history::index::lookup(&self.store, &launch, &r.id)?.map(|t| t.workdir).unwrap_or_default(),
            }
        } else {
            workdir.unwrap_or_else(|| settings.default_workdir.clone())
        };
        let mut row = InstanceRow {
            id: loop {
                let id = random_id(8);
                if id != "archived" && self.store.instance_including_archived(&id)?.is_none() {
                    break id;
                }
            },
            name: input.name.unwrap_or_default(),
            workdir,
            launch,
            command: input.command.unwrap_or_default(),
            shell: input.shell.unwrap_or_default(),
            auto_start: input.auto_start.unwrap_or(false),
            want_running: false,
            archived_at: None,
            port: self.record_port()?,
            created_at: now.clone(),
            updated_at: now,
        };
        // 容器里的会话：termd 在这台电脑上，工作目录用默认文件夹；容器里的目录交给 docker exec -w
        if container.is_some() {
            row.workdir = settings.default_workdir.clone();
        }
        let name_custom = input.name_custom.unwrap_or(false) && !row.name.trim().is_empty();
        if row.name.trim().is_empty() {
            let rows = self.store.instances()?;
            let taken: HashSet<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            row.name = default_name(&row.launch, container.as_ref().map_or(&row.workdir, |c| &c.dir), &taken);
        }
        self.validate(&mut row)?;
        let persistent_new = self.is_persistent();
        let claude_profile = input.claude_profile.filter(|s| !s.is_empty());
        if let Some(p) = &claude_profile {
            if crate::claude_profiles::get(&self.store, p).is_none() {
                return Err(LocalError::invalid("claude_profile", "not_found"));
            }
        }
        let codex_profile = input.codex_profile.filter(|s| !s.is_empty());
        if let Some(p) = &codex_profile {
            if crate::codex_profiles::get(&self.store, p).is_none() {
                return Err(LocalError::invalid("codex_profile", "not_found"));
            }
        }
        let agy_profile = input.agy_profile.filter(|s| !s.is_empty());
        if let Some(p) = agy_profile.as_deref() {
            if crate::agy_profiles::get(&self.store, p).is_none() {
                return Err(LocalError::invalid("agy_profile", "not_found"));
            }
        }
        let mut opts = Opts {
            // 不指定时跟随设置里的默认权限（默认全权：人给任务、AI 自主执行）；validate_opts 会把不是 AI 工具的会话改回 false
            full_access: input.full_access.unwrap_or_else(|| crate::settings::Settings::load(&self.store).default_full_access),
            root_confirmed: input.root_confirmed.unwrap_or(false),
            // 新建的终端默认带对话界面（需要会话保持：termd）
            chat_ui: input.chat_ui.unwrap_or(persistent_new),
            name_custom,
            sdk: row.launch == "claude",
            termd: true,
        };
        if container.is_some() {
            // 容器里的 root 不是这台电脑的 root，不用确认；没有对话界面
            opts.root_confirmed = opts.full_access;
            opts.chat_ui = false;
        }
        Self::validate_opts(&row, &mut opts)?;
        let prompt = input.prompt.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        if let Some(p) = &prompt {
            if p.chars().count() > PROMPT_MAX {
                return Err(LocalError::invalid("prompt", "too_long"));
            }
            if !matches!(row.launch.as_str(), "shell" | "claude" | "codex" | "agy") {
                return Err(LocalError::invalid("prompt", "invalid"));
            }
        }
        if let Some(r) = &input.resume {
            if container.is_some() {
                return Err(LocalError::invalid("resume", "invalid"));
            }
            if !crate::history::valid_id(&r.id) || !crate::history::AGENTS.contains(&row.launch.as_str()) || prompt.is_some() {
                return Err(LocalError::invalid("resume", "invalid"));
            }
            // agy 不能从以前的对话分叉
            if r.fork && row.launch == "agy" {
                return Err(LocalError::invalid("resume", "invalid"));
            }
            require_workdir(&row.workdir)?;
            // 直接运行模式下命令在每次打开终端时运行，没法只接着一次
            if !persistent_new {
                return Err(LocalError::new("RESUME_NEEDS_PERSISTENT"));
            }
        }
        if input.quick_directory {
            let dir = Path::new(&row.workdir).join(&row.id);
            let denied = || LocalError::new("WORKDIR_DENIED").with("path", &dir);
            std::fs::create_dir(&dir).map_err(|_| denied())?;
            crate::util::restrict_dir_private(&dir).map_err(|_| denied())?;
            row.workdir = dir.display().to_string();
        }
        self.store.insert_child_instance(&row, input.project_parent.as_deref())?;
        self.store.set(&opts_key(&row.id), &opts)?;
        if let Some(c) = &container {
            self.store.set(&container_key(&row.id), c)?;
        }
        // Claude Code 会话（容器里的除外，它有自己的配置）记下用哪个账号，之后切换默认不影响它
        if row.launch == "claude" && container.is_none() {
            crate::claude_profiles::pin(&self.store, &row.id, claude_profile.as_deref())?;
        }
        if row.launch == "codex" && container.is_none() {
            crate::codex_profiles::pin(&self.store, &row.id, codex_profile.as_deref())?;
        }
        if row.launch == "agy" && container.is_none() {
            crate::agy_profiles::pin(&self.store, &row.id, agy_profile.as_deref())?;
        }
        if let Some(by) = input.created_by.as_deref().map(clean_operator).filter(|s| !s.is_empty()) {
            self.store.set(&by_key(&row.id), &by)?;
        }
        if let Some(t) = input.task_id.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            self.store.set(&task_key(&row.id), &t)?;
        }
        if input.private == Some(true) {
            self.store.set(&private_key(&row.id), &true)?;
        }
        if let Some(r) = input.resume {
            if !r.fork {
                self.store.set(&resume_key(&row.id), &r.id)?;
            }
            lock(&self.first_resume).insert(row.id.clone(), r);
        }
        // 提示只在首次真正启动终端时发。
        if let Some(p) = prompt {
            lock(&self.first_prompt).insert(row.id.clone(), p);
        }
        self.bump();
        Ok(self.view_with(row, &HashMap::new()))
    }

    pub async fn update(&self, id: &str, input: Input) -> Result<View, LocalError> {
        let _g = self.session_op(id).await;
        let mut row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        if self.store.worker_access(id)?.is_some() && (
            input.workdir.as_ref().is_some_and(|v| v != &row.workdir) ||
            input.launch.as_ref().is_some_and(|v| v != &row.launch) ||
            input.command.as_ref().is_some_and(|v| v != &row.command) ||
            input.shell.as_ref().is_some_and(|v| v != &row.shell) ||
            input.full_access == Some(true) || input.chat_ui == Some(false)
        ) {
            return Err(LocalError::new("SUPER_TASK_ACTIVE"));
        }
        let renamed = input.name.as_deref().is_some_and(|v| v.trim() != row.name);
        if let Some(v) = input.name {
            row.name = v;
        }
        if let Some(v) = input.workdir {
            row.workdir = v;
        }
        if let Some(v) = input.launch {
            row.launch = v;
        }
        if let Some(v) = input.command {
            row.command = v;
        }
        if let Some(v) = input.shell {
            row.shell = v;
        }
        if let Some(v) = input.auto_start {
            row.auto_start = v;
        }
        self.validate(&mut row)?;
        let mut opts = self.opts(id);
        if let Some(v) = input.full_access {
            opts.full_access = v;
        }
        if let Some(v) = input.root_confirmed {
            opts.root_confirmed = v;
        }
        if let Some(v) = input.chat_ui {
            // 重新打开对话界面的 Claude Code 换成 stream-json（重启终端后生效）
            if v && !opts.chat_ui && row.launch == "claude" {
                opts.sdk = true;
            }
            opts.chat_ui = v;
        }
        if renamed {
            opts.name_custom = true;
        }
        if self.container(id).is_some() {
            opts.root_confirmed = opts.full_access;
            opts.chat_ui = false;
        }
        Self::validate_opts(&row, &mut opts)?;
        row.updated_at = now_rfc3339();
        self.store.update_instance(&row)?;
        self.store.set(&opts_key(id), &opts)?;
        drop(_g);
        self.get(id).await
    }

    /// 删除终端：还在运行时先停止（结束里面启动的所有程序，见 [`Instances::stop`]），不留下没人管的进程。
    /// 界面上删除前会提示正在运行的程序会被结束。
    /// 界面上正开着这个会话
    pub fn mark_opened(&self, id: &str) {
        {
            let mut m = lock(&self.opened);
            if m.get(id).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
                return;
            }
            m.insert(id.to_string(), Instant::now());
        }
        let _ = self.store.set(&opened_key(id), &crate::util::system_ms());
    }

    /// 用户在这个会话里输入了（终端里按键、粘贴，见 gateway/input_tap.rs；
    /// 对话里发消息、编辑重发、回答确认和提问、停下；飞书里发来的）
    pub fn note_input(&self, id: &str) {
        let now = crate::util::system_ms();
        let save = {
            let mut m = lock(&self.inputs);
            let e = m.entry(id.to_string()).or_insert((0, 0));
            e.0 = now;
            let due = now - e.1 >= INPUT_SAVE_MS;
            if due {
                e.1 = now;
            }
            due
        };
        // 只记还在的会话（不给乱写的 id 留下记录）
        if save && self.store.instance(id).ok().flatten().is_some() {
            let _ = self.store.set(&input_key(id), &now);
        }
    }

    /// 用户最近一次输入的时间（毫秒）：内存里的，没有时读数据库
    pub fn input_at(&self, id: &str) -> Option<i64> {
        if let Some(&(at, _)) = lock(&self.inputs).get(id) {
            return (at > 0).then_some(at);
        }
        let at = self.store.get::<i64>(&input_key(id)).ok().flatten().unwrap_or(0);
        lock(&self.inputs).entry(id.to_string()).or_insert((at, at));
        (at > 0).then_some(at)
    }

    /// 最近一次打开的时间（毫秒）。没记过的（这个功能之前建的会话）从现在算起，免得一升级就被当成很久没打开
    pub fn opened_at(&self, id: &str) -> i64 {
        if let Ok(Some(at)) = self.store.get::<i64>(&opened_key(id)) {
            return at;
        }
        let now = crate::util::system_ms();
        let _ = self.store.set(&opened_key(id), &now);
        now
    }

    /// 停掉一个很久没打开的会话（清理后台会话）：AI 工具在写的对话记下来，下次启动接着它。会话本身留着
    pub async fn stop_idle(&self, v: &View) -> Result<(), LocalError> {
        let _g = self.session_op(&v.row.id).await;
        self.stop_idle_locked(v).await
    }

    async fn idle_pane(&self, id: &str) -> Option<IdlePane> {
        let p = self.termd.get_pane(id).await?;
        if !p.alive || p.pid == 0 { return None; }
        let command = p.fg_process.unwrap_or_default();
        Some(IdlePane { pid: p.pid, blocked: command.is_empty(), command, activity_at: p.last_activity_at_ms })
    }

    pub(crate) async fn stop_if_idle(
        &self, mut v: View, chat: &crate::chat::Chat, snapshot: &mut Option<Arc<crate::session_probe::Snapshot>>,
    ) -> Result<bool, LocalError> {
        let id = v.row.id.clone();
        let Some(pane) = self.idle_pane(&id).await else { return Ok(false) };
        if pane.blocked {
            return Ok(false);
        }
        // 普通 shell 不需要拍进程表；识别 TUI 时整个批次只拍一次，且不持有操作锁。
        // 不明前台、容器中无法确认状态的前台，都不自动停。
        if !crate::session_probe::is_shell(&pane.command) {
            if v.container.is_some() {
                return Ok(false);
            }
            if snapshot.is_none() {
                *snapshot = tokio::task::spawn_blocking(crate::session_probe::Snapshot::take).await.ok().map(Arc::new);
            }
            let Some(snap) = snapshot.as_ref().cloned() else { return Ok(false) };
            let dirs = self.claude_dirs();
            let pid = pane.pid;
            let probe = tokio::task::spawn_blocking(move || {
                let tree: Vec<_> = snap.get(pid).into_iter().chain(snap.descendants(pid)).collect();
                let ctx = crate::session_probe::Ctx { tree: &tree, claude_dirs: &dirs };
                crate::session_probe::probe(&crate::session_probe::detectors(), &ctx)
            }).await.ok().flatten();
            let Some(p) = probe.filter(|p| p.busy == Some(false)) else { return Ok(false) };
            // 保留已有识别出的续聊 ID；进程能提供更新的值时用新的。
            if let Some(conv) = p.conv {
                v.conv_id = Some(conv);
            }
        }

        let _g = self.session_op(&id).await;
        let Some(row) = self.store.instance(&id)? else { return Ok(false) };
        if row.updated_at != v.row.updated_at || row.want_running != v.row.want_running || self.keep_running(&id) {
            return Ok(false);
        }
        // 在锁内只查目标会话。前台程序、面板状态或输出变了就留到下一轮。
        let current = tokio::time::timeout(Duration::from_secs(2), self.idle_pane(&id)).await.ok().flatten();
        if current.as_ref() != Some(&pane) {
            return Ok(false);
        }
        let minutes = crate::settings::Settings::load(&self.store).idle_minutes();
        let item = crate::idle_stop::describe(self, chat, &v, Some(pane.activity_at));
        if !item.expired(minutes, crate::util::system_ms()) {
            return Ok(false);
        }
        self.stop_idle_locked(&v).await?;
        Ok(true)
    }

    async fn stop_idle_locked(&self, v: &View) -> Result<(), LocalError> {
        self.remember_resume(v)?;
        self.stop_locked(&v.row.id).await?;
        self.bump();
        Ok(())
    }

    /// 第一句话、接着的对话已经交给对话界面了（stream-json 的 Claude Code）：终端启动时不再用
    pub fn forget_first(&self, id: &str) {
        lock(&self.first_prompt).remove(id);
        lock(&self.first_resume).remove(id);
    }

    fn remember_resume(&self, v: &View) -> Result<(), LocalError> {
        let resumable = v.container.is_none() && !v.chat_ui && v.tool == Some(v.row.launch.as_str()) && crate::history::AGENTS.contains(&v.row.launch.as_str());
        if let (true, Some(conv)) = (resumable, &v.conv_id) {
            self.store.set(&idle_resume_key(&v.row.id), conv)?;
        }
        Ok(())
    }

    pub async fn archive(&self, id: &str, stop_running: bool) -> Result<i64, LocalError> {
        let _g = self.session_op(id).await;
        if let Some(at) = self.archive_state(id, None)? {
            return Ok(at);
        }
        let v = self.get(id).await?;
        if !stop_running && (v.running || v.task_alive == Some(true)) {
            return Err(LocalError::new("INSTANCE_RUNNING"));
        }
        if crate::assistant::is_hidden(&self.store, id) {
            return Err(LocalError::not_found());
        }
        let key = format!("archive_title.{id}");
        if let Some(title) = &v.agent_title {
            self.store.set(&key, title)?;
        } else {
            self.store.remove(&key)?;
        }
        self.remember_resume(&v)?;
        self.stop_locked(id).await?;
        let at = crate::util::system_ms();
        self.store.set_archived(id, Some(at), 0)?;
        self.bump();
        Ok(at)
    }

    fn archive_state(&self, id: &str, expected: Option<i64>) -> Result<Option<i64>, LocalError> {
        let row = self.store.instance_including_archived(id)?.ok_or_else(LocalError::not_found)?;
        if expected.is_some_and(|at| row.archived_at.unwrap_or(0) != at) {
            return Err(LocalError::new("INSTANCE_CHANGED"));
        }
        Ok(row.archived_at)
    }

    pub async fn restore(&self, id: &str, expected: Option<i64>) -> Result<(), LocalError> {
        let _g = self.session_op(id).await;
        if self.archive_state(id, expected)?.is_some() {
            let _create = self.create_op.lock().await;
            self.store.set_archived(id, None, self.record_port()?)?;
            self.bump();
        }
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Result<(), LocalError> {
        self.delete_checked(id, None).await
    }

    pub async fn delete_checked(&self, id: &str, expected: Option<i64>) -> Result<(), LocalError> {
        let _g = self.session_op(id).await;
        self.archive_state(id, expected)?;
        if self.store.has_unfinished_tasks(id)? || self.store.worker_access(id)?.is_some() {
            return Err(LocalError::new("SUPER_TASK_ACTIVE"));
        }
        self.stop_locked(id).await?;
        // 清理失败时保留实例，用户可重试；只删除本实例的日志和附件。
        for result in [std::fs::remove_file(self.paths.instance_log(id)), std::fs::remove_dir_all(self.paths.attach_dir(id))] {
            if let Err(e) = result {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
        }
        self.store.delete_instance(id)?;
        self.bump();
        let _ = self.store.remove(&format!("archive_title.{id}"));
        let _ = self.store.remove(&opts_key(id));
        let _ = self.store.remove(&container_key(id));
        let _ = self.store.remove(&resume_key(id));
        let _ = self.store.remove(&opened_key(id));
        let _ = self.store.remove(&keep_running_key(id));
        let _ = self.store.remove(&by_key(id));
        let _ = self.store.remove(&prev_by_key(id));
        let _ = self.store.remove(&private_key(id));
        let _ = self.store.remove(&task_key(id));
        crate::gateway::mcp::remove_session_config(&self.paths.home, id);
        let _ = self.store.remove(&idle_resume_key(id));
        let _ = self.store.remove(&input_key(id));
        lock(&self.inputs).remove(id);
        lock(&self.opened).remove(id);
        lock(&self.session_ops).retain(|k, v| k != id && v.strong_count() > 0);
        let _ = self.store.remove(&crate::run_actions::mark_key(id));
        crate::claude_profiles::unpin(&self.store, id);
        crate::codex_profiles::unpin(&self.store, id);
        crate::agy_profiles::unpin(&self.store, id);
        let _ = crate::assistant::set_selected_profile(&self.store, id, None);
        lock(&self.first_prompt).remove(id);
        lock(&self.first_resume).remove(id);
        Ok(())
    }

    // ---------------- 启动 / 停止 ----------------

    /// 启动或接回 termd 会话。
    pub async fn start(&self, id: &str) -> Result<View, LocalError> {
        // 用户手动启动：清掉之前的失败记录。
        self.resume(id, true).await?;
        self.mark_opened(id);
        self.get(id).await
    }

    async fn resume(&self, id: &str, create_session: bool) -> Result<(), LocalError> {
        let _g = self.session_op(id).await;
        self.resume_locked(id, create_session).await
    }

    async fn resume_locked(&self, id: &str, create_session: bool) -> Result<(), LocalError> {
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        if !create_session && (!row.want_running || !row.auto_start) {
            return Ok(());
        }
        require_workdir(&row.workdir)?;
        let mut opts = self.opts(id);
        if !opts.termd && self.termd.get_pane_checked(id).await?.is_none() {
            self.clear_retired_binding(id)?;
        }
        if create_session || row.auto_start {
            self.ensure_termd_session(&row, create_session).await?;
        }
        if !opts.termd {
            opts.termd = true;
            self.store.set(&opts_key(id), &opts)?;
        }
        self.store.set_want_running(id, true)?;
        Ok(())
    }

    pub async fn stop(&self, id: &str) -> Result<(), LocalError> {
        let _g = self.session_op(id).await;
        self.stop_locked(id).await
    }

    async fn stop_locked(&self, id: &str) -> Result<(), LocalError> {
        self.store.set_want_running(id, false)?;
        let doomed = self.task_processes(id).await;
        crate::proctree::signal(&doomed);
        let stopped = self.termd.stop_session(id).await;
        if stopped.is_ok() {
            crate::model_proxy::release(&self.paths.home, id);
            let _ = self.stopped.send(id.to_string());
        }
        if !doomed.is_empty() {
            let forced = crate::proctree::reap(doomed).await;
            if forced > 0 {
                tracing::info!(id, forced, "强制结束了不响应退出信号的程序");
            }
        }
        // A lost response must not be reported as a confirmed stop.
        stopped.map(|_| ())
    }

    async fn task_processes(&self, id: &str) -> crate::proctree::Doomed {
        crate::proctree::collect(&self.termd.pane_pids(id).await, None)
    }

    pub async fn pane_pids(&self, id: &str) -> Vec<u32> {
        self.termd.pane_pids(id).await
    }

    pub async fn process_roots(&self) -> crate::metrics::Roots {
        let rows = self.store.instances().unwrap_or_default();
        let termd = self.termd.daemon_pid().await;
        let termd_sessions = self.termd_sessions_map().await;
        let sessions = rows.into_iter().map(|r| {
            let roots = termd_sessions.get(&r.id).filter(|s| s.child_pid > 0).map(|s| vec![s.child_pid]).unwrap_or_default();
            crate::metrics::SessionRoots { id: r.id, name: r.name, launch: r.launch, roots }
        }).collect();
        crate::metrics::Roots { termd, sessions, ..Default::default() }
    }

    /// 会话停掉的通知（见 `stopped` 字段）
    pub fn on_stop(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.stopped.subscribe()
    }

    pub async fn restart(&self, id: &str) -> Result<View, LocalError> {
        {
            let _g = self.session_op(id).await;
            self.stop_locked(id).await?;
            self.resume_locked(id, true).await?;
            self.mark_opened(id);
        }
        self.get(id).await
    }

    // 保留旧数据库的唯一 port 字段；termd 不监听这个端口。
    fn record_port(&self) -> Result<u16, LocalError> {
        let used: HashSet<u16> = self.store.used_ports()?.into_iter().collect();
        (PORT_RANGE.0..=PORT_RANGE.1).find(|port| !used.contains(port)).ok_or_else(|| LocalError::new("NO_FREE_PORT"))
    }

    /// 新建终端可以带上第一句话：AI 工具接在启动命令后面作为参数
    /// （`claude '…'`、`codex '…'`，都会以这句话开始一次交互式会话），普通终端把它当作启动后运行的命令。
    /// 要接着以前的对话时换成各工具接着的命令（[`Instances::resume_command`]）。
    fn program_with(&self, row: &InstanceRow, prompt: Option<&str>, resume: Option<&Resume>) -> Result<(Vec<String>, Option<String>), LocalError> {
        let shell = crate::shells::resolve(&row.shell, &Settings::load(&self.store).default_shell)?;
        if let Some(c) = self.container(&row.id) {
            let docker = crate::docker::binary().unwrap_or_else(|| "docker".into());
            let cmd = crate::docker::exec_command(&docker, &c, self.container_inner(row, &c, prompt).as_deref(), shell.family);
            return Ok(match shell.run(&cmd) {
                Some(v) => (v, None),
                None => (shell.interactive(), Some(cmd)),
            });
        }
        crate::assistant::check_profile(&self.store, &self.paths.home, &row.id, &row.launch)?;
        if row.launch == "agy" && !self.agy_acp_mode(row)
            && crate::agy_profiles::for_instance(&self.store, &row.id).id != crate::agy_profiles::OFFICIAL {
            return Err(LocalError::new("AGY_ACCOUNT_REQUIRES_ACP"));
        }
        let launch = match prompt {
            // 对话模式的 Codex：第一句话、接着的会话都由对话界面交给 app-server，终端里是接上同一个会话的 TUI
            _ if self.codex_app_mode(row) || self.claude_sdk_mode(row) || self.agy_acp_mode(row) => self.launch_command(row),
            None if resume.is_some() => resume.and_then(|r| self.resume_command(row, r)),
            None => self.launch_command(row),
            Some(p) => match row.launch.as_str() {
                "shell" => Some(p.to_string()),
                "claude" | "codex" => self.launch_command(row).map(|c| format!("{c} {}", crate::shells::quote_arg(p, shell.family))),
                // agy：`-i` 以这句话开始一次交互式会话
                "agy" => self.launch_command(row).map(|c| format!("{c} -i {}", crate::shells::quote_arg(p, shell.family))),
                _ => self.launch_command(row),
            },
        };
        // 运行按钮开的会话（run_actions.rs）：Ctrl+C / “停止”打断命令后终端留着、输出还在
        let launch = match launch {
            Some(c) if row.launch == "custom" && self.store.get::<crate::run_actions::Mark>(&crate::run_actions::mark_key(&row.id)).ok().flatten().is_some() => {
                Some(crate::run_actions::keep_on_interrupt(&c, Some(&shell)))
            }
            other => other,
        };
        Ok(match launch.filter(|c| !c.trim().is_empty()) {
            None => (interactive_terminal(&shell), None),
            Some(cmd) => match shell.run(&self.model_wrap(row, &with_launch_program(row, &cmd, shell.family), shell.family)) {
                Some(v) => (v, None),
                None => (shell.interactive(), Some(cmd)),
            },
        })
    }

    /// 容器里运行的命令（POSIX 写法）：工具的启动命令（按容器里是不是 root 决定加不加 `IS_SANDBOX=1`）加上第一句话；
    /// 普通终端为 None（打开容器里的 shell，第一句话不用）。不注入 hooks、不加模型服务商环境（容器有自己的配置）。
    fn container_inner(&self, row: &InstanceRow, c: &crate::docker::Container, prompt: Option<&str>) -> Option<String> {
        let base = launch_command_line(row, self.opts(&row.id), c.root)?;
        Some(match (prompt, row.launch.as_str()) {
            (Some(p), "claude" | "codex") => format!("{base} {}", crate::docker::quote_inner(p)),
            _ => base,
        })
    }

    /// Claude Code 按会话记下的账号 / 第三方接口（claude_profiles.rs），Codex 按会话记下的配置（codex_profiles.rs），
    /// 按 shell 的写法加上配置目录、接口地址与 Key。
    /// 容器里的会话不加（命令已经整个包在 docker exec 里）。
    fn model_wrap(&self, row: &InstanceRow, cmd: &str, family: crate::shells::Family) -> String {
        if self.container(&row.id).is_some() {
            return cmd.to_string();
        }
        let env = if row.launch == "claude" {
            use crate::claude_profiles as cp;
            if cp::pinned(&self.store, &row.id).is_some_and(|id| cp::get(&self.store, &id).is_none()) {
                return "echo Looklook: Claude provider is unavailable".into();
            }
            let profile = cp::for_instance(&self.store, &row.id);
            let env = cp::launch_env_for(&self.paths.home, &profile, &row.id);
            if profile.kind == cp::Kind::Api && env.is_none() {
                return "echo Looklook: Claude provider is unavailable".into();
            }
            // 所有 Claude Code 的启动命令都经过这里：在账号目录建好（launch_env）之后、命令交给 termd 之前，
            // 把引导、信任目录写成确认过了（时机、和运行中的 Claude Code 同时写怎么办见 skip_first_run）
            if let Err(e) = crate::claude_profiles::skip_first_run(&self.paths.home, &profile, Path::new(&row.workdir)) {
                tracing::warn!(error = %e, "无法跳过 Claude Code 启动时的确认");
            }
            env
        } else if row.launch == "codex" {
            crate::codex_profiles::launch_env_for(&self.paths.home, &crate::codex_profiles::for_instance(&self.store, &row.id), &row.id)
        } else if row.launch == "agy" {
            // 终端里的 agy 只能用本机默认账号（~/.gemini），照它的模型设置带上自动压缩点
            let vars = crate::agy_profiles::get(&self.store, crate::agy_profiles::OFFICIAL).map(|p| p.tuning.vars()).unwrap_or_default();
            (!vars.is_empty()).then(|| vars.into_iter().fold(crate::model::LaunchEnv::new(), |env, (k, v)| env.lit(k, v)))
        } else {
            None
        };
        match env {
            Some(env) => env.wrap(cmd, family),
            None => cmd.to_string(),
        }
    }

    /// 启动类型对应的命令行（含“全部权限”参数）；普通终端为 None。
    pub(crate) fn launch_command(&self, row: &InstanceRow) -> Option<String> {
        // 对话模式的 Codex（app-server）、Claude Code（stream-json）、agy（ACP）：对话由看看起的进程跑，终端里是普通 shell，和对话不同步
        if self.codex_app_mode(row) || self.claude_sdk_mode(row) || self.agy_acp_mode(row) {
            return None;
        }
        let cmd = launch_command_line(row, self.opts(&row.id), crate::platform::is_root())?;
        match self.chat_settings(row) {
            // 重启终端（含开机自动启动）时接着这个终端原来的对话，对话页才还是那一段；还没聊过（没有记录文件）时新开
            Some(settings) => {
                let session = crate::chat::binding(&self.store, &row.id).filter(|b| b.transcript_path.is_file()).map(|b| b.session_id);
                Some(with_chat(row, &cmd, &settings, session.as_deref()))
            }
            None => Some(self.with_terminal_settings(row, cmd)),
        }
    }

    /// 接着以前的对话的命令（含“全部权限”参数）：`claude --resume <id> [--fork-session]`、
    /// `codex resume|fork <id>`、`agy --conversation <id>`。
    fn resume_command(&self, row: &InstanceRow, r: &Resume) -> Option<String> {
        let base = launch_command_line(row, self.opts(&row.id), crate::platform::is_root())?;
        let fork = if r.fork { " --fork-session" } else { "" };
        match row.launch.as_str() {
            "claude" if self.claude_sdk_mode(row) => None,
            "claude" => Some(match self.chat_settings(row) {
                Some(settings) => format!("{}{fork}", with_chat_hooks(&base, &row.id, &settings, Some(&r.id))),
                None => format!("{} --resume {}{fork}", self.with_terminal_settings(row, base), r.id),
            }),
            // 对话模式由 app-server 接着（见 gateway 的新建），终端里是 shell
            "codex" if self.codex_app_mode(row) => None,
            "codex" => {
                let sub = if r.fork { "fork" } else { "resume" };
                let flags = base.strip_prefix("codex").unwrap_or("").trim();
                Some(format!("codex {sub}{}{} {}", if flags.is_empty() { "" } else { " " }, flags, r.id))
            }
            // 对话模式由 agy acp 接着（见 gateway 的新建），终端里是 shell
            "agy" if self.agy_acp_mode(row) => None,
            "agy" => Some(format!("{base} --conversation {}", r.id)),
            _ => None,
        }
    }

    /// 对话模式的 Codex：对话由看看通过 `codex app-server` 驱动，终端里是同一个工作目录下的普通 shell。
    pub fn codex_app_mode(&self, row: &InstanceRow) -> bool {
        row.launch == "codex" && self.opts(&row.id).chat_ui && self.is_persistent_for(&row.id) && self.container(&row.id).is_none()
    }

    /// 对话模式的 Antigravity：对话由看看通过 `agy acp` 驱动（chat/agy_chat.rs），终端里是同一个工作目录下的普通 shell。
    pub fn agy_acp_mode(&self, row: &InstanceRow) -> bool {
        row.launch == "agy" && self.opts(&row.id).chat_ui && self.is_persistent_for(&row.id) && self.container(&row.id).is_none()
    }

    /// 对话模式的 Claude Code 走 stream-json（docs/CLAUDE_SDK.md）：对话由看看起的 `claude -p` 进程驱动，终端里是 shell。
    pub fn claude_sdk_mode(&self, row: &InstanceRow) -> bool {
        let o = self.opts(&row.id);
        row.launch == "claude" && o.chat_ui && o.sdk && self.is_persistent_for(&row.id) && self.container(&row.id).is_none()
    }

    /// `--settings` 里要带的账号 `env`（盖过 CC Switch 等写进用户 settings 的服务商，见 claude_profiles::settings_env）。容器里的不加。
    fn flag_env(&self, row: &InstanceRow) -> Option<(String, serde_json::Map<String, serde_json::Value>)> {
        if self.container(&row.id).is_some() {
            return None;
        }
        let p = crate::claude_profiles::for_instance(&self.store, &row.id);
        crate::claude_profiles::settings_env_for(&self.paths.home, &p, &row.id).map(|e| (p.settings_tag(&row.id), e))
    }

    /// 带对话界面的 Claude Code：hooks 配置文件（`--settings` 用；顺便确保它已经写好）。不是这类终端时为 None。
    fn chat_settings(&self, row: &InstanceRow) -> Option<PathBuf> {
        if row.launch != "claude" || !self.opts(&row.id).chat_ui || !self.is_persistent_for(&row.id) {
            return None;
        }
        let env = self.flag_env(row);
        match crate::chat::hooks::ensure_settings(&self.paths, env.as_ref().map(|(id, e)| (id.as_str(), e))) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, launch = %row.launch, "无法写入对话界面的 hooks 配置，按普通方式启动");
                None
            }
        }
    }

    /// 不带对话界面的 Claude Code：加上只有 `skipDangerousModePermissionPrompt` 的 `--settings`，全部权限启动时不弹 Bypass 警告
    /// （对话界面的在 hooks 配置里）。写不进去时原样启动，Claude Code 照常弹窗。
    fn with_terminal_settings(&self, row: &InstanceRow, cmd: String) -> String {
        if row.launch != "claude" {
            return cmd;
        }
        let env = self.flag_env(row);
        match crate::chat::hooks::ensure_terminal_settings(&self.paths, env.as_ref().map(|(id, e)| (id.as_str(), e))) {
            Ok(p) => format!("{cmd} --settings \"{}\"", p.display().to_string().replace('"', "")),
            Err(e) => {
                tracing::warn!(error = %e, "无法写入 Claude Code 终端的配置");
                let profile = crate::claude_profiles::for_instance(&self.store, &row.id);
                if profile.kind == crate::claude_profiles::Kind::Api {
                    return "echo Looklook: Cannot prepare Claude provider settings".into();
                }
                cmd
            }
        }
    }

    /// 对话界面“以对话模式重新启动”：在面板的 shell 里接着某个会话启动 Claude Code / Codex（带 hooks、全部权限等原来的参数）。
    pub fn chat_relaunch_command(&self, id: &str, session: Option<&str>) -> Result<String, LocalError> {
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        crate::assistant::check_profile(&self.store, &self.paths.home, id, &row.launch)?;
        let settings = self.chat_settings(&row).ok_or_else(|| LocalError::new("CHAT_UNAVAILABLE"))?;
        let cmd = launch_command_line(&row, self.opts(id), crate::platform::is_root()).ok_or_else(|| LocalError::new("CHAT_UNAVAILABLE"))?;
        let cmd = with_chat(&row, &cmd, &settings, session);
        // 面板里是哪种 shell 就按哪种写法加环境变量
        let shell = crate::shells::resolve(&row.shell, &Settings::load(&self.store).default_shell)?;
        let cmd = with_launch_program(&row, &cmd, shell.family);
        Ok(self.model_wrap(&row, &crate::shells::adapt_for(&cmd, shell.family), shell.family))
    }

    /// 取会话前台进程和工作目录，供文件面板使用。
    pub async fn pane(&self, id: &str) -> Option<Pane> {
        let p = self.termd.get_pane(id).await?;
        p.alive.then(|| Pane { pid: p.pid, cwd: p.cwd.unwrap_or_default(), command: p.fg_process.unwrap_or_default() })
    }

    /// 兼容终端连接入口：丢失的已启动会话重新建，但不启动已停止的会话。
    pub async fn ensure_attachable(&self, id: &str) {
        let _g = self.session_op(id).await;
        let Ok(Some(row)) = self.store.instance(id) else { return };
        if row.want_running {
            if let Err(e) = self.ensure_termd_session(&row, false).await {
                tracing::warn!(id, error = ?e.code, "无法创建终端会话");
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn ensure_session(&self, row: &InstanceRow) -> Result<(), LocalError> {
        self.ensure_termd_session(row, false).await
    }

    async fn ensure_termd_session(&self, row: &InstanceRow, restart_if_exited: bool) -> Result<(), LocalError> {
        if let Some(p) = self.termd.get_pane_checked(&row.id).await? {
            if p.alive || !restart_if_exited {
                return Ok(());
            }
            self.termd.stop_session(&row.id).await?;
        } else if row.want_running {
            tracing::warn!(id = %row.id, launch = %row.launch, "终端的 termd 会话不在了，新建一个");
        }
        let prompt = lock(&self.first_prompt).remove(&row.id);
        let resume = lock(&self.first_resume).remove(&row.id).or_else(|| {
            let conv = self.store.get::<String>(&idle_resume_key(&row.id)).ok().flatten()?;
            let _ = self.store.remove(&idle_resume_key(&row.id));
            Some(Resume { id: conv, fork: false })
        });
        let (program, typed) = self.program_with(row, prompt.as_deref(), resume.as_ref())?;
        let Some((cmd, args)) = program.split_first() else {
            return Err(LocalError::new("START_FAILED").with("detail", "empty program"));
        };
        let (env, env_remove) = self.termd_session_env(row);
        self.termd
            .create_session(CreateSessionReq {
                id: row.id.clone(),
                cmd: cmd.clone(),
                args: args.to_vec(),
                cwd: row.workdir.clone(),
                env,
                env_remove,
                cols: 120,
                rows: 36,
            })
            .await?;
        if let Some(cmd) = typed {
            let cmd = self.model_wrap(row, &cmd, crate::shells::Family::Other);
            tokio::time::sleep(Duration::from_millis(800)).await;
            let _ = self.termd.send_literal(&row.id, &cmd).await;
            let _ = self.termd.send_keys(&row.id, &["Enter"]).await;
        }
        Ok(())
    }

    fn termd_session_env(&self, row: &InstanceRow) -> (Vec<(String, String)>, Vec<String>) {
        let mut env = Vec::new();
        if let Some(p) = self.paths.session_path().and_then(|p| p.into_string().ok()) {
            env.push(("PATH".into(), p));
        }
        if has_chat(&row.launch) && self.opts(&row.id).chat_ui {
            env.push((crate::chat::hooks::INSTANCE_ENV.into(), row.id.clone()));
        }
        if let Some(lang) = utf8_lang_override() {
            env.push(("LANG".into(), lang.into()));
        }
        env.push(("COLORTERM".into(), "truecolor".into()));
        let mut env_remove = vec!["TMUX".to_string(), "TMUX_PANE".to_string()];
        env_remove.extend(OUTER_AGENT_ENV.iter().map(|s| (*s).to_string()));
        (env, env_remove)
    }

    pub async fn send_keys(&self, id: &str, keys: &[&str]) -> Result<(), LocalError> {
        self.termd.send_keys(id, keys).await
    }

    pub async fn send_literal(&self, id: &str, text: &str) -> Result<(), LocalError> {
        self.termd.send_literal(id, text).await
    }

    pub async fn paste(&self, id: &str, text: &str) -> Result<(), LocalError> {
        self.termd.paste(id, text).await
    }

    pub async fn screen(&self, id: &str) -> Option<String> {
        self.termd.capture(id, CaptureMode::ScreenAnsi).await
    }

    /// 手机终端页本地翻看用（src-term/touch.js）：回滚区最后 `lines` 行（不含屏幕，按面板宽度折行、带颜色），
    /// 以及面板现在是不是在备用屏幕里、程序有没有开鼠标（这两种情况滑动要交给程序，不能本地翻看）。非持久后端或会话不在时返回 None。
    ///
    /// `since`：上次取到时的回滚行数（`size`）、宽度没变时只取这之后新进回滚区的行（`full: false`，接在后面）；
    /// 对不上（清过回滚区、改过宽度、到了 history-limit 开始丢最早的行）就整段重取（`full: true`）。
    pub async fn history(&self, id: &str, lines: usize, since: Option<(usize, usize)>) -> Option<serde_json::Value> {
        let pane = self.termd.get_pane(id).await?;
        let width = pane.cols as usize;
        if let Some((prev_seq, _prev_w)) = since.filter(|&(_, w)| w == width) {
            if let Some((Some(slice), false)) = self
                .termd
                .history(id, None, Some(prev_seq as u64), Some(lines as u32), None)
                .await
            {
                if slice.start_seq == prev_seq as u64 && slice.next_seq.saturating_sub(prev_seq as u64) <= lines as u64 {
                    let rendered: Vec<String> = slice.rows.iter().map(|r| r.to_ansi_line()).collect();
                    return Some(serde_json::json!({
                        "alt": pane.alt_screen,
                        "mouse": pane.mouse_active,
                        "width": width,
                        "size": slice.next_seq,
                        "full": false,
                        "lines": rendered,
                    }));
                }
            }
        }
        let (Some(slice), _) = self.termd.history(id, None, None, None, Some(lines as u32)).await? else {
            return None;
        };
        let rendered: Vec<String> = slice.rows.iter().map(|r| r.to_ansi_line()).collect();
        Some(serde_json::json!({
            "alt": pane.alt_screen,
            "mouse": pane.mouse_active,
            "width": width,
            "size": slice.next_seq,
            "full": true,
            "lines": rendered,
        }))
    }

    /// 最近的终端文本。
    pub async fn recent_output(&self, id: &str) -> Option<String> {
        self.capture_with_limit(id, Some(200)).await
    }

    /// “选择文字”看法用：最近约 3000 行输出（折行已接回原来的长行）。非持久后端或会话不在时返回 None。
    pub async fn text(&self, id: &str) -> Option<String> {
        self.capture_with_limit(id, Some(3000)).await
    }

    /// 终端的全部输出（含整个回滚缓冲区）。
    pub async fn full_output(&self, id: &str) -> Option<String> {
        self.capture_with_limit(id, None).await
    }

    async fn capture_with_limit(&self, id: &str, tail_lines: Option<usize>) -> Option<String> {
        let text = self.termd.capture(id, CaptureMode::PlainText { include_scrollback: true }).await?;
        let trimmed = text.trim_end();
        Some(match tail_lines {
            Some(n) => {
                let all: Vec<&str> = trimmed.lines().collect();
                all[all.len().saturating_sub(n)..].join("\n")
            }
            None => trimmed.to_string(),
        })
    }

    pub async fn output_activity(&self) -> HashMap<String, i64> {
        self.termd.output_activity().await
    }

    /// 只解绑旧运行记录，不删除旧工具的历史文件。
    fn clear_retired_binding(&self, id: &str) -> Result<(), LocalError> {
        self.forget_first(id);
        self.store.remove(&idle_resume_key(id))?;
        self.store.remove(&resume_key(id))?;
        self.store.remove(&crate::chat::binding_key(id))?;
        Ok(())
    }

    /// 旧会话只保留记录；不接管旧进程，不在升级时重新运行旧命令。
    pub async fn recover(&self) {
        self.termd.upgrade_if_running().await;
        let live = self.termd.list_sessions_if_running().await;
        for row in self.store.instances().unwrap_or_default() {
            if row.archived_at.is_some() { continue; }
            let mut opts = self.opts(&row.id);
            let exists = live.as_ref().map(|sessions| sessions.iter().any(|session| session.id == row.id));
            if !opts.termd {
                if exists == Some(true) {
                    // 旧版本可能在这个记录上已经打开了 termd，保留它。
                    opts.termd = true;
                    let _ = self.store.set(&opts_key(&row.id), &opts);
                } else {
                    // 先标成已停止；只有用户再次打开才启动，旧启动任务不会在升级时重复执行。
                    if self.store.set_want_running(&row.id, false).is_ok() {
                        if let Err(e) = self.clear_retired_binding(&row.id) {
                            tracing::warn!(id = %row.id, error = ?e.code, "清理旧终端绑定失败");
                        }
                    }
                }
                continue;
            }
            // 没有成功取得会话列表时不要改已有 termd 会话的运行标记。
            if row.want_running && !row.auto_start && exists == Some(false) {
                let _ = self.store.set_want_running(&row.id, false);
            }
        }
    }

    pub async fn supervise(self: Arc<Self>) {
        let mut orphans = HashSet::new();
        let mut swept = Instant::now();
        loop {
            if swept.elapsed() >= ORPHAN_SWEEP {
                swept = Instant::now();
                orphans = self.sweep_orphans(orphans).await;
            }
            let sessions = self.termd_sessions_map().await;
            for row in self.store.instances().unwrap_or_default().into_iter().filter(|r| r.want_running && r.auto_start) {
                if !sessions.contains_key(&row.id) {
                    if let Err(e) = self.resume(&row.id, false).await {
                        tracing::warn!(id = %row.id, error = ?e.code, "恢复 termd 终端失败");
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// 只清理连续两轮无运行标记、且确实属于此数据库的 termd 会话。
    async fn sweep_orphans(&self, before: HashSet<String>) -> HashSet<String> {
        let Ok(rows) = self.store.instances() else { return before };
        let stopped: HashSet<&str> = rows.iter().filter(|r| !r.want_running && self.opts(&r.id).termd).map(|r| r.id.as_str()).collect();
        let Some(sessions) = self.termd.list_sessions_if_running().await else { return HashSet::new() };
        let now: HashSet<String> = sessions.into_iter().filter(|s| stopped.contains(s.id.as_str())).map(|s| s.id).collect();
        for id in now.intersection(&before) {
            let _g = self.session_op(id).await;
            if !self.store.instance(id).ok().flatten().is_some_and(|row| !row.want_running && self.opts(id).termd) {
                continue;
            }
            let doomed = self.task_processes(id).await;
            crate::proctree::signal(&doomed);
            let ok = self.termd.stop_session(id).await.unwrap_or(false);
            tracing::info!(session = %id, ok, "结束游离的 termd 会话");
            if !doomed.is_empty() {
                crate::proctree::reap(doomed).await;
            }
        }
        now.difference(&before).cloned().collect()
    }

    pub async fn shutdown(&self) {
        // termd 独立于客户端；关闭客户端不能终止用户的任务。
    }

    pub fn capabilities(&self) -> serde_json::Value {
        json!({
            "backend": "termd",
            "persistent": self.is_persistent(),
            "termd": self.termd.available(),
            "ttyd": false,
            "fonts": self.paths.fonts.is_some(),
            "os": crate::paths::os_name(),
            "root": crate::platform::is_root(),
        })
    }
}

/// 一套终端配色的 xterm.js `theme`（JSON）。启动 ttyd 时通过 `-t` 传进去；已经开着的终端换配色时由
/// term-inject.js 从 `term_themes_js` 里取同一份（见 gateway/assets.rs）。未知名称按 `dark`。
pub fn xterm_theme(name: &str) -> &'static str {
    match name {
        // 潟湖：深海蓝底、米白文字、阳光黄光标，ANSI 颜色鲜亮，不是一片黑
        "lagoon" => r##"{"background":"#16204a","foreground":"#e9eeff","cursor":"#ffcc4d","cursorAccent":"#16204a","selectionBackground":"#34468a","black":"#1b2550","red":"#ff6b81","green":"#4ee2a0","yellow":"#ffcc4d","blue":"#6aa8ff","magenta":"#d68cff","cyan":"#3fd8f2","white":"#dfe6ff","brightBlack":"#7182c4","brightRed":"#ff8fa0","brightGreen":"#7cf0bd","brightYellow":"#ffdb7a","brightBlue":"#93c1ff","brightMagenta":"#e4adff","brightCyan":"#7ae6f7","brightWhite":"#ffffff"}"##,
        // 落日：梅子紫底、橘粉光标
        "sunset" => r##"{"background":"#2b1736","foreground":"#fbeaf0","cursor":"#ff8a5c","cursorAccent":"#2b1736","selectionBackground":"#5a3170","black":"#3a2046","red":"#ff6b8b","green":"#9ee37d","yellow":"#ffc857","blue":"#7fb2ff","magenta":"#ff7ad9","cyan":"#5ee0d0","white":"#f0dbe6","brightBlack":"#9a78a8","brightRed":"#ff94ab","brightGreen":"#bdf09f","brightYellow":"#ffd986","brightBlue":"#a8cbff","brightMagenta":"#ff9fe5","brightCyan":"#8cecdf","brightWhite":"#ffffff"}"##,
        // 薄荷（默认）：浅薄荷底、翠绿光标
        "mint" => r##"{"background":"#f2fbf7","foreground":"#15352b","cursor":"#00a676","cursorAccent":"#ffffff","selectionBackground":"#c6eedd","black":"#15352b","red":"#e5484d","green":"#0f9d58","yellow":"#c27c00","blue":"#2563eb","magenta":"#b5179e","cyan":"#0891b2","white":"#c9dcd4","brightBlack":"#6b8f82","brightRed":"#ff5f63","brightGreen":"#18b36b","brightYellow":"#db9200","brightBlue":"#3b82f6","brightMagenta":"#d02bb5","brightCyan":"#06a6c9","brightWhite":"#ffffff"}"##,
        // 橘子汽水：奶油白底、橘色光标
        "tangerine" => r##"{"background":"#fff7ee","foreground":"#3a2414","cursor":"#ff6a1f","cursorAccent":"#ffffff","selectionBackground":"#ffd7b5","black":"#3a2414","red":"#e53935","green":"#2e9e44","yellow":"#c77700","blue":"#1e6fe0","magenta":"#c2185b","cyan":"#00897b","white":"#e8d6c6","brightBlack":"#9a7a64","brightRed":"#ff5a4e","brightGreen":"#3cb85a","brightYellow":"#e08f00","brightBlue":"#3d86f5","brightMagenta":"#e0337a","brightCyan":"#00a493","brightWhite":"#ffffff"}"##,
        // AI 助手命令行风格：暖色的近黑背景、米白文字、陶土橙光标与强调色，ANSI 颜色压低饱和度，长时间看不累
        "agent" => r##"{"background":"#1a1915","foreground":"#e8e4dc","cursor":"#d97757","cursorAccent":"#1a1915","selectionBackground":"#4a3f37","selectionForeground":"#faf8f3","black":"#24221e","red":"#e06c5a","green":"#8fbf7a","yellow":"#e3b35c","blue":"#7aa2d6","magenta":"#c48bc9","cyan":"#6fbfb5","white":"#d8d3c8","brightBlack":"#6e6a61","brightRed":"#ef8a76","brightGreen":"#a9d394","brightYellow":"#f0c97e","brightBlue":"#9dbde6","brightMagenta":"#d8a8dc","brightCyan":"#92d6cd","brightWhite":"#faf8f3"}"##,
        "light" => r##"{"background":"#fbfbfd","foreground":"#1f2330","cursor":"#4f46e5","cursorAccent":"#ffffff","selectionBackground":"#c7d2fe","black":"#1f2330","red":"#d9364f","green":"#12a150","yellow":"#b7791f","blue":"#4f46e5","magenta":"#a23fd1","cyan":"#0891b2","white":"#d4d7e1","brightBlack":"#6b7285","brightRed":"#e5536a","brightGreen":"#1fb866","brightYellow":"#c98f2b","brightBlue":"#6366f1","brightMagenta":"#b95ee0","brightCyan":"#06b6d4","brightWhite":"#ffffff"}"##,
        _ => r##"{"background":"#11131a","foreground":"#e3e6ee","cursor":"#a5b4fc","cursorAccent":"#11131a","selectionBackground":"#3b3f63","black":"#1b1e27","red":"#f06a7e","green":"#3ccf7c","yellow":"#e0a846","blue":"#818cf8","magenta":"#c084fc","cyan":"#22d3ee","white":"#d6d9e2","brightBlack":"#5c6375","brightRed":"#ff8a9b","brightGreen":"#6ee7a0","brightYellow":"#f5c46a","brightBlue":"#a5b4fc","brightMagenta":"#d8b4fe","brightCyan":"#67e8f9","brightWhite":"#ffffff"}"##,
    }
}

/// 所有配色的 xterm.js `theme`，写成 `{"tangerine":{…},…}`，给 term-inject.js 换配色用。
pub fn term_themes_js() -> String {
    let items: Vec<String> = crate::settings::THEMES.iter().map(|n| format!("\"{n}\":{}", xterm_theme(n))).collect();
    format!("{{{}}}", items.join(","))
}

pub fn launch_command_line(row: &InstanceRow, opts: Opts, root: bool) -> Option<String> {
    match row.launch.as_str() {
        "codex" if opts.full_access => Some("codex -c check_for_update_on_startup=false --yolo".into()),
        "codex" => Some("codex -c check_for_update_on_startup=false".into()),
        "claude" if opts.full_access && root => Some("IS_SANDBOX=1 claude --dangerously-skip-permissions".into()),
        "claude" if opts.full_access => Some("claude --dangerously-skip-permissions".into()),
        "claude" if root => Some("IS_SANDBOX=1 claude --allow-dangerously-skip-permissions".into()),
        "claude" => Some("claude --allow-dangerously-skip-permissions".into()),
        "agy" if opts.full_access => Some("agy --dangerously-skip-permissions".into()),
        "agy" => Some("agy".into()),
        "custom" => Some(row.command.clone()),
        _ => None,
    }
}

/// 对话界面：启动命令前加终端标识，后面加 hooks 配置（`--settings`），要接着某个会话时加 `--resume`。
/// 环境变量用 POSIX 写法，PowerShell / cmd 由 shells.rs 改成各自的写法。
/// 对话界面的启动命令：Claude Code 加 `--settings`，Codex 选用看看的 profile。
fn with_chat(row: &InstanceRow, cmd: &str, settings: &Path, resume: Option<&str>) -> String {
    with_chat_hooks(cmd, &row.id, settings, resume)
}

fn interactive_terminal(shell: &crate::shells::Shell) -> Vec<String> {
    let argv = shell.interactive();
    #[cfg(unix)]
    if shell.args.is_empty() && Path::new(&shell.program).file_name().is_some_and(|n| n == "bash") && std::env::var_os("PROMPT_COMMAND").is_none() {
        let dirs = crate::tools::managed_bins();
        if !dirs.is_empty() {
            if let Ok(path) = std::env::join_paths(dirs) {
                return bash_with_tools(argv, Path::new(&path));
            }
        }
    }
    argv
}

// /etc/profile 可能整个替换 PATH。在 Bash 首次显示提示符前恢复托管目录，
// 不写用户的启动文件。用户在启动文件里设置自己的 PROMPT_COMMAND 时以用户的为准。
#[cfg(unix)]
fn bash_with_tools(argv: Vec<String>, dir: &Path) -> Vec<String> {
    let dir = crate::shells::quote_arg(&dir.to_string_lossy(), crate::shells::Family::Posix);
    let hook = format!(r#"PROMPT_COMMAND=unset PROMPT_COMMAND; export PATH={dir}:"$PATH""#);
    ["/usr/bin/env".into(), hook].into_iter().chain(argv).collect()
}

/// 程序换成完整路径：
/// - Claude Code 不在 PATH 里（例如只有 Claude 桌面版自带的那一份）；
/// - Unix 登录脚本可能重置 PATH，改用设置里检测到的 Codex；
/// - Windows 上的 Codex 直接调 `codex.exe`：npm 装的 Codex 在 PowerShell 里先找到的是 `codex.ps1`，
///   默认的执行策略（Restricted）不让运行脚本，终端里只看到“无法加载文件 …codex.ps1”；`codex.cmd` 又会吃掉参数里的特殊字符。
fn with_launch_program(row: &InstanceRow, cmd: &str, family: crate::shells::Family) -> String {
    let program = match row.launch.as_str() {
        "claude" => crate::agents::claude_launch_program(),
        "codex" => crate::chat::codex_launch::program().map(|p| p.display().to_string()),
        "agy" => crate::agents::agy_launch_program(),
        _ => None,
    };
    match program {
        Some(p) => with_program(cmd, &row.launch, &p, family),
        None => cmd.to_string(),
    }
}

/// 把命令开头（跳过 `NAME=值` 这样的环境变量）的程序名换成完整路径，按 shell 的写法加引号。
/// 不是以这个程序名开头的命令原样返回。
fn with_program(cmd: &str, tool: &str, program: &str, family: crate::shells::Family) -> String {
    use crate::shells::Family;
    let mut prefix = String::new();
    let mut rest = cmd;
    while let Some((word, tail)) = rest.split_once(' ') {
        let Some((k, _)) = word.split_once('=') else { break };
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            break;
        }
        prefix.push_str(word);
        prefix.push(' ');
        rest = tail;
    }
    let Some(args) = rest.strip_prefix(tool).filter(|a| a.is_empty() || a.starts_with(' ')) else { return cmd.to_string() };
    let quoted = match family {
        Family::Pwsh => format!("& '{}'", program.replace('\'', "''")),
        Family::Cmd => format!("\"{program}\""),
        Family::Nu => format!("^'{program}'"),
        Family::Posix | Family::Other => format!("'{}'", program.replace('\'', "'\\''")),
    };
    // npm 的 codex 通过 /usr/bin/env node 启动，登录脚本也可能丢掉同目录的 Node。
    #[cfg(unix)]
    if matches!(tool, "codex" | "claude" | "agy") && family == Family::Posix {
        if let Some(dir) = Path::new(program).parent().filter(|d| d.is_absolute() && d.join("node").is_file()) {
            let bin = crate::shells::quote_arg(&dir.to_string_lossy(), family);
            return format!(r#"{prefix}PATH={bin}:"$PATH" {quoted}{args}"#);
        }
    }
    format!("{prefix}{quoted}{args}")
}

pub fn with_chat_hooks(cmd: &str, id: &str, settings: &Path, resume: Option<&str>) -> String {
    let path = settings.display().to_string().replace('"', "");
    let resume = resume.filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).map(|s| format!(" --resume {s}")).unwrap_or_default();
    format!("{}={id} {cmd} --settings \"{path}\"{resume}", crate::chat::hooks::INSTANCE_ENV)
}

/// agent 会话名最长多少个字符（太长的界面上也只显示一行）
const TITLE_MAX: usize = 80;

fn clip_title(t: &str) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= TITLE_MAX {
        return t;
    }
    format!("{}…", t.chars().take(TITLE_MAX - 1).collect::<String>())
}

/// agent 设置的终端标题：去掉前面的状态符号（Claude Code 的 ✳、转圈的 ⠂ 等）；
/// 没设置过的（tmux 默认是主机名）、只是工具名或 shell 名、像路径和 `用户@主机:目录` 的提示符标题都不算。
fn clean_pane_title(title: &str, host: &str) -> Option<String> {
    let raw = title.trim();
    if raw.starts_with('/') || raw.starts_with('~') || (raw.contains('@') && raw.contains(':')) {
        return None;
    }
    let t = raw.trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
    let lower = t.to_lowercase();
    let host = host.trim().to_lowercase();
    const GENERIC: [&str; 14] = ["claude code", "claude", "codex", "openai codex", "agy", "antigravity", "bash", "zsh", "sh", "fish", "pwsh", "powershell", "tmux", "node"];
    if t.is_empty() || lower == host || host.split('.').next() == Some(lower.as_str()) || GENERIC.contains(&lower.as_str()) {
        return None;
    }
    Some(t.to_string())
}

/// 没填名字时的默认名：带上文件夹名，一眼看出是哪个项目——`my-app · Claude Code`，普通终端就是 `my-app`；
/// 重名时加序号（`my-app · Claude Code 2`）。文件夹是主目录或根目录（名字说明不了什么）时用工具名加序号。
fn default_name(launch: &str, workdir: &str, taken: &HashSet<&str>) -> String {
    let tool = match launch {
        "codex" => Some("Codex"),
        "claude" => Some("Claude Code"),
        "agy" => Some("Antigravity"),
        _ => None,
    };
    let base = match (folder_name(workdir), tool) {
        (Some(dir), Some(tool)) => format!("{dir} · {tool}"),
        (Some(dir), None) => dir,
        (None, tool) => {
            let tool = tool.unwrap_or("终端");
            return (1..).map(|n| format!("{tool} {n}")).find(|n| !taken.contains(n.as_str())).unwrap_or_default();
        }
    };
    // 名字最长 40 个字符：太长的文件夹名截短，留出序号的位置
    let base: String = if base.chars().count() > 36 {
        match tool {
            Some(tool) => format!("{}… · {tool}", folder_name(workdir).unwrap_or_default().chars().take(35 - tool.chars().count() - 3).collect::<String>()),
            None => format!("{}…", base.chars().take(35).collect::<String>()),
        }
    } else {
        base
    };
    if !taken.contains(base.as_str()) {
        return base;
    }
    (2..).map(|n| format!("{base} {n}")).find(|n| !taken.contains(n.as_str())).unwrap_or(base)
}

/// 工作目录最后一级的名字；主目录、根目录（含 `C:\`）、空的返回 None。
fn folder_name(workdir: &str) -> Option<String> {
    let full = expand_home(workdir.trim());
    let trimmed = full.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || dirs::home_dir().is_some_and(|h| Path::new(trimmed) == h) {
        return None;
    }
    let name = trimmed.rsplit(['/', '\\']).next()?.trim();
    (!name.is_empty() && !name.ends_with(':') && name != "~").then(|| name.to_string())
}

fn expand_home(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        if let Some(h) = dirs::home_dir() {
            return format!("{}{}", h.display(), &p[1..]);
        }
    }
    p.to_string()
}

/// 外层 Claude Code 给它自己的子进程设的标记：看看是在 Claude Code 的终端里启动的时候（比如让 AI 重启看看）会传下去，
/// 会话里的 Claude Code 就以为自己是子会话，不存对话记录（“Transcript saving is off — inherited CLAUDE_CODE_CHILD_SESSION”）。
/// `CLAUDE_CONFIG_DIR` 不在里面：那是用户自己设的
const OUTER_AGENT_ENV: &[&str] = &[
    "CLAUDECODE", "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_EXECPATH", "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN", "CLAUDE_PID", "CLAUDE_EFFORT",
];

/// 子进程环境：保证 UTF-8（中文输入输出正常），并去掉外层 tmux、外层 Claude Code 的变量。
/// 对话模式直接启动的 Claude 等子进程共用。
fn utf8_lang_override() -> Option<&'static str> {
    let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .is_some_and(|v| v.to_ascii_lowercase().replace('-', "").contains("utf8"));
    if !utf8 && !cfg!(windows) {
        Some(if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" })
    } else {
        None
    }
}

pub(crate) fn apply_env(cmd: &mut Command) {
    cmd.env_remove("TMUX").env_remove("TMUX_PANE");
    for k in OUTER_AGENT_ENV {
        cmd.env_remove(k);
    }
    if let Some(lang) = utf8_lang_override() {
        cmd.env("LANG", lang);
    }
    cmd.env("COLORTERM", "truecolor");
}

/// 终端面板信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    pub pid: u32,
    pub cwd: String,
    pub command: String,
}

pub fn log_tail(path: &Path) -> String {
    let s = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = s.lines().rev().take(30).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn pending_session_operation_does_not_lock_other_sessions() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let instances = Instances::new(Arc::new(Store::memory().unwrap()), paths);
        let active = instances.session_op("one").await;
        let other = tokio::time::timeout(Duration::from_millis(100), instances.session_op("two")).await;
        assert!(other.is_ok());
        let same = tokio::time::timeout(Duration::from_millis(40), instances.session_op("one")).await;
        assert!(same.is_err());
        drop(active);
        let next = tokio::time::timeout(Duration::from_millis(100), instances.session_op("one")).await;
        assert!(next.is_ok());
    }
    use super::*;

    #[test]
    fn every_theme_has_an_xterm_palette() {
        let all: serde_json::Value = serde_json::from_str(&term_themes_js()).unwrap();
        for n in crate::settings::THEMES {
            assert!(all[n]["background"].is_string(), "{n}");
        }
    }

    #[test]
    fn pane_titles_from_agents() {
        assert_eq!(super::clean_pane_title("✳ 修登录页", "box").as_deref(), Some("修登录页"));
        assert_eq!(super::clean_pane_title("⠂ Fix the login page", "box").as_deref(), Some("Fix the login page"));
        for t in ["box", "box.local", "✳ Claude Code", "codex", "~/w/app", "/home/a", "me@box:~/w", ""] {
            assert_eq!(super::clean_pane_title(t, "box.local"), None, "{t}");
        }
        assert_eq!(super::clip_title(&"字".repeat(100)).chars().count(), 80);
    }

    fn row() -> InstanceRow {
        InstanceRow {
            id: "abcd2345".into(),
            name: "我的终端".into(),
            workdir: "/tmp".into(),
            launch: "shell".into(),
            command: String::new(),
            shell: String::new(),
            auto_start: false,
            want_running: false,
            archived_at: None,
            port: 41001,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[tokio::test]
    async fn archive_survives_restart_and_rejects_stale_deletes() {
        let home = tempfile::tempdir().unwrap();
        let db = home.path().join("test.sqlite");
        let open = || {
            let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
            Instances::new(Arc::new(Store::open(&db).unwrap()), paths)
        };
        let inst = open();
        let r = InstanceRow { auto_start: true, ..row() };
        inst.store.insert_instance(&r).unwrap();
        let id = &r.id;
        let dir = inst.paths.attach_dir(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file"), b"test").unwrap();
        lock(&inst.titles).titles.insert(id.clone(), "archived title".into());
        let at = inst.archive(id, false).await.unwrap();
        assert_eq!(inst.archive(id, false).await.unwrap(), at);
        assert_eq!(inst.delete_checked(id, Some(0)).await.unwrap_err().code, "INSTANCE_CHANGED");
        drop(inst);

        let inst = open();
        assert!(inst.list().await.unwrap().is_empty());
        assert!(inst.store.used_ports().unwrap().is_empty());
        let other = InstanceRow { id: "test1234".into(), ..row() };
        inst.store.insert_instance(&other).unwrap();
        assert!(inst.start(id).await.is_err());
        assert!(inst.exists(id));
        let archived = inst.archived().unwrap();
        assert_eq!(archived[0].row.archived_at, Some(at));
        assert_eq!(archived[0].agent_title.as_deref(), Some("archived title"));
        assert!(!archived[0].row.want_running);
        assert!(archived[0].row.auto_start);
        assert!(inst.restore(id, Some(at + 1)).await.is_err());
        inst.restore(id, Some(at)).await.unwrap();
        assert!(inst.archived().unwrap().is_empty());
        assert_eq!(inst.delete_checked(id, Some(at)).await.unwrap_err().code, "INSTANCE_CHANGED");
        let restored = inst.get(id).await.unwrap();
        assert_eq!(restored.row.name, r.name);
        assert_ne!(restored.row.port, other.port);
        assert!(restored.row.port > 0);
        assert!(!restored.running);
        assert!(dir.join("file").exists());
        let at = inst.archive(id, false).await.unwrap();
        inst.delete_checked(id, Some(at)).await.unwrap();
        assert!(!inst.exists(id));
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn retired_backend_keeps_the_record_stopped_until_reopened() {
        let home = tempfile::tempdir().unwrap();
        let mut paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        paths.termd = None;
        let store = Arc::new(Store::memory().unwrap());
        let mut legacy = row();
        legacy.want_running = true;
        legacy.auto_start = true;
        store.insert_instance(&legacy).unwrap();
        store.set(&idle_resume_key(&legacy.id), &"legacy").unwrap();
        store.set(&resume_key(&legacy.id), &"legacy").unwrap();
        let transcript_path = home.path().join("old-transcript.jsonl");
        std::fs::write(&transcript_path, "historical output").unwrap();
        let binding = crate::chat::Binding { session_id: "legacy".into(), transcript_path: transcript_path.clone() };
        store.set(&crate::chat::binding_key(&legacy.id), &binding).unwrap();
        let inst = Instances::new(store.clone(), paths);
        inst.recover().await;
        let kept = store.instance(&legacy.id).unwrap().unwrap();
        assert_eq!(kept.name, legacy.name);
        assert!(kept.auto_start);
        assert!(!kept.want_running);
        assert!(store.get::<String>(&idle_resume_key(&kept.id)).unwrap().is_none());
        assert!(store.get::<String>(&resume_key(&kept.id)).unwrap().is_none());
        assert!(crate::chat::binding(&store, &kept.id).is_none());
        assert_eq!(std::fs::read_to_string(&transcript_path).unwrap(), "historical output");
        assert!(inst.endpoint(&kept.id).await.is_none());
        assert_eq!(inst.start(&kept.id).await.unwrap_err().code, "TERMD_MISSING");
        assert!(!store.instance(&kept.id).unwrap().unwrap().want_running);
    }

    #[tokio::test]
    async fn idle_protection_and_input_survive_reload() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let r = row();
        store.insert_instance(&r).unwrap();
        store.set(&opened_key(&r.id), &1_i64).unwrap();
        let inst = Instances::new(store.clone(), paths.clone());
        inst.set_keep_running(&r.id, true).await.unwrap();
        inst.note_input(&r.id);
        let reloaded = Instances::new(store.clone(), paths.clone());
        let chat = crate::chat::Chat::new(store.clone(), paths, reloaded.clone());
        let view = reloaded.get(&r.id).await.unwrap();
        let item = crate::idle_stop::describe(&reloaded, &chat, &view, Some(2));
        assert!(item.keep_running);
        assert!(item.active_at > 2);
        assert_eq!(item.active_at, reloaded.input_at(&r.id).unwrap());
        reloaded.set_keep_running(&r.id, false).await.unwrap();
        assert!(!reloaded.get(&r.id).await.unwrap().keep_running);
        assert!(reloaded.set_keep_running("missing", true).await.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn codex_login_path() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let managed = tmp.path().join("it's managed");
        let system = tmp.path().join("system");
        for (dir, version) in [(&managed, "new"), (&system, "old")] {
            std::fs::create_dir(dir).unwrap();
            let exe = dir.join("codex");
            std::fs::write(&exe, format!("#!/bin/sh\necho {version} \"$@\"\n")).unwrap();
            std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths([&managed, &system]).unwrap();
        let exe = crate::chat::codex_launch::find_unix(&path).unwrap();
        assert_eq!(exe, managed.join("codex"));
        let cmd = with_program("codex resume --yolo abc", "codex", exe.to_str().unwrap(), crate::shells::Family::Posix);
        let out = Command::new("/bin/sh").args(["-c", &cmd]).env("PATH", &system).output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"new resume --yolo abc\n");

        let argv = bash_with_tools(vec!["/bin/bash".into(), "--noprofile".into(), "--norc".into(), "-i".into()], &managed);
        let mut child = Command::new(&argv[0]).args(&argv[1..]).env_clear().env("PATH", system).env("HOME", tmp.path())
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"codex --version\ntest -z \"$PROMPT_COMMAND\"\nexit\n").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"new --version\n");
    }

    #[test]
    fn full_access_flags() {
        let mut r = row();
        let on = Opts { full_access: true, root_confirmed: true, ..Opts::default() };
        assert_eq!(launch_command_line(&r, Opts::default(), false), None);
        r.launch = "codex".into();
        assert_eq!(launch_command_line(&r, Opts::default(), false).as_deref(), Some("codex -c check_for_update_on_startup=false"));
        assert_eq!(launch_command_line(&r, on, true).as_deref(), Some("codex -c check_for_update_on_startup=false --yolo"));
        r.launch = "claude".into();
        assert_eq!(launch_command_line(&r, on, false).as_deref(), Some("claude --dangerously-skip-permissions"));
        assert_eq!(launch_command_line(&r, on, true).as_deref(), Some("IS_SANDBOX=1 claude --dangerously-skip-permissions"));
        assert_eq!(launch_command_line(&r, Opts::default(), false).as_deref(), Some("claude --allow-dangerously-skip-permissions"));
        assert_eq!(launch_command_line(&r, Opts::default(), true).as_deref(), Some("IS_SANDBOX=1 claude --allow-dangerously-skip-permissions"));
    }

    #[test]
    fn opts_validation() {
        let mut r = row();
        let mut o = Opts { full_access: true, root_confirmed: true, ..Opts::default() };
        Instances::validate_opts(&r, &mut o).unwrap();
        assert!(o == Opts::default(), "shell 终端忽略全部权限选项");
        r.launch = "claude".into();
        let mut o = Opts { full_access: false, root_confirmed: true, ..Opts::default() };
        Instances::validate_opts(&r, &mut o).unwrap();
        assert!(!o.root_confirmed);
        let mut o = Opts { full_access: true, root_confirmed: false, ..Opts::default() };
        Instances::validate_opts(&r, &mut o).unwrap();
        assert!(o.root_confirmed, "全部权限就是确认，root 下不用再确认");
    }

    #[test]
    fn claude_by_full_path() {
        use crate::shells::Family;
        let p = r"C:\Users\a\AppData\Roaming\Claude\claude-code\2.1.299\f0584be0fbaf\claude.exe";
        let cmd = "LOOKLOOK_INSTANCE=abcd2345 claude --settings \"C:/x/claude-hooks.json\"";
        assert_eq!(with_program(cmd, "claude", p, Family::Pwsh), format!("LOOKLOOK_INSTANCE=abcd2345 & '{p}' --settings \"C:/x/claude-hooks.json\""));
        // 环境变量前缀之后的程序名换成路径，换完再由 adapt_for 改成 PowerShell 的写法
        assert_eq!(
            crate::shells::adapt_for(&with_program(cmd, "claude", p, Family::Pwsh), Family::Pwsh),
            format!("$env:LOOKLOOK_INSTANCE='abcd2345'; & '{p}' --settings \"C:/x/claude-hooks.json\"")
        );
        assert_eq!(with_program("IS_SANDBOX=1 claude --dangerously-skip-permissions", "claude", "/opt/it's/claude", Family::Posix), "IS_SANDBOX=1 '/opt/it'\\''s/claude' --dangerously-skip-permissions");
        assert_eq!(with_program("claude", "claude", p, Family::Cmd), format!("\"{p}\""));
        assert_eq!(with_program("claudette --x", "claude", p, Family::Pwsh), "claudette --x");
        assert_eq!(with_program("codex --yolo", "claude", p, Family::Pwsh), "codex --yolo");
    }

    #[test]
    fn chat_hooks_wrap_the_launch_command() {
        let p = Path::new("/home/a/.local/share/looklook/run/claude-hooks.json");
        assert_eq!(
            with_chat_hooks("IS_SANDBOX=1 claude --dangerously-skip-permissions", "abcd2345", p, None),
            "LOOKLOOK_INSTANCE=abcd2345 IS_SANDBOX=1 claude --dangerously-skip-permissions --settings \"/home/a/.local/share/looklook/run/claude-hooks.json\""
        );
        assert!(with_chat_hooks("claude", "x", p, Some("96e9b84c-16d9-4bc7-ab76-f92861e5f141")).ends_with(" --resume 96e9b84c-16d9-4bc7-ab76-f92861e5f141"));
        assert!(!with_chat_hooks("claude", "x", p, Some("x; rm -rf /")).contains("rm"));
        let mut r = row();
        r.launch = "claude".into();
        let mut o = Opts { chat_ui: true, ..Opts::default() };
        Instances::validate_opts(&r, &mut o).unwrap();
        assert!(o.chat_ui);
        r.launch = "codex".into();
        Instances::validate_opts(&r, &mut o).unwrap();
        assert!(o.chat_ui, "Codex 也有对话界面");
        r.launch = "custom".into();
        Instances::validate_opts(&r, &mut o).unwrap();
        assert!(!o.chat_ui, "自定义命令没有对话界面");
    }

    #[test]
    fn names_and_paths() {
        let none = HashSet::new();
        assert_eq!(default_name("claude", "/srv/my-app", &none), "my-app · Claude Code");
        assert_eq!(default_name("shell", "/srv/my-app/", &none), "my-app");
        assert_eq!(default_name("codex", r"D:\code\web", &none), "web · Codex");
        let taken = HashSet::from(["my-app · Claude Code", "my-app · Claude Code 2", "Claude Code 1"]);
        assert_eq!(default_name("claude", "/srv/my-app", &taken), "my-app · Claude Code 3");
        // 主目录、根目录：用工具名加序号
        assert_eq!(default_name("claude", "~", &taken), "Claude Code 2");
        assert_eq!(default_name("shell", "/", &none), "终端 1");
        assert_eq!(default_name("shell", r"C:\", &none), "终端 1");
        let long = default_name("claude", &format!("/srv/{}", "x".repeat(60)), &none);
        assert!(long.chars().count() <= 36 && long.ends_with("… · Claude Code"), "{long}");
        if let Some(h) = dirs::home_dir() {
            assert_eq!(expand_home("~/x"), format!("{}/x", h.display()));
        }
    }

    #[test]
    fn probe_distinguishes_agy_ui_and_terminal_sessions() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let inst = Instances::new(store.clone(), paths);

        // 1. agy 对话界面会话（agy_acp_mode）：终端里只是 shell，没有探测到进程时 tool 仍为 agy，bound 走 chat::binding
        let agy_ui_row = InstanceRow { id: "agyui001".into(), port: 41101, launch: "agy".into(), ..row() };
        store.insert_instance(&agy_ui_row).unwrap();
        store.set(&opts_key(&agy_ui_row.id), &Opts { chat_ui: true, termd: true, ..Opts::default() }).unwrap();
        store
            .set(
                &format!("chat.{}", agy_ui_row.id),
                &crate::chat::Binding { session_id: "ui-conv-1".into(), transcript_path: PathBuf::from("agy/ui-conv-1") },
            )
            .unwrap();
        let agy_ui_view = inst.view_with(agy_ui_row.clone(), &HashMap::new());
        assert!(inst.agy_acp_mode(&agy_ui_row));
        assert_eq!(inst.resolve_tool(&agy_ui_view, None, true), Some("agy"));
        assert_eq!(inst.resolve_bound(&agy_ui_view, None).as_deref(), Some("ui-conv-1"));

        // 即使在 agy UI 会话的 shell 标签里手动跑了别的 agy 或 claude，tool 仍是 agy，bound 仍以 chat::binding 为准
        let manual_agy = crate::session_probe::Found { tool: "agy", since: 100, conv: Some("shell-conv-9".into()), busy: Some(true), account: None };
        let manual_claude = crate::session_probe::Found { tool: "claude", since: 100, conv: Some("claude-9".into()), busy: Some(true), account: None };
        assert_eq!(inst.resolve_tool(&agy_ui_view, Some(&manual_claude), true), Some("agy"));
        assert_eq!(inst.resolve_bound(&agy_ui_view, Some(&manual_agy)).as_deref(), Some("ui-conv-1"));

        // 2. agy 终端会话（!chat_ui）：bound 优先取进程探测到的对话号
        let agy_term_row = InstanceRow { id: "agytrm01".into(), port: 41102, launch: "agy".into(), ..row() };
        store.insert_instance(&agy_term_row).unwrap();
        store.set(&opts_key(&agy_term_row.id), &Opts { chat_ui: false, termd: true, ..Opts::default() }).unwrap();
        store
            .set(
                &format!("chat.{}", agy_term_row.id),
                &crate::chat::Binding { session_id: "old-binding".into(), transcript_path: PathBuf::from("agy/old-binding") },
            )
            .unwrap();
        let agy_term_view = inst.view_with(agy_term_row.clone(), &HashMap::new());
        assert!(!inst.agy_acp_mode(&agy_term_row));
        assert_eq!(inst.resolve_tool(&agy_term_view, Some(&manual_agy), true), Some("agy"));
        assert_eq!(inst.resolve_bound(&agy_term_view, Some(&manual_agy)).as_deref(), Some("shell-conv-9"));

        // 3. codex app-server 模式与 claude sdk 模式：终端里没探测到进程时也认出对应工具
        let codex_ui_row = InstanceRow { id: "cdxui001".into(), port: 41103, launch: "codex".into(), ..row() };
        store.insert_instance(&codex_ui_row).unwrap();
        store.set(&opts_key(&codex_ui_row.id), &Opts { chat_ui: true, termd: true, ..Opts::default() }).unwrap();
        let codex_ui_view = inst.view_with(codex_ui_row.clone(), &HashMap::new());
        assert!(inst.codex_app_mode(&codex_ui_row));
        assert_eq!(inst.resolve_tool(&codex_ui_view, None, true), Some("codex"));

        let claude_ui_row = InstanceRow { id: "cldui001".into(), port: 41104, launch: "claude".into(), ..row() };
        store.insert_instance(&claude_ui_row).unwrap();
        store.set(&opts_key(&claude_ui_row.id), &Opts { chat_ui: true, sdk: true, termd: true, ..Opts::default() }).unwrap();
        let claude_ui_view = inst.view_with(claude_ui_row.clone(), &HashMap::new());
        assert!(inst.claude_sdk_mode(&claude_ui_row));
        assert_eq!(inst.resolve_tool(&claude_ui_view, None, true), Some("claude"));
    }
}

#[cfg(test)]
mod operator_tests {
    use super::clean_operator;

    #[test]
    fn operator_name_is_cleaned() {
        assert_eq!(clean_operator("  小王  "), "小王");
        assert_eq!(clean_operator("a\u{0}b\u{7}\nc"), "ab c");
        assert_eq!(clean_operator("x\u{202E}gpj.exe\u{200B}"), "xgpj.exe", "方向控制、零宽字符去掉");
        assert_eq!(clean_operator("a \t\r\n  b"), "a b");
        assert_eq!(clean_operator(&"名".repeat(40)).chars().count(), 32);
        assert_eq!(clean_operator(&format!("{} z", "a".repeat(31))), "a".repeat(31), "截断后不留结尾空格");
        assert_eq!(clean_operator("\u{200B} \u{FEFF}"), "");
    }
}

#[cfg(test)]
mod default_perm_tests {
    use super::*;

    #[tokio::test]
    async fn resume_requires_the_original_workspace_before_creating_an_instance() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), Paths::discover(Some(home.path().to_path_buf())).unwrap());
        let dir = home.path().join("released");
        let make = |workdir| Input {
            launch: Some("codex".into()), workdir, resume: Some(Resume { id: "old".into(), fork: false }), ..Default::default()
        };
        assert_eq!(instances.create(make(Some(dir.display().to_string()))).await.unwrap_err().code, "WORKDIR_NOT_FOUND");
        assert_eq!(instances.create(make(None)).await.unwrap_err().code, "WORKDIR_NOT_FOUND");
        store.with(|db| db.execute(
            "INSERT INTO conversation_index(agent,native_id,logical_id,workdir,updated_ms,running) VALUES('codex','old','old',?,0,0)",
            [dir.display().to_string()],
        )).unwrap();
        assert_eq!(instances.create(make(None)).await.unwrap_err().code, "WORKDIR_NOT_FOUND");
        assert!(store.instances().unwrap().is_empty());
        assert!(!dir.exists());
        std::fs::create_dir(&dir).unwrap();
        if instances.is_persistent() {
            assert_eq!(instances.create(make(None)).await.unwrap().row.workdir, dir.display().to_string());
        }
    }

    #[tokio::test]
    async fn quick_workspaces_are_isolated_and_never_chosen_by_untrusted_json() {
        let dir = tempfile::tempdir().unwrap();
        let inst = Instances::new(Arc::new(Store::memory().unwrap()), Paths::discover(Some(dir.path().to_path_buf())).unwrap());
        let plain: Input = serde_json::from_str(r#"{"quick_directory":true}"#).unwrap();
        assert!(!plain.quick_directory);
        let make = || Input { quick_directory: true, private: Some(true), workdir: Some(dir.path().display().to_string()), ..Default::default() };
        let a = inst.create(make()).await.unwrap();
        let b = inst.create(make()).await.unwrap();
        assert!(a.private && b.private);
        assert_ne!(a.row.workdir, b.row.workdir);
        assert!(dir.path().join(&a.row.id).is_dir());
        assert!(dir.path().join(&b.row.id).is_dir());
    }

    #[tokio::test]
    async fn omitted_full_access_follows_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let paths = Paths::discover(Some(dir.path().to_path_buf())).unwrap();
        let inst = Instances::new(store.clone(), paths);
        let wd = dir.path().display().to_string();

        let s = crate::settings::Settings { default_full_access: false, ..crate::settings::Settings::load(&store) }.normalized();
        s.save(&store, 10).unwrap();
        let r_ask = inst.create(Input { name: Some("ask".into()), workdir: Some(wd.clone()), launch: Some("codex".into()), chat_ui: Some(true), ..Default::default() }).await.unwrap();
        assert!(!inst.opts(&r_ask.row.id).full_access);

        let s = crate::settings::Settings { default_full_access: true, ..crate::settings::Settings::load(&store) }.normalized();
        s.save(&store, 20).unwrap();
        let r_full = inst.create(Input { name: Some("full".into()), workdir: Some(wd), launch: Some("claude".into()), chat_ui: Some(true), ..Default::default() }).await.unwrap();
        assert!(inst.opts(&r_full.row.id).full_access);
    }
}

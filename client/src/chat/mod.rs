//! Claude Code 对话界面（docs/CLAUDE_UI.md）。
//!
//! tmux 里照常运行交互式 `claude`（启动时用 `--settings` 注入 hooks），对话界面是同一个进程的第二个视图：
//!
//! - **hooks**（`hooks.rs`、`POST /hook`）：实时状态（运行中、空闲、等待审批）、绑定会话与 transcript、权限审批；
//! - **transcript**（`transcript.rs`）：对话内容的唯一来源，hook 丢了也能补回来；
//! - **tmux**：送输入（分块“打字”，图片路径用粘贴）、停止（Esc）、抓屏判断 TUI 当前是不是普通输入框（`screen.rs`）。
//!
//! 审批时 TUI 也同时弹出了自己的确认框，两边谁先回答算谁的（实测）；任何异常都交给 TUI，不会自动放行。
//!
//! Codex 不走这一套（docs/CODEX_UI.md）：对话模式的 Codex 由看看通过 `codex app-server` 驱动（`codex_chat.rs`），
//! 不跑 TUI、没有 hooks。快照、事件推送、读记录文件（rollout）和审批挂起两边共用；任务面板、后台命令只有 Claude Code 有。

pub mod agent;
pub mod native;
pub(crate) mod driver;
pub mod agy_acp;
pub mod agy_chat;
pub mod agy_log;
pub mod agy_rewind;
pub mod board;
pub mod claude_chat;
pub mod claude_sdk;
pub mod codex_app;
pub mod codex_artifacts;
pub mod codex_chat;
pub mod codex_launch;
pub mod codex_rollout;
pub mod codex_screen;
pub mod codex_worktree;
pub mod worktree;
pub mod commands;
pub mod hooks;
pub mod manage;
pub mod mentions;
pub mod model_memory;
pub mod models;
pub mod prompts;
pub mod screen;
pub mod transcript;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, oneshot, watch};

use crate::error::LocalError;
use crate::instances::Instances;
use crate::paths::Paths;
use crate::store::Store;
use agent::{Agent, PendingView, TranscriptReader};
use screen::Screen;
use transcript::{Change, Item, Transcript};

/// 客户端最多替界面挂起一个审批这么久（hook 的超时是 600 秒），到时间交给 TUI
const PERMISSION_WAIT: Duration = Duration::from_secs(590);
/// 打开对话时先发最后这么多条，更早的往上翻时再取
pub const SNAPSHOT_ITEMS: usize = 200;
/// “打字”：每块字符数和块间间隔（一次送太多会被 TUI 当成粘贴，包进 `<pasted_content>`）
const TYPE_CHUNK: usize = 64;
const TYPE_GAP: Duration = Duration::from_millis(30);
/// 超过这么长就直接粘贴（打字太慢），TUI 会把它显示成 `[Pasted text]`
pub const PASTE_ABOVE: usize = 8_000;
/// 运行中多久没有 hook 就去看一眼屏幕（Esc 中断没有任何 hook）
const QUIET: Duration = Duration::from_secs(3);
/// 压缩上下文最多按这么久算“运行中”
const COMPACT_MAX: Duration = Duration::from_secs(600);
/// claude 在运行却一直没有 SessionStart：没带 hooks 启动，或者 hooks 被用户配置关掉了
const ATTACH_GRACE: Duration = Duration::from_secs(10);
/// Claude Code 启动后头几秒屏幕是空的（2.1.310 实测 3 秒多，登录 shell 慢时更久），之后才画出输入框：
/// 这段时间里认不出来的屏幕算“还在启动”，不弹“在等你选择”。读得出来的选择框（信任目录等）照常马上弹
const STARTUP_WAIT: Duration = Duration::from_secs(20);
/// 认不出来的界面一直开着这么久，界面上才提示“终端里开着别的界面”
const OTHER_HINT: Duration = Duration::from_secs(10);
/// 额度用完的菜单多久没人选，就替用户选“等重置后自动继续”
/// Claude Code 从这个版本起有“立即发送”（`chat:sendNow`，Ctrl+X Ctrl+S）
const SEND_NOW_SINCE: (u32, u32, u32) = (2, 1, 275);
const LIMIT_AUTO_AFTER: Duration = Duration::from_secs(60);
/// 额度用完（StopFailure）后多久还没看到菜单，就不再等它
const LIMIT_MENU_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Claude Code 没在运行，或者没接上 hooks（`reason` 说明）
    #[default]
    Detached,
    Idle,
    Running,
    /// 等待审批（界面上有审批条，TUI 上也有确认框）
    Approval,
    /// TUI 上是对话框、选择器之类，界面处理不了，要到终端里操作
    Tui,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub session_id: String,
    pub transcript_path: PathBuf,
}

pub(crate) fn binding_key(id: &str) -> String {
    format!("chat.{id}")
}

/// 对话界面记下的这个终端当前的 Claude Code 会话（`/clear`、`/resume` 后会换）。
pub fn binding(store: &crate::store::Store, id: &str) -> Option<Binding> {
    store.get(&binding_key(id)).ok().flatten()
}

/// Confirm a prompt across consecutive polls of the same turn/approval.
#[derive(Default)]
struct InputEvidence(Option<(Phase, Option<u64>, bool)>);

impl InputEvidence {
    fn observe(&mut self, phase: Phase, pending: Option<u64>, busy: Option<bool>) -> bool {
        let next = busy.map(|busy| (phase, pending, busy));
        let confirmed = next.is_some() && self.0 == next;
        self.0 = next;
        confirmed
    }
}

struct Pending {
    id: u64,
    at: Instant,
    tool: String,
    /// `permission` / `question` / `plan`（[`Agent::pending_kind`]）
    kind: &'static str,
    input: Value,
    suggestions: Value,
    tx: Option<oneshot::Sender<String>>,
}

impl Pending {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn resolve(&mut self, out: String) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(out);
        }
    }
}

/// Acknowledging /interrupt is not evidence that the engine actually stopped.
/// The nonce is local to one running turn; never persist or infer it from history.
#[derive(Default)]
struct StopProof {
    turn: String,
    requested_key: Option<String>,
    requested_session: Option<String>,
    confirmed: bool,
}

#[derive(Default)]
struct State {
    stop: StopProof,
    binding: Option<Binding>,
    phase: Phase,
    reason: Option<&'static str>,
    tool: Option<String>,
    mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// 屏幕状态栏上的后台任务个数（`1 shell`、`2 subagents`）
    background: Vec<(u32, String)>,
    /// 正在运行的子代理（SubagentStart 到 SubagentStop）
    agents: HashSet<String>,
    error: Option<String>,
    pending: Option<Pending>,
    last_hook: Option<Instant>,
    /// 这次看到 claude 在运行的起点（判断“没接上 hooks”）
    claude_since: Option<Instant>,
    version: Option<String>,
    stats: transcript::Stats,
    /// 运行中屏幕上的状态行和正在输出的那段回复（transcript 里还没有）
    live: screen::Live,
    /// 正在替界面按键（切换模型时的确认框、后台任务列表）：这段时间里屏幕上的对话框不算“要到终端里操作”
    hold: Option<Instant>,
    /// 最近一条回复实际用的模型、那条回复的 message.id
    actual_model: Option<String>,
    model_msg: Option<String>,
    /// 在界面上选模型时最近一条回复是哪条：之后有了新回复，选的模型才算生效
    model_set_at: Option<Option<String>>,
    /// 最近一条回复时上下文里的 token 数
    context: Option<u64>,
    title: Option<String>,
    /// 运行中发的、还在 Claude Code 队列里的消息
    queued: Vec<String>,
    /// 额度用完、正在等重置后自动继续：屏幕上 `continuing automatically at 3pm` 里的 `at 3pm`
    limit_wait: Option<String>,
    /// 额度用完的菜单没人选时，看看在这个时间（毫秒）替用户选“等重置后自动继续”
    limit_auto_at: Option<i64>,
    /// TUI 上的选择框（phase 为 tui 时）
    dialog: Option<screen::Dialog>,
    /// 空闲时输入框里灰色的推荐回复（Claude Code 跑完一轮后给的下一步建议）
    suggestion: Option<String>,
    /// Codex（app-server）的这一轮、上下文窗口、累计 token
    codex: codex_chat::CodexSt,
    /// Antigravity（agy acp）的会话设置、排队的消息、用量
    agy: agy_chat::AgySt,
    /// 走 stream-json 的 Claude Code（claude_chat.rs）的进程和状态
    sdk: claude_chat::SdkSt,
    /// 上一次抓屏认不出输入框、也读不出选择框时的屏幕（去掉转义）。重绘、缩放到一半时会抓到这种半截屏幕，
    /// 前后两次一模一样才算真的开着别的界面
    odd_screen: Option<String>,
    input_candidate: InputEvidence,
    /// 从什么时候起屏幕上一直开着认不出来的界面
    other_since: Option<Instant>,
    /// 认不出来的界面开了一阵子（[`OTHER_HINT`]）：界面上只提示一下，不当成“在等你选择”（不锁输入框、不推送）
    other: bool,
    /// 这次启动后屏幕上出现过输入框（之前认不出来的屏幕多半是还在启动，见 [`STARTUP_WAIT`]）
    drawn: bool,
    /// 正在压缩上下文（PreCompact 到 PostCompact）：这期间屏幕上的转圈认不出来，不能按屏幕改成空闲
    compacting: Option<Instant>,
    /// 看板（board.rs）：进入当前状态的时间（毫秒）
    since: i64,
    /// 最近一次有进展的时间（毫秒）：hook 事件、Codex 事件、状态变化。卡住提醒用（docs/PLAN_2026-10-27.md §2）
    active_at: i64,
    /// 看板：这一轮、看过没有、标题（存在本机数据库里）
    board: board::Meta,
    /// `board` 改了、还没存
    board_dirty: bool,
    /// 这一轮怎么结束的（hook 先知道，切到空闲时用）
    end_hint: Option<board::Outcome>,
    /// 有人正在看这个会话（会话页可见且有焦点）到这个时间（毫秒）
    active_until: i64,
    /// 正在做的事（`board::doing`）
    doing: Option<Value>,
    /// 这一轮的摘要已经找过了
    summary_tried: bool,
    /// Codex 最后一段回复（摘要用）
    last_reply: Option<String>,
    /// 本轮用户发出的原话（文档模式自动提交说明用）
    last_prompt: Option<String>,
    /// 文档三栏视图里当前正在看的文档相对路径（每轮注入给 AI）
    active_doc: Option<String>,
    /// 协作者无权改文档时，提醒 AI 只读回答
    doc_readonly: bool,
    /// 按前端幂等键合并重试，独立提交可以有相同正文
    dedup: SubmitDedup,
}

const INPUT_DEDUP_ID_TTL: Duration = Duration::from_secs(60);
const INPUT_DEDUP_ID_CAP: usize = 32;

type SubmitResult = Result<Value, LocalError>;
type SubmitCell = Arc<tokio::sync::OnceCell<(Instant, SubmitResult)>>;

#[derive(Default)]
struct SubmitDedup {
    ids: std::collections::VecDeque<(String, SubmitCell)>,
}

impl SubmitDedup {
    // 同一个 ID 的并发请求等待同一个结果。失败后允许手动重试，取消的初始化可以由等待者接手。
    fn claim(&mut self, id: &str) -> Result<SubmitCell, LocalError> {
        self.ids.retain(|(_, cell)| match cell.get() {
            None => Arc::strong_count(cell) > 1,
            Some((at, Ok(v))) => at.elapsed() <= INPUT_DEDUP_ID_TTL && v["delivered"] != false,
            Some((_, Err(_))) => false,
        });
        if let Some((_, cell)) = self.ids.iter().find(|(key, _)| key == id) {
            return Ok(cell.clone());
        }
        if self.ids.len() >= INPUT_DEDUP_ID_CAP {
            let pos = self.ids.iter().position(|(_, cell)| cell.initialized()).ok_or_else(|| LocalError::new("CHAT_BUSY"))?;
            self.ids.remove(pos);
        }
        let cell = SubmitCell::default();
        self.ids.push_back((id.to_string(), cell.clone()));
        Ok(cell)
    }
}

/// 推给界面的事件
#[derive(Debug, Clone)]
pub enum Event {
    Status(Value),
    Items { start: usize, items: Vec<Item> },
    /// 前面的内容变了或者换了会话：重新取快照
    Reset,
}

/// 跟读的记录文件：Claude Code 的 transcript（任务面板、子代理这些只有它有），或者别的工具的（Codex 的 rollout）
enum Reader {
    Claude(Transcript),
    Other(Box<dyn TranscriptReader>),
}

impl Reader {
    fn open(agent: &dyn Agent, path: PathBuf) -> Self {
        match agent.launch() {
            "claude" => Reader::Claude(Transcript::new(path)),
            _ => Reader::Other(agent.open_transcript(path)),
        }
    }

    fn get(&self) -> &dyn TranscriptReader {
        match self {
            Reader::Claude(t) => t,
            Reader::Other(r) => r.as_ref(),
        }
    }

    fn get_mut(&mut self) -> &mut dyn TranscriptReader {
        match self {
            Reader::Claude(t) => t,
            Reader::Other(r) => r.as_mut(),
        }
    }

    /// 只有 Claude Code 才有的功能（任务面板、后台命令）用
    fn claude(&self) -> Option<&Transcript> {
        match self {
            Reader::Claude(t) => Some(t),
            Reader::Other(_) => None,
        }
    }
}

/// 资源看板要的对话模式进程（见 [`Chat::process_roots`]）
#[derive(Debug, Default)]
pub struct ProcessRoots {
    /// 终端 id → stream-json Claude Code 的进程号
    pub sdk: Vec<(String, u32)>,
    /// Codex app-server 的进程号
    pub codex: Vec<u32>,
    /// app-server 里加载着几段对话
    pub codex_loaded: Option<usize>,
    pub codex_bg: Vec<codex_chat::BgTerm>,
    /// Antigravity `agy acp` 的进程号（每个账号一个）
    pub agy: Vec<u32>,
    /// `agy acp` 里加载着几段对话
    pub agy_loaded: Option<usize>,
}

pub struct Inst {
    continue_gate: tokio::sync::RwLock<()>,
    codex_profile_op: tokio::sync::RwLock<()>,
    codex_attach_lock: tokio::sync::Mutex<()>,
    assistant_profile_op: Arc<tokio::sync::RwLock<()>>,
    id: String,
    /// 这个终端运行的 AI 工具
    agent: &'static dyn Agent,
    st: Mutex<State>,
    tx: broadcast::Sender<Event>,
    tr: tokio::sync::Mutex<Option<Reader>>,
    /// 子代理的 transcript（“任务”面板用，增量跟读）
    agents: tokio::sync::Mutex<HashMap<PathBuf, Transcript>>,
    viewers: AtomicUsize,
    watching: AtomicBool,
    /// 收到的 `UserPromptSubmit` 个数（确认输入送达）
    prompts: watch::Sender<u64>,
    /// 正在看着额度用完的菜单（[`Chat::guard_limit`]）
    limit_guard: AtomicBool,
    /// Claude Code 走 stream-json（不抓屏、不打字，见 claude_chat.rs）
    sdk: AtomicBool,
    /// 助理的大脑（assistant.rs）：对话里不给换权限模式
    brain: AtomicBool,
    /// 文档模式每轮结束自动提交用（不改 Chat::new 签名）
    store: Arc<Store>,
    instances: Arc<Instances>,
}

/// 对话模式 Claude Code 每轮报的上下文窗口（按模型）存在哪（客户端重启后用量面板接着用）
pub(super) fn windows_key(id: &str) -> String {
    format!("chat.windows.{id}")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Chat {
    store: Arc<Store>,
    paths: Paths,
    instances: Arc<Instances>,
    token: String,
    next_id: AtomicU64,
    insts: Mutex<HashMap<String, Arc<Inst>>>,
    /// Codex 的 app-server
    codex: Arc<codex_chat::Hub>,
    codex_accounts: Mutex<HashMap<String, Arc<codex_chat::Hub>>>,
    /// Codex official browser sign-ins share a loopback listener even with isolated accounts.
    codex_login_ops: tokio::sync::Mutex<()>,
    /// Antigravity 的 agy acp
    agy: agy_chat::Hub,
    /// stream-json 的 Claude Code
    sdk: claude_chat::Hub,
    /// 管理台的本机地址（[`Self::publish`] 记下；Codex 大脑的助理工具地址用它）
    addr: Mutex<Option<std::net::SocketAddr>>,
    me: Weak<Chat>,
}

/// 一个打开着的对话视图；没有视图时不跟读 transcript、不抓屏。
pub struct Viewer {
    inst: Arc<Inst>,
    _terminal: crate::updater::TerminalGuard,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.inst.viewers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Chat {
    pub fn new(store: Arc<Store>, paths: Paths, instances: Arc<Instances>) -> Arc<Self> {
        // 对话模式（stream-json）起的 Claude Code 对话在历史里列出来：读回记下的，再补上现有会话正绑着的（升级前起的）
        crate::history::load_own(&store);
        #[cfg(not(test))]
        crate::history::set_codex_accounts_dir(paths.home.join("codex-accounts"));
        for row in store.instances().unwrap_or_default() {
            if row.launch == "codex" {
                let key = codex_chat::switches_key(&row.id);
                if let Ok(None) = store.get::<Vec<String>>(&key) {
                    if let Some(b) = binding(&store, &row.id) {
                        if let Some(chain) = codex_rollout::legacy_switches(&b.transcript_path, &b.session_id) {
                            let _ = store.set(&key, &chain);
                        }
                    }
                }
            } else if instances.claude_sdk_mode(&row) {
                if let Some(b) = store.get::<Binding>(&binding_key(&row.id)).ok().flatten() {
                    crate::history::mark_own(&store, &b.session_id);
                }
            }
        }
        Arc::new_cyclic(|me| Self {
            store,
            paths,
            instances,
            token: crate::util::random_secret(),
            next_id: AtomicU64::new(1),
            insts: Mutex::new(HashMap::new()),
            codex: Default::default(),
            codex_accounts: Default::default(),
            codex_login_ops: Default::default(),
            agy: Default::default(),
            sdk: Default::default(),
            addr: Mutex::new(None),
            me: me.clone(),
        })
    }

    /// 写 `run/hook.json`（本机地址与令牌）和 hooks 配置文件。
    pub fn publish(&self, addr: std::net::SocketAddr) -> std::io::Result<()> {
        *lock(&self.addr) = Some(addr);
        hooks::write_endpoint(&self.paths, addr, &self.token)?;
        hooks::ensure_settings(&self.paths, None).map(|_| ())
    }

    pub fn token_ok(&self, token: &str) -> bool {
        crate::gateway::ct_eq(token, &self.token)
    }

    fn inst(&self, id: &str) -> Arc<Inst> {
        let mut map = lock(&self.insts);
        map.entry(id.to_string())
            .or_insert_with(|| {
                let binding: Option<Binding> = self.store.get(&binding_key(id)).ok().flatten();
                let meta: board::Meta = self.store.get(&board::key(id)).ok().flatten().unwrap_or_default();
                // 只有带对话界面的启动类型才会走到这里（require 查过 chat_ui），认不出时按 Claude Code
                let agent = self.store.instance(id).ok().flatten().and_then(|r| agent::for_launch(&r.launch)).unwrap_or(&agent::Claude);
                let choice = (agent.launch() == "codex").then(|| codex_chat::saved_choice(&self.store, id)).flatten();
                let chosen = choice.is_some();
                let (model, effort) = choice.map(|c| (c.model, c.effort)).unwrap_or_default();
                Arc::new(Inst {
                    codex_attach_lock: Default::default(),
                    continue_gate: Default::default(),
                    codex_profile_op: Default::default(),
                    assistant_profile_op: Default::default(),
                    id: id.to_string(),
                    agent,
                    st: Mutex::new(State {
                        stop: Default::default(),
                        // 客户端重启后先按空闲处理，抓屏和下一个 hook 会纠正
                        phase: if binding.is_some() { Phase::Idle } else { Phase::Detached },
                        reason: None,
                        binding,
                        tool: None,
                        mode: None,
                        model,
                        effort,
                        background: vec![],
                        agents: HashSet::new(),
                        error: None,
                        pending: None,
                        last_hook: None,
                        claude_since: None,
                        version: None,
                        stats: Default::default(),
                        live: Default::default(),
                        hold: None,
                        actual_model: None,
                        model_msg: None,
                        model_set_at: chosen.then_some(None),
                        context: None,
                        title: None,
                        queued: vec![],
                        limit_wait: None,
                        limit_auto_at: None,
                        dialog: None,
                        suggestion: None,
                        codex: Default::default(),
                        agy: Default::default(),
                        sdk: Default::default(),
                        odd_screen: None,
                        input_candidate: Default::default(),
                        other_since: None,
                        other: false,
                        drawn: false,
                        compacting: None,
                        since: crate::util::system_ms(),
                        active_at: 0,
                        board: meta,
                        board_dirty: false,
                        end_hint: None,
                        active_until: 0,
                        doing: None,
                        summary_tried: false,
                        last_reply: None,
                        last_prompt: None,
                        active_doc: None,
                        doc_readonly: false,
                        dedup: SubmitDedup::default(),
                    }),
                    tx: broadcast::channel(256).0,
                    tr: tokio::sync::Mutex::new(None),
                    agents: tokio::sync::Mutex::new(HashMap::new()),
                    viewers: AtomicUsize::new(0),
                    watching: AtomicBool::new(false),
                    prompts: watch::channel(0).0,
                    limit_guard: AtomicBool::new(false),
                    sdk: AtomicBool::new(self.store.instance(id).ok().flatten().is_some_and(|r| self.instances.claude_sdk_mode(&r))),
                    brain: AtomicBool::new(crate::assistant::is_brain(&self.store, id)),
                    store: self.store.clone(),
                    instances: self.instances.clone(),
                })
            })
            .clone()
    }

    /// 会话停掉时放下对话：这一轮停下，Codex 对话从共用的 app-server 里卸载，Claude Code stream-json 进程结束。
    /// 这些都不在 tmux 里，`Instances::stop` 结束不到；不放下的话会话停了对话还在跑、还占着
    /// （ChatGPT 桌面端打开同一段对话会提示被占用）。绑定留着，再启动或发消息时接着这段对话。
    pub fn watch_stops(self: &Arc<Self>) {
        let mut rx = self.instances.on_stop();
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let id = match rx.recv().await {
                    Ok(id) => id,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let Some(me) = me.upgrade() else { return };
                tokio::spawn(async move { me.release(&id).await });
            }
        });
    }

    pub async fn release(&self, id: &str) {
        let Some(inst) = lock(&self.insts).get(id).cloned() else { return };
        match inst.agent.launch() {
            "codex" => {
                if let Err(e) = self.codex_interrupt(id).await {
                    tracing::debug!(id, error = ?e, "停会话：Codex 这一轮没停下");
                }
                self.codex_release(&inst).await;
            }
            "agy" => {
                if let Err(e) = self.agy_cancel_turn(id).await {
                    tracing::debug!(id, error = ?e, "停会话：agy 这一轮没停下");
                }
            }
            _ => Self::sdk_release(&inst),
        }
    }

    /// 终端删除时清掉记录；挂起的审批交给 TUI（进程也已经结束了）。
    pub fn forget(&self, id: &str) {
        if let Some(inst) = lock(&self.insts).remove(id) {
            let mut st = lock(&inst.st);
            if let Some(p) = st.pending.as_mut() {
                p.resolve(String::new());
            }
            if let Some(p) = st.sdk.proc.take() {
                p.kill();
            }
            if inst.agent.launch() == "codex" {
                let thread = st.binding.as_ref().map(|b| b.session_id.clone());
                if let Some(me) = self.me.upgrade() {
                    tokio::spawn(async move { me.codex_forget(thread).await });
                }
            }
            if inst.agent.launch() == "agy" {
                let session = st.binding.as_ref().map(|b| b.session_id.clone());
                if let Some(me) = self.me.upgrade() {
                    tokio::spawn(async move { me.agy_forget(session).await });
                }
            }
        }
        // 开着的旁聊也放掉
        if let Some(me) = self.me.upgrade() {
            let id = id.to_string();
            tokio::spawn(async move {
                me.codex_side_close(&id).await;
                if let Some(s) = me.agy_side_take(&id) {
                    me.agy_forget(Some(s)).await;
                }
            });
        }
        let _ = self.store.remove(&binding_key(id));
        let _ = self.store.remove(&windows_key(id));
        let _ = self.store.remove(&board::key(id));
        let _ = self.store.remove(&agy_chat::limit_key(id));
        let _ = self.store.remove(&codex_chat::limit_key(id));
        let _ = self.store.remove(&agy_chat::mode_key(id));
        let _ = self.store.remove(&codex_chat::perm_key(id));
        let _ = self.store.remove(&codex_chat::choice_key(id));
        let _ = self.store.remove(&codex_chat::switches_key(id));
        let _ = self.store.remove(&claude_chat::mode_key(id));
    }

    fn require(&self, id: &str) -> Result<(), LocalError> {
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        if !self.instances.opts(id).chat_ui || self.instances.native_tui(&row) {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        Ok(())
    }

    // ---------------- 状态 ----------------

    fn status_of(inst: &Inst, st: &State) -> Value {
        let mut caps = inst.agent.caps();
        if inst.sdk.load(Ordering::Relaxed) {
            // stream-json：没有 TUI 可以退回去（审批不能“到终端里回答”）
            caps["sdk"] = json!(true);
        }
        // 编辑重发（[`Chat::edit`]）
        if inst.sdk.load(Ordering::Relaxed) || inst.agent.launch() == "codex" {
            caps["edit"] = json!(true);
            // 运行中也能换模型、思考强度（stream-json 随时发控制请求；Codex 下一轮 turn/start 带上）
            caps["live_settings"] = json!(true);
        }
        if inst.agent.launch() == "agy" {
            caps["edit"] = json!(true);
            caps["live_settings"] = json!(true);
        }
        // Codex 的提问工具没有多选字段（答案是数组）：界面上每道题可以自己打开多选
        if inst.agent.launch() == "codex" {
            caps["q_multi_toggle"] = json!(true);
        }
        // 助理的大脑：权限由助理的权限模式定（助理页上换），对话里不给换模式、不进计划模式
        if inst.brain.load(Ordering::Relaxed) {
            caps["mode"] = json!(false);
            caps["plan"] = json!(false);
            caps["assistant"] = json!(true);
        }
        let mut v = json!({
            "agent": inst.agent.launch(),
            "caps": caps,
            "dialog": st.dialog,
            "phase": st.phase,
            "reason": st.reason,
            "tool": st.tool,
            "mode": st.mode,
            "model": st.model,
            "actual_model": st.actual_model,
            // 在界面上选了模型、还没有新的回复：模型按钮上显示选的那个
            "model_pending": st.model_set_at.as_ref().is_some_and(|at| *at == st.model_msg),
            // 模型是在界面上选的（之后回复用的模型和它对不上时，界面上提示）
            "model_chosen": st.model_set_at.is_some(),
            "context": st.context,
            "title": st.title,
            // Codex：这段对话实际在哪个目录（在托管工作树里时和终端的工作目录不同）
            "cwd": st.codex.cwd.as_ref(),
            // Claude Code 队列里的（读 transcript）；Codex 是插话（`turn/steer`）发出去、还没进对话的
            "queued": st.queued.iter().chain(&st.codex.steered).collect::<Vec<_>>(),
            // Codex / agy：排到这一轮之后的（这一轮结束后作为下一轮发出，可逐条取回）
            "later": st.codex.later.iter().chain(&st.agy.queued).map(|(t, i)| json!({ "text": t, "images": i.len() }))
                .chain(st.agy.failed.iter().map(|(t, i)| json!({ "text": t, "images": i.len(), "failed": true }))).collect::<Vec<_>>(),
            "limit": Self::limit_view(&st),
            "effort": st.effort,
            // Codex 的 /goal
            "goal": st.codex.goal,
            // Codex 的快速模式（设置栏的开关、/fast）
            "fast": (inst.agent.launch() == "codex").then(|| codex_chat::fast_on(&st.codex)),
            // 终端里开着这里读不出来的界面（只提示，phase 不变）
            "other": st.other,
            "suggestion": st.suggestion,
            "background": st.background.iter().map(|(n, kind)| json!({ "n": n, "kind": kind })).collect::<Vec<_>>(),
            // 空闲时不可能有前台子代理：SDK 收过 background_tasks_changed 后以其后台 agent 数为准，避免漏掉 SubagentStop 后多报
            "agents": if st.phase == Phase::Idle && st.sdk.bg_seen { Self::background_agent_count(&st.background) } else { st.agents.len() },
            "error": st.error,
            "session_id": st.binding.as_ref().map(|b| &b.session_id),
            "version": st.version,
            "stats": st.stats,
            "activity": st.live.activity,
            "preview": st.live.text,
            "cmd_output": st.live.commands.last().map(|c| &c.output),
            "cmd_name": st.live.commands.last().and_then(|c| c.command.as_ref()),
            // 正在输出的回复是 Markdown 原文（stream-json、Codex 的增量）；TUI 的 Claude Code 是从屏幕上抓的、已经排过版的文字
            "preview_md": inst.agent.launch() != "claude" || st.sdk.proc.is_some(),
            "pending": st.pending.as_ref().map(|p| json!({
                "id": p.id,
                "kind": p.kind(),
                "tool": p.tool,
                "input": p.input,
                "suggestions": p.suggestions,
            })),
        });
        // agy：上一轮额度用完（换哪个账号接着）、刚自动换过账号（放在 json! 外面：宏展开有递归上限）
        v["codex_quota"] = json!(st.codex.quota);
        v["codex_switched"] = json!(st.codex.switched);
        v["retry"] = json!(st.codex.retry.as_ref().filter(|_| st.phase == Phase::Running));
        v["agy_quota"] = json!(st.agy.quota_out);
        v["agy_switched"] = json!(st.agy.switched);
        // agy 的历史只在内存里（session/load 重放完才有）：已有会话还没加载完时标上，界面先显示加载中，不要闪成新会话
        let loading = inst.agent.launch() == "agy"
            && st.phase != Phase::Detached
            && st.binding.as_ref().is_some_and(|b| !lock(&agy_log::shared(&b.session_id)).loaded);
        v["loading"] = json!(loading);
        if let Some(key) = Self::stop_target(inst, st) {
            v["stop_turn"] = json!(key);
        } else if !loading && Self::can_continue(inst, st) {
            v["stopped_turn"] = json!(st.stop.requested_key);
        }
        v
    }

    fn emit_status(inst: &Inst, st: &State) {
        let _ = inst.tx.send(Event::Status(Self::status_of(inst, st)));
    }

    fn background_agent_count(bg: &[(u32, String)]) -> usize {
        bg.iter().filter(|(_, k)| matches!(k.as_str(), "subagent" | "agent")).map(|(n, _)| *n as usize).sum()
    }

    /// 主会话空闲时不可能有前台子代理：后台任务列表里 agent 数为 0 时，清空因 `SubagentStop` 丢失而残留的 `st.agents`
    fn reconcile_idle_agents(st: &mut State) -> bool {
        if st.phase == Phase::Idle && !st.agents.is_empty() && Self::background_agent_count(&st.background) == 0 {
            st.agents.clear();
            return true;
        }
        false
    }

    /// 审批答完：清掉挂起的、换状态。状态本来就是这个时 `set_phase` 不发更新，界面上的卡片会一直挂着（点了像没反应），这里总要发一次
    fn settle(inst: &Inst, st: &mut State, phase: Phase) {
        st.pending = None;
        let same = st.phase == phase && st.reason.is_none();
        Self::set_phase(inst, st, phase, None);
        if same {
            Self::emit_status(inst, st);
        }
    }

    /// 点了停止：不再显示“正在使用 X…”（停下来的那一刻不一定有 hook / 结果告诉我们）
    fn stop_tool(inst: &Inst, st: &mut State) {
        if st.tool.is_some() || st.doing.is_some() {
            st.tool = None;
            st.doing = None;
            Self::emit_status(inst, st);
        }
    }

    fn set_phase(inst: &Inst, st: &mut State, phase: Phase, reason: Option<&'static str>) {
        if st.phase != phase || st.reason != reason {
            st.input_candidate = InputEvidence::default();
            let turn_finished = Self::enter(st, phase);
            st.phase = phase;
            st.reason = reason;
            if phase != Phase::Running {
                st.tool = None;
                st.doing = None;
                st.live = Default::default();
            }
            if phase != Phase::Tui {
                st.dialog = None;
            }
            if phase != Phase::Idle {
                st.suggestion = None;
            }
            Self::emit_status(inst, st);
            // 文档模式：一轮正常结束时在后台自动提交改动，作者设为会话发起成员（代码项目由 auto_commit_turn 跳过）
            if turn_finished && phase == Phase::Idle && !inst.brain.load(Ordering::Relaxed) {
                let prompt = st.last_prompt.clone().or_else(|| st.board.first_prompt.clone()).unwrap_or_default();
                let store = inst.store.clone();
                let instances = inst.instances.clone();
                let id = inst.id.clone();
                let engine = inst.agent.launch();
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn_blocking(move || {
                        let Ok(Some(row)) = store.instance(&id) else { return };
                        let member_id = instances.created_by(&id).unwrap_or_else(|| crate::members::OWNER.to_string());
                        match crate::docs_git::auto_commit_turn(&store, Path::new(&row.workdir), &member_id, engine, &prompt) {
                            Ok(Some(res)) => {
                                crate::feishu_bot::notify_doc_updated_bg(store, row.workdir, res.files, member_id, engine.to_string(), prompt);
                            }
                            Ok(None) => {}
                            Err(e) => tracing::debug!(id, error = ?e, "文档自动提交失败"),
                        }
                    });
                }
            }
        }
    }

    /// 状态要换了（还没换）：记下时间，按需开始或结束一轮（看板，docs/TASK_BOARD.md §3.2）。返回是否刚刚结束了一轮
    fn enter(st: &mut State, phase: Phase) -> bool {
        if st.phase == phase {
            return false;
        }
        if phase == Phase::Running {
            st.stop = StopProof { turn: crate::util::random_id(20), ..Default::default() };
        } else if phase != Phase::Idle || st.phase != Phase::Running || !st.stop.confirmed {
            st.stop = StopProof::default();
        }
        let now = crate::util::system_ms();
        let (was, since) = (st.phase, st.since);
        st.since = now;
        st.active_at = now;
        let active = st.board.turn.as_ref().is_some_and(board::Turn::active);
        match phase {
            Phase::Running | Phase::Approval if !active => {
                st.board.turn = Some(board::Turn { started_at: now, ..Default::default() });
                st.end_hint = None;
                st.summary_tried = false;
                st.last_reply = None;
                st.board_dirty = true;
                false
            }
            // 没看到开始的那一轮（客户端重启时正在跑）也算一轮，从进入上个状态时算起
            Phase::Idle | Phase::Detached if active || matches!(was, Phase::Running | Phase::Approval) => {
                let mut turn = st.board.turn.take().filter(board::Turn::active).unwrap_or(board::Turn { started_at: since, ..Default::default() });
                let outcome = match st.end_hint.take() {
                    Some(o) => o,
                    None if st.error.is_some() => board::Outcome::Failed,
                    None if phase == Phase::Detached => board::Outcome::Interrupted,
                    None => board::Outcome::Done,
                };
                turn.ended_at = Some(now);
                turn.outcome = Some(outcome);
                turn.error = st.error.clone().filter(|_| outcome == board::Outcome::Failed);
                // 结束的时候有人正看着：不算“没看过”
                if st.active_until > now {
                    st.board.seen_at = now;
                }
                st.board.turn = Some(turn);
                st.board_dirty = true;
                true
            }
            _ => false,
        }
    }

    // ---------------- hooks ----------------

    /// 一个 hook 事件（`POST /hook`）。返回要写到 hook 程序 stdout 的内容（只有审批会有）。
    pub async fn hook(self: &Arc<Self>, id: &str, ev: Value) -> String {
        if self.store.instance(id).ok().flatten().is_none() {
            return String::new();
        }
        let inst = self.inst(id);
        let name = ev["hook_event_name"].as_str().unwrap_or("").to_string();
        let tool = ev["tool_name"].as_str().map(String::from);
        let rebound = {
            let mut st = lock(&inst.st);
            st.last_hook = Some(Instant::now());
            st.active_at = crate::util::system_ms();
            // Codex 的权限看 app-server（codex_chat 的 perm_of），hook 里的是 Claude 那套名字
            if let Some(m) = ev["permission_mode"].as_str().filter(|_| inst.agent.launch() != "codex") {
                st.mode = Some(m.to_string());
            }
            if let Some(m) = ev["model"].as_str() {
                st.model = Some(m.to_string());
                st.model_set_at = None;
            }
            if let Some(e) = ev["effort"].as_str().or_else(|| ev["effort"]["level"].as_str()) {
                st.effort = Some(e.to_string());
            }
            let from_subagent = ev["agent_id"].as_str().is_some_and(|s| !s.is_empty());
            let agent = ev["agent_id"].as_str().filter(|_| !ev["agent_type"].as_str().unwrap_or("").is_empty()).map(String::from);
            let rebound = self.rebind(&inst, &mut st, &ev, &name);
            // stream-json 的会话：进程退出由 claude_chat 处理（被结束的进程临走也发 SessionEnd），不能把对话页弄成断开
            let sdk = inst.sdk.load(Ordering::Relaxed);
            match name.as_str() {
                "SessionEnd" if sdk => {}
                "SessionStart" => {
                    // 自动压缩发生在一轮当中，不能改成空闲
                    if ev["source"] != "compact" {
                        st.error = None;
                        st.agents.clear();
                        Self::set_phase(&inst, &mut st, Phase::Idle, None);
                    }
                }
                "SessionEnd" => {
                    Self::drop_pending(&mut st);
                    st.compacting = None;
                    st.agents.clear();
                    Self::set_phase(&inst, &mut st, Phase::Detached, Some("ended"));
                }
                "UserPromptSubmit" => {
                    Self::drop_pending(&mut st);
                    st.error = None;
                    if let Some(p) = ev["prompt"].as_str() {
                        Self::note_prompt(&mut st, p);
                    }
                    inst.prompts.send_modify(|n| *n += 1);
                    Self::set_phase(&inst, &mut st, Phase::Running, None);
                }
                // 后台子代理在主轮次结束后（Idle）调工具：不把主会话拉回 Running（否则之后不会有 Stop，会永久卡“正在处理”）
                "PreToolUse" if from_subagent && st.phase != Phase::Running => {}
                "PreToolUse" => {
                    if st.phase != Phase::Approval {
                        st.tool = tool.clone();
                        st.doing = tool.as_deref().map(|t| board::doing(t, &ev["tool_input"]));
                        Self::enter(&mut st, Phase::Running);
                        st.phase = Phase::Running;
                        st.reason = None;
                        Self::emit_status(&inst, &st);
                    }
                }
                "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                    if st.pending.as_ref().is_some_and(|p| Some(&p.tool) == tool.as_ref()) {
                        Self::drop_pending(&mut st);
                    }
                    // 工具跑完了就别再挂着“正在使用 X…”，下一个工具开始时再显示
                    if st.tool.is_some() && (tool.is_none() || st.tool == tool) {
                        st.tool = None;
                        st.doing = None;
                        if st.phase == Phase::Running {
                            Self::emit_status(&inst, &st);
                        }
                    }
                    if !from_subagent || st.phase == Phase::Running {
                        Self::set_phase(&inst, &mut st, Phase::Running, None);
                    }
                }
                // Codex 有 Interrupt（Esc 中断）；Claude Code 没有，靠抓屏
                "Stop" | "Interrupt" => {
                    st.end_hint = Some(if name == "Stop" { board::Outcome::Done } else { board::Outcome::Interrupted });
                    if let Some(r) = ev["last_assistant_message"].as_str().and_then(board::first_para) {
                        st.last_reply = Some(r);
                    }
                    Self::drop_pending(&mut st);
                    st.compacting = None;
                    Self::set_phase(&inst, &mut st, Phase::Idle, None);
                    if st.sdk.bg_seen && Self::reconcile_idle_agents(&mut st) {
                        Self::emit_status(&inst, &st);
                    }
                }
                "StopFailure" => {
                    // 额度用完时 Claude Code 可能弹菜单问怎么办：没人管的时候替用户选“等重置后自动继续”
                    self.guard_limit(&inst);
                    Self::drop_pending(&mut st);
                    st.compacting = None;
                    st.error = ev["error"].as_str().or_else(|| ev["message"].as_str()).map(|s| s.chars().take(500).collect());
                    Self::set_phase(&inst, &mut st, Phase::Idle, None);
                    if st.sdk.bg_seen {
                        Self::reconcile_idle_agents(&mut st);
                    }
                    Self::emit_status(&inst, &st);
                }
                "Notification" => match ev["notification_type"].as_str() {
                    // 确认框出来了但不是我们挂起的审批（例如审批已经超时）：要到终端里回答
                    Some("permission_prompt" | "elicitation_dialog") if st.pending.is_none() && !sdk => Self::set_phase(&inst, &mut st, Phase::Tui, None),
                    Some("idle_prompt") if st.pending.is_none() && st.phase == Phase::Running => Self::set_phase(&inst, &mut st, Phase::Idle, None),
                    _ => {}
                },
                // Stop 之后总会有一个 agent_type 为空的 SubagentStop（后台生成推荐提示），不算
                "SubagentStop" if ev["agent_type"].as_str().unwrap_or("").is_empty() => {}
                // 后台子代理在主轮次结束后才启/停：只更新个数，不把主会话拉回 Running
                "SubagentStart" if st.phase != Phase::Running => {
                    if agent.is_some_and(|a| st.agents.insert(a)) {
                        Self::emit_status(&inst, &st);
                    }
                }
                "SubagentStop" if st.phase != Phase::Running => {
                    if agent.is_some_and(|a| st.agents.remove(&a)) {
                        Self::emit_status(&inst, &st);
                    }
                }
                "SubagentStart" | "SubagentStop" | "PreCompact" => {
                    match (name.as_str(), agent) {
                        ("SubagentStart", Some(a)) => {
                            st.agents.insert(a);
                        }
                        ("SubagentStop", Some(a)) => {
                            st.agents.remove(&a);
                        }
                        _ => {}
                    }
                    if st.phase != Phase::Approval {
                        Self::set_phase(&inst, &mut st, Phase::Running, None);
                    }
                    if name == "PreCompact" {
                        st.compacting = Some(Instant::now());
                        st.live.activity = Some("compacting".into());
                        Self::emit_status(&inst, &st);
                    }
                }
                "PostCompact" => {
                    st.compacting = None;
                    // 手动压缩（/compact）做完就空闲了；自动压缩发生在一轮当中，接着跑
                    if ev["trigger"] == "manual" {
                        Self::set_phase(&inst, &mut st, Phase::Idle, None);
                    } else if st.live.activity.as_deref() == Some("compacting") {
                        st.live.activity = None;
                        Self::emit_status(&inst, &st);
                    }
                }
                _ => {}
            }
            rebound
        };
        if rebound {
            *inst.tr.lock().await = None;
            let _ = inst.tx.send(Event::Reset);
        }
        if name == "PermissionRequest" {
            return self.permission_request(&inst, tool.unwrap_or_default(), &ev).await;
        }
        if name == "UserPromptSubmit" {
            self.checkpoint_turn(id, ev["prompt"].as_str().unwrap_or_default(), true).await;
        }
        // 助理的大脑（assistant.rs）：每一轮带上环境、约定、在干的活；用工具先过闸门（跑腿也过）
        if crate::assistant::is_gated(&self.store, id) {
            if name == "UserPromptSubmit" && crate::assistant::is_brain(&self.store, id) {
                crate::assistant::words(&self.store, Some(id)).note_said(ev["prompt"].as_str().unwrap_or_default());
                let mut ctx = self.assistant_context(id);
                if let Some(doc_ctx) = self.doc_turn_context(id) {
                    ctx.push_str("\n\n");
                    ctx.push_str(&doc_ctx);
                }
                return json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": ctx } }).to_string();
            }
            if name == "PreToolUse" {
                match self.assistant_gate(id, tool.as_deref().unwrap_or(""), &ev["tool_input"]) {
                    crate::assistant::Verdict::Allow => return pre_tool_use("allow", "Allowed by Looklook."),
                    crate::assistant::Verdict::Deny(why) => return pre_tool_use("deny", &why),
                    crate::assistant::Verdict::Ask => return pre_tool_use("ask", "Looklook asks the user to confirm this."),
                    crate::assistant::Verdict::Pass => {}
                }
            }
        }
        if name == "UserPromptSubmit" {
            if let Some(doc_ctx) = self.doc_turn_context(id) {
                return json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": doc_ctx } }).to_string();
            }
        }
        if name == "PreToolUse" && tool.as_deref() == Some("Bash") {
            let cmd = ev["tool_input"]["command"].as_str().unwrap_or_default();
            // 命令规则：命中就拒绝，告诉 AI 换做法，不问人（全权模式下也生效）
            if let Some(hit) = crate::guard::check(&crate::guard::load(&self.store), cmd) {
                return pre_tool_use("deny", &hit.deny_message());
            }
        }
        String::new()
    }

    /// 这个会话刚当上助理的大脑（建好会话以后才记进 `assistant.brains`）
    pub fn mark_brain(&self, id: &str) {
        let inst = self.inst(id);
        inst.brain.store(true, Ordering::Relaxed);
        let st = lock(&inst.st);
        Self::emit_status(&inst, &st);
    }

    /// 大脑每一轮带上的话（按这个大脑所属的记忆空间与当前说话人组装）
    pub(super) fn assistant_context(&self, id: &str) -> String {
        let settings = crate::assistant::settings(&self.store);
        let space = crate::assistant::brain_space(&self.store, id);
        let speaker = crate::assistant::brain_speaker(&self.store, id);
        let (errands, doing): (Vec<_>, Vec<_>) = self.assistant_doing().into_iter().partition(|d| crate::assistant::is_errand(&self.store, &d.session));
        let mut s = crate::assistant::turn_context_in(&self.paths, &space, speaker.as_ref(), settings.mode, &doing, &errands, &crate::assistant::waits_in(&self.store, Some(id)));
        if let Some(defaults) = crate::assistant::dispatch_defaults_context(&settings) {
            let at = s.rfind("</looklook-context>").unwrap_or(s.len());
            s.insert_str(at, &defaults);
        }
        if let Some(queued) = crate::assistant::queue_context(&self.store) {
            let at = s.rfind("</looklook-context>").unwrap_or(s.len());
            s.insert_str(at, &queued);
        }
        let words = crate::assistant::words(&self.store, Some(id));
        if words.user_turn() {
            if let Some(said) = words.said() {
                if let Some(recalled) = crate::assistant_memory::recall_for_turn_in(&self.paths, &space, &said.text, 2400) {
                    let at = s.rfind("</looklook-context>").unwrap_or(s.len());
                    s.insert_str(at, &recalled);
                }
            }
        }
        if let Some(news) = crate::assistant::memory_news_for(&self.store, &self.paths, id) {
            // 放进 <looklook-context> 里面
            let at = s.rfind("</looklook-context>").unwrap_or(s.len());
            s.insert_str(at, &news);
        }
        // now.md：现在在干什么（给用户看、导出带上；大脑每轮已经在上下文里拿到了）
        if let Ok(Some(reply)) = crate::assistant::replies::load(&self.store, id) {
            // 每个引擎已有独立上下文入口。原话不会写入主聊天或导出的 now.md。
            let at = s.rfind("</looklook-context>").unwrap_or(s.len());
            s.insert_str(at, &reply.context());
        } else if words.reply().is_none() {
            crate::assistant_memory::write_now_in(&self.paths, &space, &s);
        }
        s
    }

    /// 大脑、跑腿现在按哪种模式（群里提问只读）
    pub(super) fn assistant_mode(&self, id: &str) -> crate::assistant::Mode {
        if crate::assistant::is_ask(&self.store, id) { crate::assistant::Mode::ReadOnly } else { crate::assistant::settings(&self.store).mode }
    }

    /// 助理换了模式：对话模式 Claude Code 的大脑带的系统沙箱（只读时才有）和现在要的不一样了，就重起（接着同一段对话）。
    /// 在跑的等这一轮做完（最多半小时）；闸门本来就按现在的模式判，这里只换沙箱
    pub fn assistant_mode_changed(self: &Arc<Self>, brain: &str) {
        let (me, id) = (self.clone(), brain.to_string());
        tokio::spawn(async move {
            let until = Instant::now() + Duration::from_secs(1800);
            loop {
                let stale = {
                    let inst = me.inst(&id);
                    let st = lock(&inst.st);
                    let want = crate::assistant::claude_sandbox(&me.paths, me.assistant_mode(&id)).is_some();
                    st.sdk.proc.as_ref().is_some_and(|p| p.alive()) && st.sdk.sandboxed != want
                };
                if !stale {
                    return;
                }
                if !me.busy(&id) {
                    tracing::info!(id, "助理换了模式，重起大脑换系统沙箱");
                    if let Err(e) = me.restart(&id).await {
                        tracing::warn!(id, error = ?e, "助理换模式后没能重起大脑");
                    }
                    return;
                }
                if Instant::now() > until {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    /// 大脑的系统沙箱现在怎么样（助理页显示）：Claude Code 对话模式的才有；没在跑时 None
    pub async fn sandbox_status(&self, id: &str) -> Option<Value> {
        if self.require(id).is_err() || self.inst(id).agent.launch() != "claude" || !self.is_sdk(id) {
            return None;
        }
        self.sdk_sandbox(id).await
    }

    /// 大脑要用工具：按助理的权限模式过闸门（Claude Code 的 PreToolUse、Codex 的审批请求都走这里）
    pub(super) fn assistant_gate(&self, id: &str, tool: &str, input: &Value) -> crate::assistant::Verdict {
        // 群里提问：只读工作目录和附件，别的都拒绝，从不问用户
        if crate::assistant::is_ask(&self.store, id) {
            let Some(row) = self.store.instance(id).ok().flatten() else { return crate::assistant::Verdict::Deny(crate::assistant::DENY_PREFIX.into()) };
            let mut roots = vec![std::path::PathBuf::from(&row.workdir), self.paths.attach_dir(id)];
            roots.extend(crate::assistant::asks(&self.store).get(id).map(|a| a.roots.iter().map(std::path::PathBuf::from).collect::<Vec<_>>()).unwrap_or_default());
            return crate::assistant::ask_gate(&roots, tool, input);
        }
        let busy = |p: &std::path::Path| self.project_busy(p, id);
        let settings = crate::assistant::settings(&self.store);
        let mode = self.assistant_mode(id);
        let engine = input["engine"]
            .as_str()
            .filter(|e| !e.is_empty())
            .map(String::from)
            .or_else(|| input["session"].as_str().and_then(|sid| self.store.instance(sid.trim()).ok().flatten().map(|r| r.launch)));
        let space = crate::assistant::brain_space(&self.store, id);
        crate::assistant::gate_in(&self.paths, &space, mode, crate::assistant::start_ceiling(&settings, engine.as_deref()), &crate::guard::load(&self.store), tool, input, &busy)
    }

    /// 助理盯着的会话现在怎么样了（每一轮告诉大脑）
    fn assistant_doing(&self) -> Vec<crate::assistant::Doing> {
        let now = crate::util::system_ms();
        crate::assistant::watches(&self.store)
            .into_iter()
            // 做完很久的不再每轮都带（活动面板里还有）
            .filter(|(_, w)| w.done_at == 0 || now - w.done_at < crate::assistant::DONE_LIST_MS)
            .map(|(sid, _)| sid)
            .filter_map(|sid| {
                let row = self.store.instance(&sid).ok().flatten()?;
                let b = self.brief(&sid).unwrap_or_default();
                let state = crate::assistant::doing_state(&b, crate::util::system_ms());
                Some(crate::assistant::Doing { session: sid, title: if row.name.is_empty() { b["title"].as_str().map(String::from).unwrap_or_default() } else { row.name }, project: row.workdir, state })
            })
            .collect()
    }

    /// 这个路径所在的项目里，有没有别的会话（`except` 以外）正在干活
    pub fn project_busy(&self, path: &std::path::Path, except: &str) -> bool {
        self.busy_session(path, except).is_some()
    }

    /// 同上，返回正在干活的那个会话
    pub fn busy_session(&self, path: &std::path::Path, except: &str) -> Option<String> {
        // 杂事目录不是一个项目：里面各干各的，不互相排队
        if path.starts_with(crate::assistant::scratch(&self.paths)) {
            return None;
        }
        let root = crate::assistant::project_root(path);
        self.store.instances().unwrap_or_default().into_iter().find_map(|r| {
            if r.id == except || crate::assistant::is_hidden(&self.store, &r.id) {
                return None;
            }
            let dir = std::path::Path::new(&r.workdir);
            // 同一个项目，或者一个在另一个里面（父目录、子仓库）
            if crate::assistant::project_root(dir) != root && !path.starts_with(dir) && !dir.starts_with(path) {
                return None;
            }
            let b = self.brief(&r.id)?;
            matches!(b["board"].as_str(), Some("working" | "attn")).then_some(r.id)
        })
    }

    /// 上下文用了多少（会话清单里给助理看）
    pub fn context(&self, id: &str) -> Option<Value> {
        let inst = lock(&self.insts).get(id).cloned()?;
        let st = lock(&inst.st);
        serde_json::to_value(&st.context).ok().filter(|v| !v.is_null())
    }

    /// hook 带来的会话和 transcript 路径（`/clear`、`/resume` 会换）。换了返回 true。
    fn rebind(&self, inst: &Inst, st: &mut State, ev: &Value, event: &str) -> bool {
        let id = inst.id.as_str();
        let (Some(sid), Some(path)) = (ev["session_id"].as_str(), ev["transcript_path"].as_str()) else { return false };
        if st.binding.is_some() && !inst.agent.rebinds_on(event) {
            return false;
        }
        let path = PathBuf::from(path);
        if !inst.agent.valid_transcript(&path) {
            tracing::warn!(path = %path.display(), "hook 带来的 transcript 路径不对，忽略");
            return false;
        }
        let b = Binding { session_id: sid.to_string(), transcript_path: path };
        if st.binding.as_ref() == Some(&b) {
            return false;
        }
        let _ = self.store.set(&binding_key(id), &b);
        if self.is_sdk(id) {
            crate::history::mark_own(&self.store, sid);
            if inst.agent.launch() == "claude" {
                let p = crate::claude_profiles::for_instance(&self.store, id);
                crate::usage_stats::note_conv(&self.store, sid, &format!("claude:{}", p.id));
            }
        }
        // 换了一段对话（/clear、/resume）：看板上的标题跟着换
        if st.binding.is_some() {
            st.board.title = None;
            st.board.first_prompt = None;
            st.board_dirty = true;
        }
        st.binding = Some(b);
        st.version = None;
        true
    }

    fn drop_pending(st: &mut State) {
        if let Some(mut p) = st.pending.take() {
            p.resolve(String::new());
        }
    }

    /// 挂起审批，等界面回答。TUI 那边同时也能回答：答完会有 PostToolUse 等事件把这里放掉。
    async fn permission_request(&self, inst: &Arc<Inst>, tool: String, ev: &Value) -> String {
        let kind = inst.agent.pending_kind(&tool);
        // 全部权限模式下：Claude Code 自己的内置熔断（如写工作区外路径、heredoc、dangerousRemoval）仍可能触发 PermissionRequest hook；
        // 先兜底复核安全网拒绝规则，未命中则直接放行（提问和计划确认照常给人答）
        if inst.agent.launch() == "claude" && kind == "permission" && self.claude_bypass_mode(inst) {
            if tool == "Bash" {
                let cmd = ev["tool_input"]["command"].as_str().unwrap_or_default();
                if let Some(hit) = crate::guard::check(&crate::guard::load(&self.store), cmd) {
                    tracing::info!(id = %inst.id, rule = %hit.rule, "全部权限模式：命中安全网拒绝规则，拦截 PermissionRequest");
                    return json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "deny", "message": hit.deny_message() } } }).to_string();
                }
            }
            tracing::info!(id = %inst.id, tool = %tool, "全部权限模式：自动放行 Claude Code PermissionRequest");
            return json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } }).to_string();
        }
        let (tx, rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut st = lock(&inst.st);
            Self::drop_pending(&mut st);
            st.pending = Some(Pending { id, at: Instant::now(), tool, kind, input: ev["tool_input"].clone(), suggestions: ev["permission_suggestions"].clone(), tx: Some(tx) });
            Self::enter(&mut st, Phase::Approval);
            st.phase = Phase::Approval;
            st.reason = None;
            Self::emit_status(inst, &st);
        }
        let out = tokio::time::timeout(PERMISSION_WAIT, rx).await.ok().and_then(|r| r.ok()).unwrap_or_default();
        let mut st = lock(&inst.st);
        if st.pending.as_ref().is_some_and(|p| p.id == id) {
            // 超时：TUI 的确认框还在等，要到终端里回答
            st.pending = None;
            Self::set_phase(inst, &mut st, Phase::Tui, None);
        }
        out
    }

    /// 设置会话在文档三栏里当前打开的文档（每轮发给 AI 的上下文用）
    pub fn set_active_doc(&self, id: &str, path: Option<String>, readonly: bool) {
        let inst = self.inst(id);
        let mut st = lock(&inst.st);
        st.active_doc = path.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        st.doc_readonly = readonly;
    }

    /// 文档视图每一轮附给 AI 的上下文（Claude / Codex / agy 共用）
    pub(super) fn doc_turn_context(&self, id: &str) -> Option<String> {
        let inst = lock(&self.insts).get(id).cloned()?;
        let st = lock(&inst.st);
        let doc = st.active_doc.as_deref()?.trim();
        if doc.is_empty() {
            return None;
        }
        let ro = if st.doc_readonly { "\n注意：当前用户是只读协作者，请只回答问题，不要修改文档文件。" } else { "" };
        Some(format!("<looklook-context>\n用户正在查看文档 `{doc}`。{ro}\n</looklook-context>"))
    }

    /// 每轮开始拍检查点（docs/PLAN_2026-10-27.md §3.3）。文档模式项目改走自动提交（开跑前先确保已有初始基线），不拍代码检查点。
    /// `wait`：最多等 2 秒（hook 要尽快答复，AI 改文件之前拍好），没拍完就在后台接着拍
    pub(super) async fn checkpoint_turn(&self, id: &str, prompt: &str, wait: bool) {
        let Some(row) = self.store.instance(id).ok().flatten() else { return };
        let (store, instances, id, prompt) = (self.store.clone(), self.instances.clone(), id.to_string(), prompt.to_string());
        let h = tokio::task::spawn_blocking(move || {
            let workdir = Path::new(&row.workdir);
            if crate::docs_git::is_doc_mode(&store, workdir) {
                let member_id = instances.created_by(&id).unwrap_or_else(|| crate::members::OWNER.to_string());
                if let Err(e) = crate::docs_git::ensure_initialized_before_turn(&store, workdir, &member_id) {
                    tracing::debug!(error = ?e, "初始化文档仓库基线失败");
                }
                return;
            }
            if !crate::guard::load(&store).checkpoints {
                return;
            }
            if let Err(e) = crate::checkpoint::take(&store, &id, workdir, &prompt, false) {
                tracing::debug!(error = ?e, "没拍上检查点");
            }
        });
        if wait {
            let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
        }
    }

    // ---------------- 界面：快照、事件、历史 ----------------

    /// 跟读 transcript，把变化推给界面。
    async fn poll(&self, inst: &Inst) {
        self.poll_inner(inst, true).await;
    }

    async fn poll_inner(&self, inst: &Inst, emit_on_fresh: bool) {
        let path = lock(&inst.st).binding.as_ref().map(|b| b.transcript_path.clone());
        let Some(path) = path else { return };
        let mut tr = inst.tr.lock().await;
        let fresh = tr.as_ref().is_none_or(|t| t.get().path() != path);
        if fresh {
            *tr = Some(Reader::open(inst.agent, path));
        }
        let t = tr.as_mut().expect("transcript").get_mut();
        let change = tokio::task::block_in_place(|| t.poll());
        let is_reply = inst.brain.load(Ordering::Relaxed) && crate::assistant::replies::load(&self.store, &inst.id).ok().flatten().is_some();
        if is_reply {
            // Update the read projection while this reader is locked, preserving update order.
            let update = match &change {
                Ok(Change::Upsert { start, items }) if *start == 0 || crate::assistant::replies::feed_indexed(&self.store, &inst.id) =>
                    crate::assistant::replies::project_update(&self.store, &inst.id, *start, items, false),
                Ok(Change::Upsert { .. } | Change::Reset) => crate::assistant::replies::project_update(&self.store, &inst.id, 0, &t.items(0, t.len()), false),
                _ => Ok(()),
            };
            if let Err(e) = update { tracing::warn!(error=?e, "更新助理引用消息失败"); }
        }
        let (version, stats) = (t.version(), t.stats());
        // 标题、实际用的模型、上下文占用：只有 Claude Code 的 transcript 有
        let claude = tr.as_ref().and_then(Reader::claude);
        let title = claude.and_then(|t| t.title.clone());
        let queued = claude.map(|t| t.queued.clone()).unwrap_or_default();
        let (model, model_msg) = claude.map(|t| (t.model.clone(), t.model_msg.clone())).unwrap_or_default();
        let context = claude.and_then(|t| t.usage.as_ref()).map(|u| ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter().map(|k| u[*k].as_u64().unwrap_or(0)).sum::<u64>());
        let is_claude = claude.is_some();
        drop(tr);
        {
            let mut st = lock(&inst.st);
            // 别的工具（Codex）的标题、模型、上下文由 app-server 给，这里只更新版本
            let (title, model_msg, context) = if is_claude { (title, model_msg, context) } else { (st.title.clone(), st.model_msg.clone(), st.context) };
            let version = if is_claude { version } else { version.or(st.version.clone()) };
            if st.version != version || st.title != title || st.model_msg != model_msg || st.context != context || st.queued != queued {
                st.version = version;
                st.queued = queued;
                st.title = title;
                if model_msg.is_some() {
                    st.actual_model = model;
                }
                st.model_msg = model_msg;
                st.context = context;
                Self::emit_status(inst, &st);
            }
            st.stats = stats;
            if matches!(change, Ok(Change::Upsert { .. })) {
                st.active_at = crate::util::system_ms();
            }
        }
        match change {
            Ok(Change::Upsert { start, items }) if emit_on_fresh || !fresh => {
                // Codex 的插话：记录里先读到了（app-server 的通知还没到），一起从“排队中”拿掉，免得两边同时显示
                {
                    let mut st = lock(&inst.st);
                    let before = st.codex.steered.len();
                    for it in &items {
                        if let transcript::Body::User { text, mid: true, .. } = &it.body {
                            if let Some(at) = st.codex.steered.iter().position(|q| q == text) {
                                st.codex.steered.remove(at);
                            }
                        }
                    }
                    if st.codex.steered.len() != before {
                        Self::emit_status(inst, &st);
                    }
                }
                if fresh && is_reply && items.len() > 32 {
                    let skip = items.len() - 32;
                    let _ = inst.tx.send(Event::Items { start: start + skip, items: items.into_iter().skip(skip).collect() });
                } else {
                    let _ = inst.tx.send(Event::Items { start, items });
                }
            }
            // 另一份快照可能先于 watch 读走 AGY 新会话的首批变更。
            // 已订阅的窗口还停在空草稿，通知它们按现有上限重取，而不是推整段历史。
            Ok(Change::Upsert { .. }) if fresh && !emit_on_fresh && inst.agent.launch() == "agy" && inst.viewers.load(Ordering::SeqCst) > 0 => {
                let _ = inst.tx.send(Event::Reset);
            }
            Ok(Change::Reset) => {
                let _ = inst.tx.send(Event::Reset);
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(error = %e, "读取 transcript 失败"),
        }
    }

    /// Queue a one-time local backfill for replies written before the feed existed.
    /// Never start Claude/Codex workers just to read dormant reply transcripts.
    pub(crate) fn backfill_reply_feed(self: &Arc<Self>, parent: &str) {
        static WORK: std::sync::LazyLock<tokio::sync::Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);
        let Ok(mut done) = WORK.try_lock() else { return };
        if !done.insert(parent.to_string()) { return; }
        let parent = parent.to_owned();
        let chat = Arc::clone(self);
        // Only one local reader backfill can run at a time, independent of HTTP polling.
        tokio::spawn(async move {
            let _done = done;
            if let Ok(links) = crate::assistant::replies::links(&chat.store, &parent) {
                for link in links.into_iter().rev() {
                    if crate::assistant::replies::feed_indexed(&chat.store, &link.id) { continue; }
                    let Some(bound) = binding(&chat.store, &link.id) else { continue };
                    let live = lock(&chat.insts).get(&link.id).cloned();
                    if let Some(inst) = live {
                        chat.poll_inner(&inst, false).await;
                        let tr = inst.tr.lock().await;
                        if let Some(t) = tr.as_ref().map(Reader::get).filter(|t| t.len() > 0) {
                            let _ = crate::assistant::replies::project_update(&chat.store, &link.id, 0, &t.items(0, t.len()), true);
                        }
                    } else if let Some(agent) = chat.store.instance(&link.id).ok().flatten().and_then(|row| agent::for_launch(&row.launch)) {
                        let result = tokio::task::block_in_place(|| {
                            let items = if agent.launch() == "agy" {
                                let Some(items) = agy_log::projection_items(&bound.session_id) else { return Ok(()) };
                                items
                            } else {
                                if !bound.transcript_path.is_file() { return Ok(()); }
                                let mut reader = Reader::open(agent, bound.transcript_path);
                                reader.get_mut().poll()?;
                                let t = reader.get();
                                t.items(0, t.len())
                            };
                            crate::assistant::replies::project_update(&chat.store, &link.id, 0, &items, true)
                        });
                        if let Err(e) = result { tracing::debug!(error=?e, "回填助理引用消息失败"); }
                    }
                    tokio::task::yield_now().await;
                }
            }
        });
    }

    /// 对话的快照：状态和最后 [`SNAPSHOT_ITEMS`] 条。
    pub async fn snapshot(self: &Arc<Self>, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        inst.sdk.store(self.is_sdk(id), Ordering::Relaxed);
        // 没在跑的（还没起过、空闲太久结束了）在后台起：
        // 起 claude 要等它 initialize（几百毫秒到几秒），不能让打开对话页等着——内容从 transcript 读，起好了状态自己推过去
        let alive = lock(&inst.st).sdk.proc.as_ref().is_some_and(|p| p.alive());
        if inst.sdk.load(Ordering::Relaxed) && !alive {
            let (me, id, inst) = (self.clone(), id.to_string(), inst.clone());
            tokio::spawn(async move {
                if let Err(e) = me.sdk_attach(&id).await {
                    let mut st = lock(&inst.st);
                    st.error = Some(e.params.get("detail").and_then(Value::as_str).map(String::from).unwrap_or_else(|| e.code.to_string()).chars().take(500).collect());
                    Self::set_phase(&inst, &mut st, Phase::Detached, Some("claude_sdk"));
                }
            });
        }
        if inst.agent.launch() == "codex" {
            // 有记录文件，或 app-server 还没起（generation == 0）：放到后台，不让打开对话页等着
            let has_file = lock(&inst.st).binding.as_ref().is_some_and(|b| b.transcript_path.is_file());
            let cold = self.codex_instance_hub(id).generation.load(Ordering::SeqCst) == 0;
            if has_file || cold {
                let (me, id, inst) = (self.clone(), id.to_string(), inst.clone());
                tokio::spawn(async move {
                    if let Err(e) = me.codex_attach(&id).await {
                        Self::codex_attach_failed(&inst, e);
                    }
                });
            } else if let Err(e) = self.codex_attach(id).await {
                Self::codex_attach_failed(&inst, e);
            }
        }
        if inst.agent.launch() == "agy" {
            self.agy_snapshot_attach(id).await;
        }
        self.poll_inner(&inst, false).await;
        let limit = if crate::assistant::replies::load(&self.store, id).ok().flatten().is_some() { 32 } else { SNAPSHOT_ITEMS };
        let tr = inst.tr.lock().await;
        let (total, items) = match tr.as_ref().map(Reader::get) {
            Some(t) => (t.len(), t.items(t.len().saturating_sub(limit), t.len())),
            None => (0, vec![]),
        };
        drop(tr);
        let status = Self::status_of(&inst, &lock(&inst.st));
        Ok(json!({ "status": status, "total": total, "start": total - items.len(), "items": items }))
    }

    /// 接不上 Codex 的 app-server：按原因在界面上说明
    fn codex_attach_failed(inst: &Inst, e: LocalError) {
        let mut st = lock(&inst.st);
        if e.code == "CODEX_RESUME_FAILED" {
            // app-server 好好的，只是这段会话接不上：界面上让用户新开或者换一段
            st.error = e.params.get("detail").and_then(Value::as_str).map(|d| d.chars().take(500).collect());
            Self::set_phase(inst, &mut st, Phase::Detached, Some("resume_failed"));
        } else {
            st.error = Some(format!("{:?}", e).chars().take(500).collect());
            Self::set_phase(inst, &mut st, Phase::Detached, Some("app_server"));
        }
    }

    /// 往上翻：`before` 之前的 `limit` 条。
    pub async fn history(&self, id: &str, before: usize, limit: usize) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let tr = inst.tr.lock().await;
        let Some(t) = tr.as_ref().map(Reader::get) else { return Ok(json!({ "start": 0, "items": [] })) };
        let before = before.min(t.len());
        let start = before.saturating_sub(limit.clamp(1, 500));
        Ok(json!({ "start": start, "items": t.items(start, before) }))
    }

    /// 某条记录不截断的原始内容。
    pub async fn item(&self, id: &str, key: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let tr = inst.tr.lock().await;
        let t = tr.as_ref().ok_or_else(LocalError::not_found)?.get();
        tokio::task::block_in_place(|| t.full_item(key)).ok_or_else(LocalError::not_found)
    }

    /// 用户消息 `key` 里的第 `n` 张图片：类型和内容。Claude Code 的图片直接存在 transcript 里，Codex 的在 rollout 里
    pub async fn user_image(&self, id: &str, key: &str, n: usize) -> Result<(&'static str, Vec<u8>), LocalError> {
        self.require(id)?;
        if self.is_agy(id) {
            let inst = self.inst(id);
            let session = lock(&inst.st).binding.as_ref().map(|b| b.session_id.clone()).ok_or_else(LocalError::not_found)?;
            return agy_log::user_image(&session, key, n).ok_or_else(LocalError::not_found);
        }
        if self.is_codex(id) {
            let inst = self.inst(id);
            let path = {
                let tr = inst.tr.lock().await;
                tr.as_ref().map(|r| r.get().path().to_path_buf()).ok_or_else(LocalError::not_found)?
            };
            let key = key.to_string();
            return tokio::task::block_in_place(|| codex_rollout::user_image(&path, &key, n)).ok_or_else(LocalError::not_found);
        }
        let rec = self.item(id, key).await?;
        transcript::user_image(&rec, n).ok_or_else(LocalError::not_found)
    }

    /// 打开一个对话视图：订阅事件，没在跟读就开始跟读和抓屏。
    pub fn subscribe(self: &Arc<Self>, id: &str) -> Result<(broadcast::Receiver<Event>, Viewer), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let rx = inst.tx.subscribe();
        inst.viewers.fetch_add(1, Ordering::SeqCst);
        if !inst.watching.swap(true, Ordering::SeqCst) {
            tokio::spawn(self.clone().watch(inst.clone()));
        }
        Ok((rx, Viewer { inst, _terminal: crate::updater::TerminalGuard::new() }))
    }

    /// 有人看着的时候：每 300 毫秒跟读 transcript，每 0.9 秒看一眼屏幕。
    async fn watch(self: Arc<Self>, inst: Arc<Inst>) {
        let mut tick = 0u32;
        loop {
            while inst.viewers.load(Ordering::SeqCst) > 0 {
                if tick.is_multiple_of(10) && inst.agent.launch() == "agy" {
                    self.agy_keep(&inst.id).await;
                }
                self.poll(&inst).await;
                // Codex、agy 的状态来自它们的后台服务，不用看屏幕
                if tick.is_multiple_of(3) && !matches!(inst.agent.launch(), "codex" | "agy") && !inst.sdk.load(Ordering::Relaxed) {
                    self.check_screen(&inst, true).await;
                    if lock(&inst.st).dialog.as_ref().is_some_and(screen::Dialog::is_limit) {
                        self.guard_limit(&inst);
                    }
                }
                tick = tick.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            inst.watching.store(false, Ordering::SeqCst);
            // 刚好在退出时又有人打开：接着看
            if inst.viewers.load(Ordering::SeqCst) == 0 || inst.watching.swap(true, Ordering::SeqCst) {
                break;
            }
        }
    }

    /// 抓屏纠正状态：hooks 覆盖不到信任对话框、选择器、Esc 中断，也看不出 claude 退出了（docs/CLAUDE_UI.md §4.3）。
    /// `adopt`：可以把没带 hooks 的 Claude 接到对话模式（要重启 claude，只在有人看着时做）
    async fn check_screen(&self, inst: &Inst, adopt_ok: bool) {
        let Ok(info) = self.instances.termd.get_pane_checked(&inst.id).await else {
            lock(&inst.st).input_candidate = InputEvidence::default();
            return;
        };
        let pane = info.filter(|p| p.alive).map(|p| crate::instances::Pane {
            pid: p.pid, cwd: p.cwd.unwrap_or_default(), command: p.fg_process.unwrap_or_default(),
        });
        let running = pane.as_ref().and_then(|p| agent_state(inst.agent, p));
        let capture = match running {
            Some(_) => self.instances.screen(&inst.id).await,
            None => None,
        };
        // 在运行、但不是带着看看的 hooks 启动的（开启对话界面之前就开着的、在终端里手动开的）
        let unhooked = running == Some(Some(false));
        let screen = capture.as_deref().map(|c| inst.agent.classify(c));
        let mut st = lock(&inst.st);
        if (running.is_some() && capture.is_none()) || st.hold.is_some_and(|h| h > Instant::now()) {
            st.input_candidate = InputEvidence::default();
            return;
        }
        let quiet = st.last_hook.is_none_or(|t| t.elapsed() >= QUIET);
        // A redraw may expose the prompt for a single sample. A different hook
        // or approval invalidates evidence gathered for an earlier turn.
        let phase = st.phase;
        let pending = st.pending.as_ref().map(|p| p.id);
        let candidate = match &screen {
            Some(Screen::Input { busy: false, .. }) if phase == Phase::Running
                && capture.as_deref().is_some_and(|c| inst.agent.live(c).text.is_some()) => None,
            Some(Screen::Input { busy, .. }) if quiet => Some(*busy),
            _ => None,
        };
        let stable_input = st.input_candidate.observe(phase, pending, candidate);
        let mut adopt = false;
        match (&pane, screen) {
            (None, _) => {
                st.claude_since = None;
                st.drawn = false;
                (st.other_since, st.other) = (None, false);
                Self::set_phase(inst, &mut st, Phase::Detached, Some("no_session"));
            }
            (Some(_), None) => {
                // 面板里是 shell：claude 没在运行
                st.claude_since = None;
                st.drawn = false;
                (st.other_since, st.other) = (None, false);
                st.agents.clear();
                st.background.clear();
                Self::drop_pending(&mut st);
                Self::set_phase(inst, &mut st, Phase::Detached, Some("not_running"));
            }
            (Some(_), Some(scr)) => {
                let since = *st.claude_since.get_or_insert_with(Instant::now);
                let attached = !unhooked && (st.binding.is_some() || since.elapsed() < ATTACH_GRACE || inst.agent.session_starts_on_prompt());
                let pending_age = st.pending.as_ref().map(|p| p.at.elapsed());
                // 先认出对话框，切到 Tui 时和状态一起推给界面（界面看到能直接回答的对话框就不跳到终端）
                let previous_dialog = (st.phase == Phase::Tui).then(|| st.dialog.clone());
                if scr == Screen::Modal {
                    st.dialog = capture.as_deref().and_then(|c| inst.agent.dialog(c));
                }
                st.drawn |= matches!(scr, Screen::Input { .. });
                let starting = !st.drawn && since.elapsed() < STARTUP_WAIT;
                // 读不出来的界面：前后两次抓到的一模一样才算（画到一半的帧前后不一样），一直开着才在界面上提示。
                // 认不出来不等于要用户处理（Claude Code 改版、新加的面板都会这样），所以不切到“在等你选择”
                let odd = scr == Screen::Modal && st.dialog.is_none() && st.phase != Phase::Tui && !starting;
                let shown = odd.then(|| capture.as_deref().unwrap_or("").lines().map(|l| screen::strip(l).0).collect::<Vec<_>>().join("\n"));
                let stable = shown.is_some() && st.odd_screen == shown;
                st.odd_screen = shown;
                if !odd {
                    st.other_since = None;
                } else if stable {
                    st.other_since.get_or_insert_with(Instant::now);
                }
                let other = st.other_since.is_some_and(|t| t.elapsed() >= OTHER_HINT);
                if other != st.other {
                    st.other = other;
                    if other {
                        // 记下屏幕（最后 20 行），以后据此认出它或排查误判
                        let lines: Vec<&str> = st.odd_screen.as_deref().unwrap_or("").lines().filter(|l| !l.trim().is_empty()).collect();
                        let tail = lines[lines.len().saturating_sub(20)..].join("\n");
                        tracing::info!(id = %inst.id, since_ms = since.elapsed().as_millis() as u64, "认不出来的 Claude Code 界面，提示“终端里开着别的界面”\n{tail}");
                    }
                    Self::emit_status(inst, &st);
                }
                match (st.phase, scr) {
                    // 确认框已经不在了（在终端里按了 Esc 或选了“否”：这两种都没有 hook）。
                    // Codex 要等 hook 答复之后才在 TUI 上弹确认框，挂起时屏幕上本来就是输入框，不能据此放掉
                    (Phase::Approval, Screen::Input { busy, .. }) if stable_input && pending_age.is_some_and(|a| a >= QUIET) && inst.agent.tui_asks_while_hook_waits() => {
                        Self::drop_pending(&mut st);
                        Self::set_phase(inst, &mut st, if busy { Phase::Running } else { Phase::Idle }, None);
                    }
                    (Phase::Approval, _) => {}
                    (_, Screen::Modal) if st.phase == Phase::Tui => {}
                    (Phase::Running, Screen::Modal) if !quiet => {}
                    // 读得出选项的选择框：界面上弹出来让用户选
                    (_, Screen::Modal) if st.dialog.is_some() => Self::set_phase(inst, &mut st, Phase::Tui, None),
                    // 读不出来的：状态不动，上面只提示
                    (_, Screen::Modal) => {}
                    (_, Screen::Input { busy, ref text }) if !attached => {
                        Self::set_phase(inst, &mut st, Phase::Detached, Some("not_attached"));
                        // 以前的 Claude（不是带着看看的 hooks 启动的）空闲着：接着同一段对话转到对话模式
                        adopt = unhooked && !busy && text.trim().is_empty() && inst.agent.launch() == "claude";
                    }
                    // 压缩中（最多算 10 分钟，防止丢了 PostCompact 一直卡着）
                    (Phase::Running, Screen::Input { .. }) if st.compacting.is_some_and(|t| t.elapsed() < COMPACT_MAX) => {}
                    // 运行中没有 hook 就变回输入框：Esc 中断了（Claude Code 中断没有 hook）。
                    // 正在输出回复时屏幕上没有状态行（回复直接贴着输入框），窄窗口里状态栏的“esc to interrupt”又被截掉，
                    // 看着像空闲：输入框上面还挂着正在输出的回复（中断、做完时上面是 `⎿ Interrupted`、`✻ … for 9s`）就不算
                    (Phase::Running, Screen::Input { busy, .. }) if stable_input && !busy => {
                        st.end_hint.get_or_insert(board::Outcome::Interrupted);
                        Self::set_phase(inst, &mut st, Phase::Idle, None)
                    }
                    (Phase::Running, Screen::Input { .. }) => {}
                    (_, Screen::Input { busy, .. }) => Self::set_phase(inst, &mut st, if busy { Phase::Running } else { Phase::Idle }, None),
                }
                if st.phase == Phase::Tui && previous_dialog.is_some_and(|old| old != st.dialog) {
                    Self::emit_status(inst, &st);
                }
                // 状态栏：权限模式、思考强度（hook 要等下一个事件才带）、后台任务个数（只有屏幕上有，只认 Claude Code 的状态栏）
                if let Some(f) = capture.as_deref().filter(|_| inst.agent.launch() == "claude").and_then(screen::footer) {
                    let effort = f.effort.or_else(|| st.effort.clone());
                    if st.mode != f.mode || st.effort != effort || st.background != f.background {
                        st.mode = f.mode;
                        st.effort = effort;
                        st.background = f.background;
                        Self::emit_status(inst, &st);
                    }
                    // 空闲时还在跑的子代理都在后台，状态栏上会有个数；hook 记着在跑、状态栏上却没有：
                    // SubagentStop 丢了（额度用完、claude 出错时不会发），按状态栏的个数来
                    if Self::reconcile_idle_agents(&mut st) {
                        Self::emit_status(inst, &st);
                    }
                }
                // 额度用完、正在等重置后自动继续（只有 Claude Code 有）
                let wait = capture.as_deref().filter(|_| inst.agent.launch() == "claude").and_then(screen::limit_wait);
                if st.limit_wait != wait {
                    st.limit_wait = wait;
                    Self::emit_status(inst, &st);
                }
                // 空闲时输入框里的推荐回复：界面上显示成一点就能用的建议（只认 Claude Code 的输入框）
                let sug = capture.as_deref().filter(|_| st.phase == Phase::Idle && inst.agent.launch() == "claude").and_then(screen::suggestion);
                if st.suggestion != sug {
                    st.suggestion = sug;
                    Self::emit_status(inst, &st);
                }
                // 运行中：把屏幕上正在输出的内容推给界面（transcript 要等整段写完才有）
                if st.phase == Phase::Running {
                    let mut live = capture.as_deref().map(|c| inst.agent.live(c)).unwrap_or_default();
                    if st.compacting.is_some() && live.activity.is_none() {
                        live.activity = Some("compacting".into());
                    }
                    if live != st.live {
                        st.live = live;
                        Self::emit_status(inst, &st);
                    }
                }
            }
        }
        drop(st);
        if adopt && adopt_ok {
            if let Some(me) = self.me.upgrade() {
                me.claude_adopt_later(&inst.id);
            }
        }
    }

    /// 会话列表的角标和任务看板（docs/TASK_BOARD.md §4.4）。没收到过这个终端的 hook 时为 None。
    pub fn brief(&self, id: &str) -> Option<Value> {
        let inst = lock(&self.insts).get(id).cloned()?;
        let st = lock(&inst.st);
        // 工具审批（permission）只在对话页里批，不上看板、不推通知：默认全权，不会有；用户手动选了严格模式才会出现
        let tool_approval = st.pending.as_ref().is_some_and(|p| p.kind == "permission");
        let attn = match (&st.pending, &st.dialog) {
            (Some(_), _) if tool_approval => None,
            (Some(p), _) => {
                let (detail, options) = board::attn(&p.tool, p.kind, &p.input);
                // 回答提问要用问题原文
                let question = (p.kind == "question").then(|| &p.input["questions"][0]["question"]);
                Some(json!({ "kind": p.kind, "pending_id": p.id, "tool": p.tool, "detail": detail, "options": options, "question": question }))
            }
            (None, Some(d)) if st.phase == Phase::Tui => Some(json!({
                "kind": if d.is_limit() { "limit" } else { "dialog" },
                "detail": d.title,
                "title": d.title,
                // 自己填的那一项要输入内容，不能在看板、通知上一点就选
                "options": d.options.iter().map(|o| &o.label).take_while(|l| !screen::is_free_text(l)).collect::<Vec<_>>(),
            })),
            (None, None) if st.phase == Phase::Tui => Some(json!({ "kind": "dialog" })),
            _ => None,
        };
        let turn = st.board.turn.as_ref();
        let ended = turn.is_some_and(|t| t.ended_at.is_some_and(|e| e > st.board.seen_at) && t.outcome.is_some_and(|o| o != board::Outcome::Interrupted));
        let state = match st.phase {
            Phase::Approval if tool_approval => "working",
            Phase::Approval | Phase::Tui => "attn",
            Phase::Running => "working",
            // 额度用完、正在等重置后自动继续
            _ if st.limit_wait.is_some() || st.sdk.limit_resume.is_some() || st.agy.limit_resume.is_some() || st.codex.wait.is_some() => "working",
            _ if ended => "ended",
            Phase::Idle => "idle",
            Phase::Detached => "stopped",
        };
        let title = st.title.clone().or_else(|| st.board.title.clone()).or_else(|| st.board.first_prompt.clone());
        Some(json!({
            "phase": st.phase,
            "pending": st.pending.as_ref().map(|p| p.kind()),
            "agent": inst.agent.launch(),
            "board": state,
            "since": st.since,
            "active_at": st.active_at.max(st.since),
            "attn": attn,
            "title": title,
            "doing": st.doing,
            "activity": st.live.activity,
            "retry": st.codex.retry.as_ref().filter(|_| st.phase == Phase::Running),
            "turn": turn,
            "limit": Self::limit_view(&st),
            // 这一轮做完了、后台还有任务（shell、子代理……，Claude Code 状态栏上的个数）：做完会接着回来，会话列表上算在干活。
            // 不并进 board：看板上的“正在干活”是这一轮还没完（卡住提醒、停止都按它），后台开着的开发服务器不该算
            "background": st.background.iter().map(|(n, kind)| json!({ "n": n, "kind": kind })).collect::<Vec<_>>(),
            // 有定时任务（/loop 等，stream-json 的 Claude Code）：在 claude 进程里，结束了就没了，清理后台会话时算在忙
            "crons": st.sdk.crons,
            "seen_at": st.board.seen_at,
            // 复制会话时复制这段对话（`resume.fork`）
            "session_id": st.binding.as_ref().map(|b| &b.session_id),
            // 有人正开着这个会话（会话页可见且有焦点）：不发通知
            "watched": st.active_until > crate::util::system_ms(),
        }))
    }

    /// 资源看板（metrics.rs）：对话模式另起的进程。每个终端的 stream-json Claude Code（算进那个终端），
    /// 和各 Codex 账号的 app-server（单独运行，不是客户端的子进程）：它的进程号、加载着几段对话、各对话的后台命令。
    pub async fn process_roots(&self) -> ProcessRoots {
        let sdk = lock(&self.insts).iter().filter_map(|(id, inst)| Some((id.clone(), lock(&inst.st).sdk.proc.as_ref().filter(|p| p.alive())?.pid?))).collect();
        let hubs: Vec<_> = lock(&self.codex_accounts).values().cloned().collect();
        let (mut codex, mut loaded, mut codex_bg) = (vec![], 0, vec![]);
        for hub in std::iter::once(self.codex.clone()).chain(hubs) {
            if let Some((pid, n, bg)) = self.codex_usage_roots(&hub).await {
                codex.push(pid);
                loaded += n;
                codex_bg.extend(bg);
            }
        }
        let codex_loaded = (!codex.is_empty()).then_some(loaded);
        let (agy, n) = self.agy_usage_roots().await;
        let agy_loaded = (!agy.is_empty()).then_some(n);
        ProcessRoots { sdk, codex, codex_loaded, codex_bg, agy, agy_loaded }
    }

    /// 带对话界面的会话（通知按它们逐个检查）
    /// AI 最近一次开始或做完一轮的时间（毫秒，没有时 0）。存在数据库里，客户端重启后也有。
    /// stream-json 的会话不在终端里输出，“终端有没有输出”看不出它在干活（飞书里聊、/loop 自己跑），清理后台会话时看这个
    pub fn turn_at(&self, id: &str) -> i64 {
        let turn = match lock(&self.insts).get(id).cloned() {
            Some(inst) => lock(&inst.st).board.turn.clone(),
            None => self.store.get::<board::Meta>(&board::key(id)).ok().flatten().and_then(|m| m.turn),
        };
        turn.map_or(0, |t| t.ended_at.unwrap_or(t.started_at).max(t.started_at))
    }

    pub fn ids(&self) -> Vec<String> {
        lock(&self.insts).keys().cloned().collect()
    }

    /// 看过这个会话了。`active`：会话页可见且有焦点（每 20 秒报一次），这段时间里结束的一轮直接算看过
    pub fn seen(&self, id: &str, active: bool) -> Result<(), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let mut st = lock(&inst.st);
        let now = crate::util::system_ms();
        st.board.seen_at = now;
        if active {
            st.active_until = now + 30_000;
        }
        st.board_dirty = true;
        Ok(())
    }

    /// 发出去的话记进输入历史（上下键翻、历史里搜）
    pub fn record_input(&self, id: &str, text: &str) {
        let Ok(Some(row)) = self.store.instance(id) else { return };
        let session = lock(&self.inst(id).st).binding.as_ref().map(|b| b.session_id.clone());
        prompts::record(&self.paths.home, &row.workdir, self.inst(id).agent.launch(), session.as_deref(), text);
    }

    /// 第一条用户消息：没有标题时看板上用它（斜杠命令不算）；同时记下本轮原话供文档模式自动提交用
    fn note_prompt(st: &mut State, text: &str) {
        let text = text.trim();
        if !text.is_empty() && !text.starts_with('/') {
            st.last_prompt = Some(text.to_string());
            if st.board.first_prompt.is_none() {
                st.board.first_prompt = Some(board::clip(text, 40));
                st.board_dirty = true;
            }
        }
    }

    /// 更新重启前标记正在运行的对话会话，重启后自动发 `continue` 续跑
    pub fn mark_running_for_update(&self) {
        const KEY: &str = "chat.update_resume";
        let insts: Vec<Arc<Inst>> = lock(&self.insts).values().cloned().collect();
        let mut ids = Vec::new();
        for inst in insts {
            let st = lock(&inst.st);
            if st.phase != Phase::Running {
                continue;
            }
            if st.binding.is_none() {
                continue;
            }
            let sdk = inst.sdk.load(Ordering::Relaxed);
            let launch = inst.agent.launch();
            // TUI 里的会话跑在 tmux/termd 里不会被看看重启打断；只标记会被客户端重启打断或需要续跑的对话模式会话
            if sdk || matches!(launch, "agy" | "codex") {
                ids.push(inst.id.clone());
            }
        }
        if ids.is_empty() {
            let _ = self.store.remove(KEY);
            return;
        }
        tracing::info!(count = ids.len(), ?ids, "自动更新重启：已标记正在运行的会话，重启后自动发 continue");
        let _ = self.store.set(KEY, &json!({ "at": crate::util::system_ms(), "ids": ids }));
    }

    /// 更新重启后读取并消费之前标记的运行中会话，自动发 `continue` 接着跑
    fn update_resume_restore(self: &Arc<Self>) {
        const KEY: &str = "chat.update_resume";
        const TTL_MS: i64 = 15 * 60 * 1000;
        let saved: Option<Value> = self.store.get(KEY).ok().flatten();
        let _ = self.store.remove(KEY);
        let Some(v) = saved else { return };
        let at = v["at"].as_i64().unwrap_or(0);
        let now = crate::util::system_ms();
        if now - at > TTL_MS || at > now + 60_000 {
            return;
        }
        let ids: Vec<String> = v["ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
        if ids.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            // 稍微等启动完成（gateway / instances / 后台服务就绪）
            tokio::time::sleep(Duration::from_secs(3)).await;
            for id in ids {
                if me.store.instance(&id).ok().flatten().is_none() {
                    continue;
                }
                let inst = me.inst(&id);
                let launch = inst.agent.launch();
                if launch == "codex" {
                    // Codex 的 app-server 脱离看看独立运行，重启后可能还在跑那一轮；先接上确认状态，仍在跑就不打断
                    if let Err(e) = me.codex_attach(&id).await {
                        tracing::warn!(id, error = ?e, "更新后自动续跑 Codex 接不上会话");
                        continue;
                    }
                    if matches!(lock(&inst.st).phase, Phase::Running | Phase::Approval) {
                        tracing::info!(id, "更新后 Codex 会话仍在运行中，无需补发 continue");
                        continue;
                    }
                } else if matches!(lock(&inst.st).phase, Phase::Running | Phase::Approval) {
                    continue;
                }
                tracing::info!(id, agent = launch, "更新重启后自动发送 continue 续跑会话");
                if let Err(e) = me.input(&id, "continue", &[]).await {
                    tracing::warn!(id, agent = launch, error = ?e, "更新后自动发送 continue 失败");
                }
            }
        });
    }

    /// 没人看着的会话也要知道准确的状态（docs/TASK_BOARD.md §4.1）。每 3 秒：
    /// - Claude Code 在运行、等审批、有选择框的会话抓一次屏（Esc 中断、选择框、额度菜单、claude 退出都没有 hook）；
    ///   空闲的 15 秒一次（看额度等重置、claude 退出）。额度菜单没人选时照样替用户选“等重置后自动继续”；
    /// - 补上一轮结束时的摘要、记下标题，改过的存进数据库。
    pub async fn background(self: Arc<Self>) {
        self.sdk_limit_restore();
        self.agy_limit_restore();
        self.codex_limit_restore();
        self.update_resume_restore();
        let mut tick = 0u32;
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            tick = tick.wrapping_add(1);
            let insts: Vec<Arc<Inst>> = lock(&self.insts).values().cloned().collect();
            for inst in insts {
                // Codex、agy 的状态来自它们的后台服务，不看屏幕
                let sdk = inst.sdk.load(Ordering::Relaxed);
                if sdk {
                    self.sdk_upgrade(&inst);
                    self.sdk_reap(&inst);
                    self.sdk_limit_tick(&inst);
                }
                if inst.agent.launch() == "codex" {
                    self.codex_limit_tick(&inst);
                    if tick.is_multiple_of(20) {
                        self.codex_reap(&inst).await;
                    }
                }
                if inst.agent.launch() == "agy" {
                    self.agy_limit_tick(&inst);
                    if tick.is_multiple_of(20) {
                        self.agy_reap(&inst).await;
                    }
                }
                let claude = !matches!(inst.agent.launch(), "codex" | "agy") && !sdk;
                let phase = lock(&inst.st).phase;
                let due = match phase {
                    Phase::Running | Phase::Approval | Phase::Tui => true,
                    Phase::Idle => tick.is_multiple_of(5),
                    Phase::Detached => false,
                };
                if claude && due && inst.viewers.load(Ordering::SeqCst) == 0 {
                    self.check_screen(&inst, false).await;
                    if lock(&inst.st).dialog.as_ref().is_some_and(screen::Dialog::is_limit) {
                        self.guard_limit(&inst);
                    }
                }
                self.board_upkeep(&inst).await;
            }
        }
    }

    async fn board_upkeep(&self, inst: &Inst) {
        let path = {
            let mut st = lock(&inst.st);
            if st.title.is_some() && st.title != st.board.title {
                st.board.title = st.title.clone();
                st.board_dirty = true;
            }
            let wants = st.board.turn.as_ref().is_some_and(|t| t.ended_at.is_some() && t.summary.is_none()) && !st.summary_tried;
            if wants {
                st.summary_tried = true;
                match st.last_reply.clone() {
                    Some(r) => {
                        if let Some(t) = st.board.turn.as_mut() {
                            t.summary = Some(r);
                        }
                        st.board_dirty = true;
                        None
                    }
                    None if inst.agent.launch() == "claude" => st.binding.as_ref().map(|b| b.transcript_path.clone()),
                    None => None,
                }
            } else {
                None
            }
        };
        if let Some(path) = path {
            let reply = tokio::task::spawn_blocking(move || board::last_reply(&path)).await.ok().flatten();
            let mut st = lock(&inst.st);
            if let (Some(r), Some(t)) = (reply, st.board.turn.as_mut()) {
                t.summary = Some(r);
                st.board_dirty = true;
            }
        }
        let meta = {
            let mut st = lock(&inst.st);
            std::mem::take(&mut st.board_dirty).then(|| st.board.clone())
        };
        if let Some(m) = meta {
            if let Err(e) = self.store.set(&board::key(&inst.id), &m) {
                tracing::warn!(error = %e, "看板状态没存上");
            }
        }
    }

    /// 输入 / 时提示的自定义命令和技能
    pub async fn commands(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_agy(id) {
            return self.agy_commands(id).await;
        }
        if self.is_codex(id) {
            return self.codex_commands(id).await;
        }
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        Ok(json!({ "items": self.inst(id).agent.commands(Path::new(&row.workdir)) }))
    }

    /// ACP 会话列表。当前只有 agy 原生提供这个能力。
    pub async fn sessions(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_agy(id) {
            return self.agy_session_list(id).await;
        }
        Err(LocalError::new("CHAT_UNAVAILABLE"))
    }

    /// 输入框里打 `@` 时提示的文件、目录（相对这段对话的工作目录，见 mentions.rs）
    pub async fn mentions(&self, id: &str, q: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let root = if self.is_codex(id) {
            self.codex_current_cwd(id)?
        } else {
            self.store.instance(id)?.ok_or_else(LocalError::not_found)?.workdir
        };
        let q = q.chars().take(200).collect::<String>();
        let items = tokio::task::spawn_blocking(move || mentions::search(Path::new(&root), &q, 30)).await.map_err(|e| LocalError::from(anyhow::anyhow!(e)))?;
        Ok(json!({ "items": items }))
    }

    /// 草稿页（还没有会话）：打 `/`（Claude Code 的命令、技能）、`$`（Codex 的技能）时提示的，按要开的工具和项目目录列
    pub async fn draft_commands(&self, agent: &str, workdir: &str) -> Result<Value, LocalError> {
        let dir = PathBuf::from(workdir);
        if !dir.is_absolute() || !dir.is_dir() {
            return Ok(json!({ "items": [] }));
        }
        match agent {
            "claude" => Ok(json!({ "items": tokio::task::block_in_place(|| commands::scan(&dir)) })),
            "codex" => self.codex_commands_at(workdir.to_string()).await,
            "agy" => Ok(json!({ "items": tokio::task::block_in_place(|| manage::agy_draft_commands(&dir)) })),
            _ => Ok(json!({ "items": [] })),
        }
    }

    /// 草稿页：打 `@` 时提示的文件、目录（相对项目目录）
    pub async fn draft_mentions(&self, workdir: &str, q: &str) -> Result<Value, LocalError> {
        let root = PathBuf::from(workdir);
        if !root.is_absolute() || !root.is_dir() {
            return Ok(json!({ "items": [] }));
        }
        let q = q.chars().take(200).collect::<String>();
        let items = tokio::task::spawn_blocking(move || mentions::search(&root, &q, 30)).await.map_err(|e| LocalError::from(anyhow::anyhow!(e)))?;
        Ok(json!({ "items": items }))
    }

    /// 输入历史（上下键、Ctrl+R）：看看自己记的（在看看里发过的，所有工具），Claude Code 再加上它自己的
    /// `history.jsonl` 里这个项目的（终端里打的），各个账号的配置目录合起来。
    pub fn prompts(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let agent = self.inst(id).agent.launch();
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let own = tokio::task::block_in_place(|| prompts::own_prompts(&self.paths.home, Path::new(&row.workdir), agent, 500));
        if agent != "claude" {
            return Ok(json!({ "items": own }));
        }
        let mut dirs: Vec<PathBuf> = vec![];
        for p in crate::claude_profiles::list(&self.store) {
            let dir = crate::claude_profiles::config_paths(&self.paths.home, &p).0;
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        let items = tokio::task::block_in_place(|| prompts::claude_prompts(&dirs, Path::new(&row.workdir), 500));
        Ok(json!({ "items": prompts::merge(items, own, 500) }))
    }

    /// 子代理（Task / Agent 工具）自己的步骤。`agent`：工具结果里的 agentId；还没有结果时用 `tool`（工具调用 id）
    /// 按 prompt 找：子代理 transcript 的第一条就是它收到的 prompt。
    pub async fn agent(&self, id: &str, agent: Option<&str>, tool: Option<&str>) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let main = lock(&inst.st).binding.as_ref().map(|b| b.transcript_path.clone()).ok_or_else(LocalError::not_found)?;
        if self.is_codex(id) {
            return self.codex_agent(&inst, &main, agent, tool).await;
        }
        let dir = main.with_extension("").join("subagents");
        let file = match (agent, tool) {
            (Some(a), _) if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric()) => dir.join(format!("agent-{a}.jsonl")),
            (_, Some(t)) => {
                let tr = inst.tr.lock().await;
                let prompt = tr.as_ref().and_then(|t2| t2.get().tool_input(t)).and_then(|v| v["prompt"].as_str()).map(String::from).ok_or_else(LocalError::not_found)?;
                drop(tr);
                tokio::task::block_in_place(|| find_subagent(&dir, &prompt)).ok_or_else(LocalError::not_found)?
            }
            _ => return Err(LocalError::invalid("agent", "required")),
        };
        if !file.is_file() {
            return Err(LocalError::not_found());
        }
        let mut t = Transcript::subagent(file.clone());
        tokio::task::block_in_place(|| t.poll())?;
        let start = t.len().saturating_sub(300);
        let agent_id = file.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("agent-")).map(String::from);
        let meta_effort = agent_id.as_deref().and_then(|aid| {
            let p = dir.join(format!("agent-{aid}.meta.json"));
            let v: Value = serde_json::from_slice(&std::fs::read(p).ok()?).ok()?;
            v["effort"].as_str().or_else(|| v["effortLevel"].as_str()).map(String::from)
        });
        let call_effort = if meta_effort.is_none() {
            if let Some(tid) = tool.filter(|x| !x.is_empty()) {
                let tr = inst.tr.lock().await;
                tr.as_ref().and_then(|t2| t2.get().tool_input(tid)).and_then(|v| {
                    v["effort"].as_str().or_else(|| v["reasoning_effort"].as_str()).or_else(|| v["thought_level"].as_str()).map(String::from)
                })
            } else {
                None
            }
        } else {
            None
        };
        let effort = meta_effort.or(call_effort);
        Ok(json!({ "agent": agent_id, "effort": effort, "start": start, "items": t.items(start, t.len()) }))
    }

    /// Codex 的子代理：子会话自己的 rollout。`agent` 是子会话 id（卡片的结果里有），还没有结果时按工具调用 id 查参数里的。
    /// `done`：最后是一轮结束（或被中断），界面就不再刷新
    async fn codex_agent(&self, inst: &Inst, main: &Path, agent: Option<&str>, tool: Option<&str>) -> Result<Value, LocalError> {
        let (thread, call_effort) = {
            let tr = inst.tr.lock().await;
            let input = tool.filter(|x| !x.is_empty()).and_then(|t| tr.as_ref().and_then(|r| r.get().tool_input(t))).cloned();
            let eff = input.as_ref().and_then(|v| v["effort"].as_str().or_else(|| v["reasoning_effort"].as_str()).map(String::from));
            let th = match (agent, input) {
                (Some(a), _) if !a.is_empty() => a.to_string(),
                (_, Some(v)) => v["agent_thread_id"].as_str().map(String::from).ok_or_else(LocalError::not_found)?,
                _ => return Err(LocalError::invalid("agent", "required")),
            };
            (th, eff)
        };
        let file = tokio::task::block_in_place(|| codex_rollout::find_rollout(main, &thread)).ok_or_else(LocalError::not_found)?;
        let mut r = codex_rollout::Rollout::new(file);
        tokio::task::block_in_place(|| r.poll())?;
        let items = r.items(r.len().saturating_sub(300), r.len());
        let done = items.last().is_some_and(|i| matches!(i.body, transcript::Body::Turn { .. } | transcript::Body::Interrupt));
        Ok(json!({ "agent": thread, "effort": call_effort, "start": r.len().saturating_sub(300), "items": items, "done": done }))
    }

    // ---------------- 界面：操作 ----------------

    /// 发消息：文字按“打字”的方式送进去，图片路径用粘贴（TUI 才会变成图片附件），再按回车。
    /// 返回是否确认送达（收到了对应的 UserPromptSubmit）；没接上 hooks 时为 null。
    pub async fn input(self: &Arc<Self>, id: &str, text: &str, images: &[String]) -> Result<Value, LocalError> {
        self.submit(id, text, images, false, false).await
    }

    /// 仅相同发送 ID 代表同一次提交。没有 ID 的旧客户端按独立提交处理。
    pub async fn submit_with_id(
        self: &Arc<Self>,
        id: &str,
        text: &str,
        images: &[String],
        now: bool,
        later: bool,
        client_id: Option<&str>,
        continue_turn: Option<&str>,
    ) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        // A retry from another tab uses the same receipt. A continuation is a
        // regular text turn, never a command, attachment, steer or queue action.
        if let Some(key) = continue_turn {
            if key.is_empty() || key.len() > 64 || now || later || !images.is_empty()
                || text.trim().is_empty() || text.trim_start().starts_with(['/', '!']) {
                return Err(LocalError::new("CHAT_BUSY"));
            }
        }
        let receipt = continue_turn.map(|key| format!("continue:{key}"));
        let Some(cid) = receipt.as_deref().or(client_id).map(str::trim).filter(|s| !s.is_empty() && s.len() <= 128) else {
            return self.submit(id, text, images, now, later).await;
        };
        let cell = lock(&inst.st).dedup.claim(cid)?;
        let (_, result) = cell.get_or_init(|| async {
            let result = self.submit_checked(id, text, images, now, later, continue_turn).await;
            (Instant::now(), result)
        }).await;
        result.clone()
    }

    /// Codex 的 Tab：不插话，排到这一轮之后作为下一轮发出（别的工具、没在跑时同普通发送）
    pub async fn send_later(self: &Arc<Self>, id: &str, text: &str, images: &[String]) -> Result<Value, LocalError> {
        self.submit(id, text, images, false, true).await
    }

    /// 只记进对话、不让 AI 回这一句（下一轮它看得到），比如助理换引擎时带过去的对话。
    /// 返回 false：这个会话做不到（终端里的、Antigravity、老版本 Codex），或者正在跑——调用方改成普通发送
    pub async fn note(self: &Arc<Self>, id: &str, text: &str) -> Result<bool, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        if matches!(lock(&inst.st).phase, Phase::Running | Phase::Approval) {
            return Ok(false);
        }
        if self.is_codex(id) {
            return self.codex_inject(id, text).await;
        }
        if inst.agent.launch() == "claude" && inst.sdk.load(Ordering::Relaxed) {
            return self.sdk_inject(id, text).await;
        }
        Ok(false)
    }

    /// `/btw`、`/side` 旁聊：用这段对话的上下文回答，不记进对话、不打断正在跑的这一轮，可以接着问（和官方桌面端的旁聊一样）。
    /// `history`：这次旁聊前面问过的（Claude 的 side_question 自己不记，要带上）；`fresh`：界面上是新开的旁聊，
    /// Codex / agy 留着的上一次旁聊先丢掉
    pub async fn btw(self: &Arc<Self>, id: &str, question: &str, history: &[Value], fresh: bool) -> Result<Value, LocalError> {
        self.require(id)?;
        let q = question.trim();
        if q.is_empty() {
            return Err(LocalError::invalid("question", "required"));
        }
        if fresh {
            self.btw_close(id).await;
        }
        if self.is_codex(id) {
            return self.codex_side(id, q).await;
        }
        if self.is_agy(id) {
            return self.agy_side(id, q).await;
        }
        if !self.is_sdk(id) {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        self.inst(id).sdk.store(true, Ordering::Relaxed);
        self.sdk_btw(id, q, history).await
    }

    /// 关掉旁聊：Codex 的临时分叉、agy 的旁聊会话放掉（Claude 的旁聊不在进程里留东西）
    pub async fn btw_close(self: &Arc<Self>, id: &str) {
        self.codex_side_close(id).await;
        self.agy_side_close(id).await;
    }

    /// 旁聊开头给模型看的：主对话到现在说了什么（只取文字，从后往前取到 `max` 个字为止）。
    /// agy 没法分叉会话，旁聊会话靠这个知道主对话
    pub(super) async fn side_context(&self, id: &str, max: usize) -> String {
        let inst = self.inst(id);
        let tr = inst.tr.lock().await;
        let Some(t) = tr.as_ref().map(Reader::get) else { return String::new() };
        let items = t.items(0, t.len());
        let mut parts: Vec<String> = vec![];
        let mut used = 0;
        for it in items.iter().rev() {
            let line = match &it.body {
                transcript::Body::User { text, .. } if !text.trim().is_empty() => format!("User: {}", text.trim()),
                transcript::Body::Assistant { blocks, .. } => {
                    let text: Vec<&str> = blocks.iter().filter_map(|b| if let transcript::Block::Text { text, .. } = b { Some(text.trim()) } else { None }).filter(|t| !t.is_empty()).collect();
                    if text.is_empty() {
                        continue;
                    }
                    format!("Assistant: {}", text.join("\n"))
                }
                transcript::Body::Summary { text } => format!("[Earlier conversation summary]\n{}", text.trim()),
                _ => continue,
            };
            used += line.chars().count();
            if used > max {
                break;
            }
            parts.push(line);
        }
        parts.reverse();
        parts.join("\n\n")
    }

    /// 把前台在跑的命令、子代理转到后台（终端里的 Ctrl+B）。`tool`：只转这一个工具调用起的；不给就全转
    pub async fn background_now(self: &Arc<Self>, id: &str, tool: Option<&str>) -> Result<(), LocalError> {
        self.require(id)?;
        if !self.is_sdk(id) {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        let proc = lock(&self.inst(id).st).sdk.proc.clone().filter(|p| p.alive()).ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
        let body = match tool {
            Some(t) => json!({ "tool_use_id": t }),
            None => json!({}),
        };
        proc.request("background_tasks", body).await.map(|_| ())
    }

    pub fn later_take(&self, id: &str, n: usize) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_agy(id) {
            return self.agy_later_take(id, n);
        }
        self.codex_later_take(id, n)
    }

    /// 立即发送：Claude Code 的 `chat:sendNow`（Ctrl+X Ctrl+S，2.1.275 起）。排着的消息连同这条马上发出：
    /// Claude 在跑命令、子代理时，这些转到后台接着跑，Claude 在这一轮里马上读到；
    /// 只在写回复、或者在做转不到后台的事时，打断这一轮、先回应。没在运行时就是普通发送。
    /// `text` 可以为空：只把排着的发出去。
    pub async fn send_now(self: &Arc<Self>, id: &str, text: &str, images: &[String]) -> Result<Value, LocalError> {
        self.submit(id, text, images, true, false).await
    }

    /// 给对话改名（会话列表、对话页标题、以前的对话里都用它）。Claude Code 跟 TUI 的 `/rename` 一样往 transcript 追加 `custom-title`
    /// （之后不再自动起名）；Codex 用 `thread/name/set`；agy 写它自己的 annotations（见 `agy_rename`）。还没开始对话的：只改会话名。会话名也跟着改，列表上不会两个名字。
    pub async fn rename(self: &Arc<Self>, id: &str, name: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(200).collect();
        if name.is_empty() {
            return Err(LocalError::invalid("name", "required"));
        }
        let inst = self.inst(id);
        let binding = lock(&inst.st).binding.clone().or_else(|| binding(&self.store, id));
        match inst.agent.launch() {
            "codex" if binding.is_some() => {
                self.codex_input(id, &format!("/rename {name}"), &[]).await?;
            }
            "claude" => {
                if let Some(b) = binding.filter(|b| b.transcript_path.is_file()) {
                    let line = json!({ "type": "custom-title", "customTitle": name, "sessionId": b.session_id }).to_string() + "\n";
                    use std::io::Write;
                    std::fs::OpenOptions::new().append(true).open(&b.transcript_path).and_then(|mut f| f.write_all(line.as_bytes())).inspect_err(|e| tracing::warn!(id, error = %e, "对话的新名字没写进 transcript"))?;
                    let mut st = lock(&inst.st);
                    st.title = Some(name.clone());
                    Self::emit_status(&inst, &st);
                }
            }
            "agy" => {
                if let Some(b) = &binding {
                    self.agy_rename(id, &b.session_id, &name)?;
                }
                let mut st = lock(&inst.st);
                st.title = Some(name.clone());
                Self::emit_status(&inst, &st);
            }
            _ => {}
        }
        let short: String = name.chars().take(40).collect();
        self.instances.update(id, crate::instances::Input { name: Some(short), name_custom: Some(true), ..Default::default() }).await?;
        self.instances.refresh_titles();
        Ok(json!({ "name": name }))
    }

    /// 编辑重发：丢掉用户消息 `key` 和它之后的对话，从它前面接着，发出改过的 `text`。
    /// `keep_images`：原来那条带的图片一起再发（从记录里取出来，存进附件目录）。
    /// 只改对话，不撤回文件改动（要撤回用检查点）。只支持 stream-json 的 Claude Code、app-server 的 Codex 和 agy：
    /// Claude Code 重起进程 `--resume <会话> --resume-session-at <这条的父记录>`（同一个会话里分出新的一支，transcript 只显示最新那支）；
    /// Codex 用 `thread/fork` 复制到上一轮为止（`lastTurnId`），接到新的 thread 上（原来那段还在历史里）；
    /// agy 在后台的终端界面里 `/rewind`（ACP 没有回退，见 agy_rewind.rs）。改的是第一句话时开一段新对话。
    pub async fn edit(self: &Arc<Self>, id: &str, key: &str, text: &str, keep_images: bool) -> Result<Value, LocalError> {
        self.require(id)?;
        let (sdk, codex, agy) = (self.is_sdk(id), self.is_codex(id), self.is_agy(id));
        if !sdk && !codex && !agy {
            return Err(LocalError::new("CHAT_EDIT_UNAVAILABLE"));
        }
        let inst = self.inst(id);
        // 这一轮还在跑（或在等确认）：跟桌面版一样，先停下这一轮再改。
        // Claude Code 反正要重起进程；Codex 的 `thread/fork`、agy 的回退不能带着在跑的一轮，等它停下来
        let busy = || matches!(lock(&inst.st).phase, Phase::Running | Phase::Approval);
        if busy() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), self.interrupt(id)).await;
            if codex || agy {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while busy() && std::time::Instant::now() < until {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
                if busy() {
                    return Err(LocalError::new("CHAT_EDIT_BUSY"));
                }
            }
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.trim_end();
        let (point, n_images) = {
            let tr = inst.tr.lock().await;
            let t = tr.as_ref().map(Reader::get).ok_or_else(|| LocalError::new("CHAT_EDIT_STALE"))?;
            let point = t.rewind_point(key).ok_or_else(|| LocalError::new("CHAT_EDIT_STALE"))?;
            let n = t.items(0, t.len()).iter().find(|i| i.key == key).map(|i| if let transcript::Body::User { images, .. } = i.body { images } else { 0 }).unwrap_or(0);
            (point, n)
        };
        let mut images = vec![];
        if keep_images {
            let dir = self.paths.attach_dir(id);
            std::fs::create_dir_all(&dir).map_err(|e| LocalError::from(anyhow::anyhow!(e)))?;
            let stamp = crate::util::system_ms();
            for n in 0..n_images.min(10) as usize {
                let (mime, bytes) = match self.user_image(id, key, n).await {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(id, key, n, error = ?e, "编辑重发没能取出原图");
                        continue;
                    }
                };
                let ext = match mime {
                    "image/jpeg" => "jpg",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    _ => "png",
                };
                let path = dir.join(format!("edit-{stamp}-{n}.{ext}"));
                std::fs::write(&path, bytes).map_err(|e| LocalError::from(anyhow::anyhow!(e)))?;
                images.push(path.to_string_lossy().into_owned());
            }
        }
        if text.is_empty() && images.is_empty() {
            return Err(LocalError::invalid("text", "required"));
        }
        tracing::info!(id, key, fresh = point.is_none(), "编辑重发");
        if sdk {
            self.sdk_edit(id, point).await?;
        } else if agy {
            self.agy_edit(id, point).await?;
        } else {
            self.codex_edit(id, point).await?;
        }
        self.submit(id, text, &images, false, false).await
    }

    async fn submit(self: &Arc<Self>, id: &str, text: &str, images: &[String], now: bool, later: bool) -> Result<Value, LocalError> {
        self.require(id)?;
        self.submit_checked(id, text, images, now, later, None).await
    }

    async fn submit_checked(self: &Arc<Self>, id: &str, text: &str, images: &[String], now: bool, later: bool, continue_turn: Option<&str>) -> Result<Value, LocalError> {
        let inst = self.inst(id);
        let _profile = inst.assistant_profile_op.try_read().map_err(|_| LocalError::new("ASSISTANT_PROFILE_BUSY"))?;
        crate::assistant::check_profile(&self.store, &self.paths.home, id, inst.agent.launch())?;
        // Exclude /new, /resume and competing sends while starting a new
        // continuation. Ordinary input retains its existing concurrent behavior.
        let (_read, _write) = if let Some(key) = continue_turn {
            let guard = inst.continue_gate.try_write().map_err(|_| LocalError::new("CHAT_BUSY"))?;
            let st = lock(&inst.st);
            if st.stop.requested_key.as_deref() != Some(key) || !Self::can_continue(&inst, &st) {
                return Err(LocalError::new("CHAT_BUSY"));
            }
            (None, Some(guard))
        } else {
            let guard = inst.continue_gate.try_read().map_err(|_| LocalError::new("CHAT_BUSY"))?;
            lock(&inst.st).stop.requested_session = None;
            (Some(guard), None)
        };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.trim_end();
        // 看看送进助理大脑的通知（`<looklook-event …>`）不是用户打的字：不当标题、不进输入历史
        if !text.starts_with(crate::assistant::EVENT_OPEN) {
            Self::note_prompt(&mut lock(&inst.st), text);
            self.record_input(id, text);
        }
        let now = now && inst.agent.launch() == "claude" && lock(&inst.st).phase == Phase::Running;
        if text.is_empty() && images.is_empty() && !now {
            return Err(LocalError::invalid("text", "required"));
        }
        if now && !inst.sdk.load(Ordering::Relaxed) && lock(&inst.st).version.as_deref().is_some_and(|v| !version_at_least(v, SEND_NOW_SINCE)) {
            return Err(LocalError::new("CHAT_SEND_NOW_UNAVAILABLE"));
        }
        for p in images {
            if !Path::new(p).is_file() {
                return Err(LocalError::invalid("images", "not_found"));
            }
        }
        if inst.agent.launch() == "codex" {
            if later {
                return self.codex_later(id, text, images).await;
            }
            if let Some(key) = continue_turn {
                return self.codex_continue(id, text, key).await;
            }
            return self.codex_input(id, text, images).await;
        }
        if inst.agent.launch() == "agy" {
            if let Some(key) = continue_turn {
                return self.agy_continue(id, text, key).await;
            }
            return self.agy_input(id, text, images).await;
        }
        if inst.sdk.load(Ordering::Relaxed) {
            if now {
                return self.sdk_send_now(id, text, images).await;
            }
            if let Some(key) = continue_turn {
                return self.sdk_continue(&inst, text, key).await;
            }
            return self.sdk_input(id, text, images).await;
        }
        if continue_turn.is_some() {
            return Err(LocalError::new("CHAT_BUSY"));
        }
        validate_terminal_text(text)?;
        let (hooked, running) = {
            let st = lock(&inst.st);
            match st.phase {
                Phase::Detached => return Err(LocalError::new("CHAT_NOT_RUNNING")),
                Phase::Tui | Phase::Approval => return Err(LocalError::new("CHAT_BUSY")),
                _ => {}
            }
            (st.binding.is_some() || inst.agent.session_starts_on_prompt(), st.phase == Phase::Running)
        };
        if !running && images.is_empty() && matches!(text, "/new" | "/clear") && self.new_with_default(id).await? {
            return Ok(json!({ "delivered": null }));
        }
        // 确认输入框是普通输入框（选择器打开时打进去的字母会被当成快捷键）。
        // 刚启动时 SessionStart 比输入框先到，多看几次。
        let mut ready = false;
        for _ in 0..10 {
            if matches!(self.instances.screen(id).await.map(|s| inst.agent.classify(&s)), Some(Screen::Input { .. })) {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        if !ready {
            // 读得出来的选择框：弹出来让用户选；读不出来的：提示终端里开着别的界面，发不进去
            let d = self.instances.screen(id).await.as_deref().and_then(|c| inst.agent.dialog(c));
            let mut st = lock(&inst.st);
            if d.is_some() {
                st.dialog = d;
                Self::set_phase(&inst, &mut st, Phase::Tui, None);
                return Err(LocalError::new("CHAT_BUSY"));
            }
            if !st.other {
                st.other = true;
                st.other_since.get_or_insert_with(|| Instant::now().checked_sub(OTHER_HINT).unwrap_or_else(Instant::now));
                Self::emit_status(&inst, &st);
            }
            return Err(LocalError::new("CHAT_SCREEN_OTHER"));
        }
        let mut prompts = inst.prompts.subscribe();
        prompts.borrow_and_update();
        if text.len() > PASTE_ABOVE {
            self.instances.paste(id, text).await?;
        } else {
            self.type_text(id, text).await?;
            // 斜杠命令（/effort、/model……）刚执行完时 TUI 会重置输入框，这时打进去的开头会丢（实测 2.1.303，
            // 回车后 0.1 秒内打的字）。按回车前看一眼：开头不在就清空重打一次。
            if let Some(Screen::Input { text: shown, .. }) = self.instances.screen(id).await.map(|s| inst.agent.classify(&s)) {
                if !typed_ok(&shown, text) {
                    tracing::info!(id, "输入框里的内容和送进去的不一致，清空重打");
                    self.clear_input(id, shown.lines().count()).await?;
                    self.type_text(id, text).await?;
                }
            }
        }
        for p in images {
            self.instances.paste(id, &format!(" {p}")).await?;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if now {
            return self.confirm_send_now(&inst, id, text, prompts).await;
        }
        self.instances.send_keys(id, &["Enter"]).await?;
        // 斜杠命令（/clear、/new、/compact……）不会有 UserPromptSubmit：不等、不补按回车（补按会把下一条也送出去）
        if !hooked || text.starts_with('/') {
            return Ok(json!({ "delivered": null }));
        }
        // 运行中发的：Claude Code 先放进队列（没有 UserPromptSubmit），这一步做完再并进对话。进了队列就算送达
        let first: String = text.lines().next().unwrap_or("").chars().take(20).collect();
        if running && inst.agent.launch() == "claude" {
            let deadline = Instant::now() + inst.agent.delivery_wait();
            while Instant::now() < deadline {
                self.poll(&inst).await;
                if lock(&inst.st).queued.iter().any(|q| q.starts_with(&first)) {
                    return Ok(json!({ "delivered": true, "queued": true }));
                }
                if tokio::time::timeout(Duration::from_millis(250), prompts.changed()).await.is_ok() {
                    return Ok(json!({ "delivered": true }));
                }
            }
        } else if tokio::time::timeout(inst.agent.delivery_wait(), prompts.changed()).await.is_ok() {
            return Ok(json!({ "delivered": true }));
        }
        // 没收到：文字还在输入框里就再按一次回车（TUI 刚启动、刚结束一轮时偶尔会吞掉回车）
        let still_there = matches!(self.instances.screen(id).await.map(|s| inst.agent.classify(&s)), Some(Screen::Input { text: t, .. }) if !first.is_empty() && t.contains(&first));
        if still_there {
            self.instances.send_keys(id, &["Enter"]).await?;
            if tokio::time::timeout(inst.agent.delivery_wait(), prompts.changed()).await.is_ok() {
                return Ok(json!({ "delivered": true }));
            }
        }
        Ok(json!({ "delivered": false }))
    }

    /// 按下立即发送，看它送出去没有：打断了这一轮的会有 UserPromptSubmit；转后台、在这一轮里读到的没有，
    /// 就看输入框里的字还在不在。不补按（补按会把后面打的也发出去）。
    async fn confirm_send_now(&self, inst: &Inst, id: &str, text: &str, mut prompts: watch::Receiver<u64>) -> Result<Value, LocalError> {
        self.instances.send_keys(id, &["C-x", "C-s"]).await?;
        let first: String = text.lines().next().unwrap_or("").chars().take(20).collect();
        let deadline = Instant::now() + inst.agent.delivery_wait();
        while Instant::now() < deadline {
            if tokio::time::timeout(Duration::from_millis(300), prompts.changed()).await.is_ok() {
                return Ok(json!({ "delivered": true }));
            }
            match self.instances.screen(id).await.map(|s| inst.agent.classify(&s)) {
                Some(Screen::Input { text: shown, .. }) if first.is_empty() || !shown.contains(&first) => return Ok(json!({ "delivered": true })),
                _ => {}
            }
        }
        Ok(json!({ "delivered": false }))
    }

    /// 分块“打字”：每块 64 个字符、块间 30 毫秒，换行用 Ctrl-J（实测这样送进去的是普通文字，不会变成粘贴）。
    async fn type_text(&self, id: &str, text: &str) -> Result<(), LocalError> {
        validate_terminal_text(text)?;
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.instances.send_keys(id, &["C-j"]).await?;
                tokio::time::sleep(TYPE_GAP).await;
            }
            let chars: Vec<char> = line.chars().collect();
            for chunk in chars.chunks(TYPE_CHUNK) {
                self.instances.send_literal(id, &chunk.iter().collect::<String>()).await?;
                tokio::time::sleep(TYPE_GAP).await;
            }
        }
        Ok(())
    }

    /// 清空 TUI 的输入框：Ctrl-U 删到行首，退格接上上一行，一行一行删（不用 Esc：输入框空着时连按两次 Esc 会打开回退菜单）。
    async fn clear_input(&self, id: &str, lines: usize) -> Result<(), LocalError> {
        let mut keys = vec![];
        for _ in 0..lines.clamp(1, 40) {
            keys.extend(["C-u", "BSpace"]);
        }
        keys.push("C-u");
        self.instances.send_keys(id, &keys).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        Ok(())
    }

    // The nonce alone is not an engine identity: e.g. Codex can remain Running
    // across consecutive turns. Bind it to the current native target as well.
    fn stop_target(inst: &Inst, st: &State) -> Option<String> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if st.phase != Phase::Running || st.stop.turn.is_empty() || st.pending.is_some() {
            return None;
        }
        let mut h = DefaultHasher::new();
        st.stop.turn.hash(&mut h);
        st.binding.as_ref()?.session_id.hash(&mut h);
        match inst.agent.launch() {
            "agy" => (st.agy.generation, st.agy.turn_seq).hash(&mut h),
            "codex" => (st.codex.generation, st.codex.turn.as_deref()?).hash(&mut h),
            "claude" if inst.sdk.load(Ordering::Relaxed) && st.sdk.bang.is_none() => {
                Arc::as_ptr(st.sdk.proc.as_ref()?).hash(&mut h);
            }
            _ => return None,
        }
        Some(format!("{}-{:016x}", st.stop.turn, h.finish()))
    }

    fn requested_stop(inst: &Inst, st: &State) -> bool {
        st.stop.requested_key.is_some() && Self::stop_target(inst, st) == st.stop.requested_key
    }

    fn arm_stop(inst: &Inst, st: &mut State, key: &str) -> Result<(), LocalError> {
        if Self::stop_target(inst, st).as_deref() != Some(key) || st.stop.requested_key.is_some() {
            return Err(LocalError::new("CHAT_BUSY"));
        }
        st.stop.requested_key = Some(key.to_owned());
        st.stop.requested_session = st.binding.as_ref().map(|b| b.session_id.clone());
        Ok(())
    }

    // SubmitDedup intentionally discards errors so a rejected preflight can
    // retry. Burn the proof only at dispatch: a lost reply, write error or
    // dropped HTTP future must never authorize another attempt on that turn.
    fn consume_continue(inst: &Inst, st: &mut State, key: &str) -> Result<(), LocalError> {
        if !Self::can_continue(inst, st) || st.stop.requested_key.as_deref() != Some(key) {
            return Err(LocalError::new("CHAT_BUSY"));
        }
        st.stop = StopProof::default();
        Self::emit_status(inst, st);
        Ok(())
    }

    fn can_continue(inst: &Inst, st: &State) -> bool {
        st.phase == Phase::Idle && st.stop.confirmed && !st.stop.turn.is_empty() && st.stop.requested_key.is_some()
            && st.binding.as_ref().is_some_and(|b| st.stop.requested_session.as_ref() == Some(&b.session_id))
            && st.error.is_none() && st.pending.is_none() && st.dialog.is_none() && Self::limit_view(st).is_none()
            && st.queued.is_empty() && st.codex.later.is_empty() && st.codex.steered.is_empty()
            && st.agy.queued.is_empty() && st.agy.failed.is_empty() && !st.codex.quota && st.agy.quota_out.is_none()
            && match inst.agent.launch() {
                "agy" => st.agy.generation != 0,
                "codex" => st.codex.generation != 0 && st.codex.turn.is_none(),
                "claude" => inst.sdk.load(Ordering::Relaxed) && st.sdk.proc.as_ref().is_some_and(|p| p.alive()),
                _ => false,
            }
    }

    /// Legacy interrupts (including "cancel auto-retry") never arm Continue.
    pub async fn interrupt_turn(&self, id: &str, turn: Option<&str>) -> Result<(), LocalError> {
        self.require(id)?;
        let Some(turn) = turn else { return self.interrupt(id).await };
        let inst = self.inst(id);
        Self::arm_stop(&inst, &mut lock(&inst.st), turn)?;
        let result = match inst.agent.launch() {
            "agy" => self.agy_cancel_scoped(&inst, Some(turn)).await,
            "codex" => self.codex_interrupt_scoped(&inst, Some(turn)).await,
            "claude" if inst.sdk.load(Ordering::Relaxed) => self.sdk_interrupt_scoped(&inst, Some(turn)).await,
            _ => Err(LocalError::new("CHAT_BUSY")),
        };
        if result.is_err() {
            let mut st = lock(&inst.st);
            if st.stop.requested_key.as_deref() == Some(turn) && !st.stop.confirmed {
                st.stop.requested_key = None;
                st.stop.requested_session = None;
                Self::emit_status(&inst, &st);
            }
        }
        result
    }

    /// 停止这一轮（Esc）。没有 hook 会告诉我们停下来了，交给抓屏确认。
    pub async fn interrupt(&self, id: &str) -> Result<(), LocalError> {
        self.require(id)?;
        if self.is_codex(id) {
            return self.codex_interrupt(id).await;
        }
        if self.is_agy(id) {
            return self.agy_interrupt(id).await;
        }
        if self.is_sdk(id) {
            return self.sdk_interrupt(id).await;
        }
        let inst = self.inst(id);
        // 已经停下来时不按：输入框空着时连按两次 Esc 会打开回退（Rewind）菜单
        // 额度用完、正在等重置后自动继续时也按（Esc 取消等待；这时输入框是空闲的）
        let idle = matches!(lock(&inst.st).phase, Phase::Idle | Phase::Detached);
        if idle {
            let cap = self.instances.screen(id).await;
            let busy = matches!(cap.as_deref().map(|s| inst.agent.classify(s)), Some(Screen::Input { busy: true, .. }));
            if !busy && cap.as_deref().and_then(screen::limit_wait).is_none() {
                return Ok(());
            }
        }
        self.instances.send_keys(id, &["Escape"]).await?;
        let mut st = lock(&inst.st);
        st.last_hook = None;
        Self::stop_tool(&inst, &mut st);
        Ok(())
    }

    /// 回答审批。`decision`：`allow` / `allow_session` / `deny` / `answer`（AskUserQuestion）/ `terminal`；
    /// MCP 服务要用户填的（`kind: elicitation`）：`accept`（`answers` 是填的内容）/ `deny`（不填）/ `cancel`。
    pub fn answer(&self, id: &str, req: &PermissionAnswer) -> Result<(), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        {
            let mut st = lock(&inst.st);
            if let Some(p) = st.pending.as_mut().filter(|p| p.id == req.id && p.kind == "elicitation") {
                p.resolve(elicitation_result(req)?.to_string());
                Self::settle(&inst, &mut st, Phase::Running);
                return Ok(());
            }
        }
        if inst.sdk.load(Ordering::Relaxed) {
            return self.sdk_answer(&inst, req);
        }
        if inst.agent.launch() == "agy" {
            return self.agy_answer(&inst, req);
        }
        let mut st = lock(&inst.st);
        let Some(p) = st.pending.as_mut().filter(|p| p.id == req.id) else { return Err(LocalError::new("CHAT_STALE")) };
        // Codex：答复直接是 app-server 请求的结果
        if inst.agent.launch() == "codex" {
            let result = codex_chat::decision(&p.tool, p.kind, &p.input, req)?;
            p.resolve(result.to_string());
            Self::settle(&inst, &mut st, Phase::Running);
            // 拒绝时写的理由：Codex 的拒绝不带话，接着插一句给它
            let msg = req.message.as_deref().map(str::trim).filter(|m| !m.is_empty() && req.decision == "deny").map(String::from);
            if let Some(msg) = msg {
                self.codex_say_later(id, msg);
            }
            return Ok(());
        }
        if req.decision == "terminal" {
            p.resolve(String::new());
            Self::settle(&inst, &mut st, Phase::Tui);
            return Ok(());
        }
        let decision = inst.agent.decision(&PendingView { tool: &p.tool, input: &p.input, suggestions: &p.suggestions }, p.kind, req)?;
        p.resolve(json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } }).to_string());
        Self::settle(&inst, &mut st, Phase::Running);
        Ok(())
    }

    /// 计划审批：hook 批准不了（实测），只能在 TUI 的确认框里按数字键。先抓屏核对确认框还在、选项和预期一致。
    /// 3 是“告诉 Claude 要改什么”：按 3 后光标停在这一项的输入框里，打字、回车，Claude 照着改计划（实测 2.1.304）。
    pub async fn plan(&self, id: &str, choice: u8, feedback: Option<&str>) -> Result<(), LocalError> {
        self.require(id)?;
        if self.is_sdk(id) {
            return self.sdk_plan(&self.inst(id), choice, feedback);
        }
        // 计划确认框是 Claude Code 的（[`Agent::plan_check`]；Codex 没有）
        if self.inst(id).agent.plan_check(1).is_none() {
            return Err(LocalError::invalid("choice", "invalid"));
        }
        let feedback = feedback.map(|f| f.replace(['\r', '\n'], " ")).map(|f| f.trim().to_string()).filter(|f| !f.is_empty());
        let expect = match choice {
            1 => "1. Yes",
            2 => "2. Yes",
            3 if feedback.is_some() => "3. ",
            _ => return Err(LocalError::invalid("choice", "invalid")),
        };
        let shown = self.instances.screen(id).await.unwrap_or_default();
        let plain = shown.lines().map(screen_plain).collect::<Vec<_>>().join("\n");
        if !(plain.contains("ready to execute") || plain.contains("Would you like to proceed")) || !plain.contains(expect) {
            return Err(LocalError::new("CHAT_SCREEN_CHANGED"));
        }
        self.instances.send_keys(id, &[&choice.to_string()]).await?;
        if let Some(text) = feedback {
            tokio::time::sleep(Duration::from_millis(150)).await;
            self.type_text(id, &text.chars().take(2000).collect::<String>()).await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            self.instances.send_keys(id, &["Enter"]).await?;
        }
        Ok(())
    }

    /// 面板里是 shell（claude 已退出，或是没带 hooks 启动后退出了）：以对话模式接着上次的会话启动。
    pub async fn relaunch(&self, id: &str) -> Result<(), LocalError> {
        self.require(id)?;
        // Codex：重新起 app-server、重新加载会话
        if self.is_codex(id) {
            return self.codex_attach(id).await.map(|_| ());
        }
        if self.is_agy(id) {
            self.agy.stale.store(true, Ordering::SeqCst);
            lock(&self.inst(id).st).agy.generation = 0;
            return self.agy_attach(id).await.map(|_| ());
        }
        if self.is_sdk(id) {
            return self.me.upgrade().ok_or_else(|| LocalError::new("CHAT_UNAVAILABLE"))?.sdk_relaunch(id).await;
        }
        let pane = self.instances.pane(id).await.ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
        if agent_state(self.inst(id).agent, &pane).is_some() {
            return Err(LocalError::new("CHAT_CLAUDE_RUNNING"));
        }
        let session = lock(&self.inst(id).st).binding.as_ref().map(|b| b.session_id.clone());
        let cmd = self.instances.chat_relaunch_command(id, session.as_deref())?;
        self.instances.send_literal(id, &cmd).await?;
        self.instances.send_keys(id, &["Enter"]).await
    }

    // ---------------- 以前的会话转到对话模式 ----------------

    /// 界面上的“现在就转过来”：不等空闲，退出终端里以前的 Claude Code / Codex，接着同一段对话转到对话模式
    pub async fn adopt(&self, id: &str) -> Result<(), LocalError> {
        self.require(id)?;
        if self.is_codex(id) {
            return self.codex_attach(id).await.map(|_| ());
        }
        if self.is_agy(id) {
            lock(&self.inst(id).st).agy.generation = 0;
            return self.agy_attach(id).await.map(|_| ());
        }
        if self.is_sdk(id) {
            return self.me.upgrade().ok_or_else(|| LocalError::new("CHAT_UNAVAILABLE"))?.sdk_attach(id).await.map(|_| ());
        }
        self.claude_adopt(id, true).await
    }

    /// 以前的 Claude Code（不是带着看看的 hooks 启动的）空闲时：后台转到对话模式。同一个终端同时只跑一个。
    fn claude_adopt_later(self: Arc<Self>, id: &str) {
        if !lock(&self.codex.adopting).insert(id.to_string()) {
            return;
        }
        let id = id.to_string();
        tokio::spawn(async move {
            if let Err(e) = self.claude_adopt(&id, false).await {
                tracing::warn!(id, error = ?e, "没能把以前的 Claude Code 会话转到对话模式");
            }
            lock(&self.codex.adopting).remove(&id);
        });
    }

    /// 退出终端里以前的 Claude Code，用带 hooks 的命令接着同一段对话重新启动（`--resume <会话>`）。
    /// 找不到是哪段对话时：自动转的不转（免得丢了上下文）；“现在就转过来”就开一段新的。
    async fn claude_adopt(&self, id: &str, force: bool) -> Result<(), LocalError> {
        let inst = self.inst(id);
        let pane = self.instances.pane(id).await.ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
        let Some((args, started_ms)) = tokio::task::block_in_place(|| proc_under(pane.pid, inst.agent.process_names())) else { return Ok(()) };
        if !force {
            let idle = self.instances.screen(id).await.map(|s| inst.agent.classify(&s));
            if !matches!(idle, Some(Screen::Input { busy: false, ref text }) if text.trim().is_empty()) {
                return Ok(());
            }
        }
        let session = self.claude_session_of(id, &args, started_ms).await;
        if session.is_none() && !force {
            return Ok(());
        }
        Self::set_phase(&inst, &mut lock(&inst.st), Phase::Detached, Some("adopting"));
        self.quit_claude(id).await?;
        let cmd = self.instances.chat_relaunch_command(id, session.as_deref())?;
        self.instances.send_literal(id, &cmd).await?;
        self.instances.send_keys(id, &["Enter"]).await
    }

    /// 退出终端里的 Claude Code：连按两次 Ctrl+C（在跑的话第一次是中断）。退不掉时报 CHAT_CLAUDE_RUNNING。
    async fn quit_claude(&self, id: &str) -> Result<(), LocalError> {
        let agent = self.inst(id).agent;
        for _ in 0..3 {
            let _ = self.instances.send_keys(id, &["C-c"]).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = self.instances.send_keys(id, &["C-c"]).await;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            if self.instances.pane(id).await.is_some_and(|p| agent_state(agent, &p).is_none()) {
                break;
            }
        }
        if self.instances.pane(id).await.is_some_and(|p| agent_state(agent, &p).is_some()) {
            return Err(LocalError::new("CHAT_CLAUDE_RUNNING"));
        }
        Ok(())
    }

    /// “换个账号继续”：退出 Claude Code，这个会话改用 `profile`（claude_profiles.rs），
    /// 接着同一段对话重新启动（各账号的对话记录是共用的）。`go_on`（额度用完、账号用不了时）起来后发一句 `continue`。
    pub async fn switch_profile(self: &Arc<Self>, id: &str, profile: &str, go_on: bool) -> Result<(), LocalError> {
        self.require(id)?;
        if self.is_codex(id) {
            return self.codex_switch_profile(id, profile, go_on, None).await;
        }
        if self.is_agy(id) {
            return self.agy_switch_profile(id, profile, go_on).await;
        }
        if !self.profile_switchable(id)? {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        crate::claude_profiles::get(&self.store, profile).ok_or_else(|| LocalError::invalid("claude_profile", "not_found"))?;
        // 卡在额度用完 / 账号出错上时，从哪里换（用量面板、等待卡片）都接着跑：换账号就是为了接着这段活
        let go_on = go_on || Self::stuck_on_account(&lock(&self.inst(id).st));
        if self.is_sdk(id) {
            return self.sdk_switch_profile(id, profile, go_on).await;
        }
        let inst = self.inst(id);
        let session = lock(&inst.st).binding.as_ref().map(|b| b.session_id.clone()).ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
        self.instances.pane(id).await.ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
        Self::set_phase(&inst, &mut lock(&inst.st), Phase::Detached, Some("switching"));
        // 正在等额度重置时先按 Esc 取消（不然退出前它可能刚好到点接着跑）
        if lock(&inst.st).limit_wait.is_some() {
            let _ = self.instances.send_keys(id, &["Escape"]).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        self.quit_claude(id).await?;
        // 退出的过程中抓屏可能把旧的那个记成了空闲：重新记成在换，下面等的是新起来的那个
        Self::set_phase(&inst, &mut lock(&inst.st), Phase::Detached, Some("switching"));
        crate::claude_profiles::pin(&self.store, id, Some(profile))?;
        let cmd = self.instances.chat_relaunch_command(id, Some(&session))?;
        self.instances.send_literal(id, &cmd).await?;
        self.instances.send_keys(id, &["Enter"]).await?;
        if !go_on {
            return Ok(());
        }
        // 起来（SessionStart 到了、空闲）后发 continue；一分钟还没起来就不发了，用户自己发
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let deadline = Instant::now() + Duration::from_secs(60);
            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let inst = me.inst(&id);
                let up = me.instances.pane(&id).await.is_some_and(|p| agent_state(inst.agent, &p).is_some());
                if up && lock(&inst.st).phase == Phase::Idle {
                    if let Err(e) = me.input(&id, "continue", &[]).await {
                        tracing::warn!(id, error = ?e, "换账号后没能发出 continue");
                    }
                    return;
                }
            }
            tracing::warn!(id, "换账号后一分钟内 Claude Code 没起来，不发 continue");
        });
        Ok(())
    }

    /// 助理的大脑跟着默认账号走（gateway::assistant::follow_account）：换成 `profile`（Claude Code 的账号 / Codex 的配置），
    /// 重新起进程（Codex：重新接上对话）才用得上新的 Key、新登录的账号。在跑、在等审批时不换，返回 false 下次再试。
    /// 卡在额度用完、账号出错上的（Claude Code）换完接着跑
    pub async fn follow_profile(self: &Arc<Self>, id: &str, profile: &str) -> Result<bool, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let (busy, stuck, bound) = {
            let st = lock(&inst.st);
            (matches!(st.phase, Phase::Running | Phase::Approval), Self::stuck_on_account(&st), st.binding.is_some())
        };
        if busy {
            return Ok(false);
        }
        match inst.agent.launch() {
            "claude" if self.is_sdk(id) && bound => self.sdk_switch_profile(id, profile, stuck).await?,
            "claude" => {
                crate::claude_profiles::pin(&self.store, id, Some(profile))?;
                if self.is_sdk(id) {
                    self.sdk_stop(&inst);
                }
            }
            "codex" => {
                crate::codex_profiles::pin(&self.store, id, Some(profile))?;
                self.codex_reload(id).await;
            }
            // agy 换账号 = 换一个 agy acp 进程，对话共用，接着同一段（卡在额度上的接着跑）
            "agy" if crate::agy_profiles::pinned(&self.store, id).as_deref() != Some(profile) => self.agy_switch_profile(id, profile, stuck).await?,
            _ => {}
        }
        Ok(true)
    }

    /// 卡在额度用完 / 账号出错上（[`Self::stuck_on_account`]）
    pub fn stuck(&self, id: &str) -> bool {
        Self::stuck_on_account(&lock(&self.inst(id).st))
    }

    // Switching must not interrupt a live turn, pending approval, queued
    // input, goal, running subagent or a scheduled task tied to the process.
    pub(crate) fn profile_busy(&self, id: &str) -> bool {
        let inst = self.inst(id);
        let st = lock(&inst.st);
        matches!(st.phase, Phase::Running | Phase::Approval | Phase::Tui)
            || st.pending.is_some() || st.compacting.is_some()
            || !st.background.is_empty() || !st.agents.is_empty() || !st.queued.is_empty()
            || st.sdk.crons || st.sdk.sending > 0 || !st.agy.queued.is_empty()
            || st.codex.sending > 0 || st.codex.thread_active || !st.codex.later.is_empty()
            || st.codex.goal.as_ref().is_some_and(|g| g["status"] == "active")
    }

    pub(crate) fn profile_guard(&self, id: &str) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>, LocalError> {
        self.inst(id).assistant_profile_op.clone().try_write_owned()
            .map_err(|_| LocalError::new("ASSISTANT_PROFILE_BUSY"))
    }

    /// Only the explicit “switch and continue” action or quota recovery may
    /// send a new turn while the switch holds its exclusive guard.
    pub(crate) async fn continue_after_switch(self: &Arc<Self>, id: &str) -> Result<(), LocalError> {
        match self.inst(id).agent.launch() {
            "claude" if self.is_sdk(id) => self.sdk_input(id, "continue", &[]).await?,
            "codex" => self.codex_input(id, "continue", &[]).await?,
            "agy" => self.agy_input(id, "continue", &[]).await?,
            _ => return Err(LocalError::new("CHAT_UNAVAILABLE")),
        };
        Ok(())
    }

    /// 在跑或者在等审批
    pub fn busy(&self, id: &str) -> bool {
        matches!(lock(&self.inst(id).st).phase, Phase::Running | Phase::Approval)
    }

    /// 这个会话现在的记录文件（Claude Code 的 transcript、Codex 的 rollout）
    pub fn log_path(&self, id: &str) -> Option<PathBuf> {
        let b = lock(&self.inst(id).st).binding.clone()?;
        if b.transcript_path.is_file() {
            return Some(b.transcript_path);
        }
        crate::history::codex_rollout_in(&crate::history::codex_homes_for(&self.paths.home), &b.session_id)
    }

    /// 结束对话模式 Claude Code 的进程（不重起；下次用到时接着同一段对话起）。要改它的记录文件之前用
    pub fn halt(&self, id: &str) {
        if self.is_sdk(id) {
            self.sdk_stop(&self.inst(id));
        }
    }

    /// 开一段新对话（原来的留在“以前的对话”里），按现在记的账号 / 配置起。Claude Code（对话模式）和 Codex
    pub async fn fresh(self: &Arc<Self>, id: &str) -> Result<(), LocalError> {
        self.require(id)?;
        if self.busy(id) {
            return Err(LocalError::new("CHAT_RUNNING"));
        }
        match self.inst(id).agent.launch() {
            "claude" if self.is_sdk(id) => self.sdk_fresh(id).await,
            "codex" => self.codex_input(id, "/new", &[]).await.map(|_| ()),
            "agy" => self.agy_input(id, "/new", &[]).await.map(|_| ()),
            _ => Err(LocalError::new("CHAT_UNAVAILABLE")),
        }
    }

    /// 强制重启（助理页的“重启”）：结束进程，按现在的账号、Key 重新起，接着同一段对话。
    /// Codex：放下这段对话，app-server 记成要换（没有别的对话在跑时下次用到就换新进程，读到新的登录和 Key）
    pub async fn restart(self: &Arc<Self>, id: &str) -> Result<(), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        match inst.agent.launch() {
            "claude" if self.is_sdk(id) => {
                {
                    let mut st = lock(&inst.st);
                    st.error = None;
                    st.sdk.limit_tries = 0;
                }
                self.sdk_relaunch(id).await
            }
            "codex" => {
                self.codex_instance_hub(id).stale.store(true, Ordering::SeqCst);
                self.codex_reload(id).await;
                {
                    let mut st = lock(&inst.st);
                    st.error = None;
                    // 还没开始过对话：下次发消息时自然按新的起
                    if st.binding.is_none() {
                        return Ok(());
                    }
                }
                self.codex_attach(id).await.map(|_| ())
            }
            "agy" => self.agy_restart(id).await,
            _ => Err(LocalError::new("CHAT_UNAVAILABLE")),
        }
    }

    /// 额度用完、在等重置后自动继续（终端里 Claude Code 的额度菜单、stream-json 的 Claude Code、agy）：界面上的提示和倒计时
    fn limit_view(st: &State) -> Option<Value> {
        if let Some(wait) = &st.codex.wait {
            return Some(json!({ "resume_at": wait.at, "reset_at": wait.reset, "guess": wait.reset.is_none() }));
        }
        let resume_at = st.sdk.limit_resume.or(st.agy.limit_resume);
        (st.limit_wait.is_some() || st.limit_auto_at.is_some() || resume_at.is_some())
            .then(|| json!({ "waiting": st.limit_wait, "auto_at": st.limit_auto_at, "resume_at": resume_at, "reset_at": st.sdk.limit_reset_at, "guess": st.sdk.limit_guess || st.agy.limit_guess }))
    }

    /// 这一轮因为账号停着：在等额度重置后自动继续，或者 StopFailure 报了账号问题（界面上 `ACCOUNT_ERRORS` 那几种）
    fn stuck_on_account(st: &State) -> bool {
        const ACCOUNT_ERRORS: &[&str] = &["oauth_org_not_allowed", "account_on_hold", "billing_error", "authentication_failed", "rate_limit", "quota_expired"];
        st.limit_wait.is_some()
            || st.limit_auto_at.is_some()
            || st.sdk.limit_resume.is_some()
            || st.agy.limit_resume.is_some()
            || st.error.as_deref().is_some_and(|e| ACCOUNT_ERRORS.contains(&e))
    }

    /// 这个会话能换账号：Claude Code、不在容器里（容器里的不用看看的账号，model_wrap）
    fn profile_switchable(&self, id: &str) -> Result<bool, LocalError> {
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        Ok(row.launch == "claude" && self.instances.container(id).is_none())
    }

    /// `/new`、`/clear` 只是在同一个 Claude Code 里开新对话，账号还是启动时那个。会话记的账号不是现在的默认
    /// （例如订阅到期后登录了新账号、设成默认）时，改成退出、按默认账号重新启动一段新对话，跟新建会话一样用默认的。
    async fn new_with_default(&self, id: &str) -> Result<bool, LocalError> {
        if crate::assistant::selected_profile(&self.store, id).is_some() { return Ok(false); }
        let def = crate::claude_profiles::default_id(&self.store);
        if crate::claude_profiles::pinned(&self.store, id).is_none_or(|p| p == def) || !self.profile_switchable(id)? {
            return Ok(false);
        }
        let inst = self.inst(id);
        tracing::info!(id, profile = %def, "/new：会话记的账号不是默认的，按默认账号重新启动");
        Self::set_phase(&inst, &mut lock(&inst.st), Phase::Detached, Some("switching"));
        self.quit_claude(id).await?;
        Self::set_phase(&inst, &mut lock(&inst.st), Phase::Detached, Some("switching"));
        crate::claude_profiles::pin(&self.store, id, None)?;
        // 新起的是一段新对话：新建时接着的那段别再算它的（会话列表的名字、tmux 没了重启时接哪段）
        let _ = self.store.remove(&crate::instances::resume_key(id));
        let cmd = self.instances.chat_relaunch_command(id, None)?;
        self.instances.send_literal(id, &cmd).await?;
        self.instances.send_keys(id, &["Enter"]).await?;
        Ok(true)
    }

    /// 以前的 Claude Code 用的是哪段对话：命令行里的 `--resume` / `-r` / `--session-id`；已经记着的；
    /// 都没有时取这个文件夹里最近的、没被别的终端接着的那段，正在写的优先。
    async fn claude_session_of(&self, id: &str, args: &[String], started_ms: i64) -> Option<String> {
        let ok = |s: &String| s.len() >= 32 && crate::history::valid_id(s);
        for flag in ["--resume", "-r", "--session-id"] {
            if let Some(s) = args.iter().skip_while(|a| a.as_str() != flag).nth(1).filter(|s| ok(s)) {
                return Some(s.clone());
            }
            if let Some(s) = args.iter().find_map(|a| a.strip_prefix(&format!("{flag}="))).map(String::from).filter(ok) {
                return Some(s);
            }
        }
        if let Some(b) = lock(&self.inst(id).st).binding.clone() {
            return Some(b.session_id);
        }
        let row = self.store.instance(id).ok()??;
        guess_conversation(&self.store, id, &row.workdir, "claude", started_ms).await
    }

    // ---------------- 快捷设置 ----------------

    /// 输入框是空的普通输入框时才替界面按键（选择器里打字会被当成快捷键；用户在终端里打了一半的字不能接着往后打）。
    async fn ready_for_keys(&self, id: &str) -> Result<(), LocalError> {
        match self.instances.screen(id).await.map(|s| self.inst(id).agent.classify(&s)) {
            Some(Screen::Input { text, .. }) if text.is_empty() => Ok(()),
            Some(Screen::Input { .. }) => Err(LocalError::new("CHAT_INPUT_NOT_EMPTY")),
            _ => Err(LocalError::new("CHAT_BUSY")),
        }
    }

    fn hold(&self, id: &str, on: bool) {
        lock(&self.inst(id).st).hold = on.then(|| Instant::now() + Duration::from_secs(5));
    }

    /// 助理派出去的会话换成这种引擎的某个权限模式（[`crate::assistant::engine_modes`]）。返回实际用上的模式：
    /// Claude Code 的 auto 模式不是每个账号、每个服务商都有，换不上就退回 acceptEdits
    pub async fn apply_mode(&self, id: &str, mode: &str) -> Result<&'static str, LocalError> {
        let engine = self.inst(id).agent.launch();
        let mode = *crate::assistant::engine_modes(engine).iter().find(|m| **m == mode).ok_or_else(|| LocalError::invalid("mode", "invalid"))?;
        match self.setting_now(id, "mode", mode).await {
            Err(e) if mode == "auto" && engine != "codex" => {
                tracing::info!(error = ?e, id, "Claude Code 换不上 auto 模式，退回 acceptEdits");
                self.setting_now(id, "mode", "acceptEdits").await?;
                Ok("acceptEdits")
            }
            r => r.map(|_| mode),
        }
    }

    /// 助理派出去的会话用这个模型（不记成“上次选的”：不是用户在对话里选的）
    pub async fn apply_model(&self, id: &str, model: &str) -> Result<(), LocalError> {
        self.setting_now(id, "model", model).await
    }

    /// 助理派出去的会话用这个思考强度（同 [`Self::apply_model`]，不记成“上次选的”）
    pub async fn apply_effort(&self, id: &str, effort: &str) -> Result<(), LocalError> {
        self.setting_now(id, "effort", effort).await
    }

    /// 会话现在用的模型（界面状态栏上的那个）
    pub fn model(&self, id: &str) -> Option<String> {
        let inst = lock(&self.insts).get(id).cloned()?;
        let m = lock(&inst.st).model.clone();
        m
    }

    /// 会话现在的权限模式（界面状态栏上的那个）
    pub fn mode(&self, id: &str) -> Option<String> {
        let inst = lock(&self.insts).get(id).cloned()?;
        let m = lock(&inst.st).mode.clone();
        m
    }

    /// 快捷设置，不用到终端里去：
    /// - `model`：`/model <名字>`。对话已经有缓存时 Claude Code 会先问“要切换吗”，替用户选第一项（实测 2.1.303）；
    /// - `effort`：`/effort <级别>`；
    /// - `mode`：权限模式只能用 Shift+Tab 轮换，按到状态栏显示目标模式为止。
    pub async fn setting(&self, id: &str, kind: &str, value: &str) -> Result<(), LocalError> {
        self.setting_now(id, kind, value).await?;
        if kind == "model" || kind == "effort" {
            self.remember_model(id, kind, value);
        }
        Ok(())
    }

    /// 用户在对话里选了模型 / 强度（菜单或手打的命令）：按工具 + 账号记下，下次新建对话时当默认（model_memory.rs）
    pub(crate) fn remember_model(&self, id: &str, kind: &str, value: &str) {
        let Some((agent, profile, base)) = self.memory_scope_of(id) else { return };
        model_memory::record(&self.store, agent, &profile, kind, value, base);
    }

    /// 会话用的工具、账号 / 配置的 ID、配置里现在的默认值
    pub(super) fn memory_scope_of(&self, id: &str) -> Option<(&'static str, String, String)> {
        match self.inst(id).agent.launch() {
            "claude" => {
                let p = crate::claude_profiles::for_instance(&self.store, id);
                let base = model_memory::claude_base(&crate::claude_profiles::config_paths(&self.paths.home, &p).0);
                Some(("claude", p.id, base))
            }
            "codex" => {
                let p = crate::codex_profiles::for_instance(&self.store, id);
                let base = model_memory::codex_base(&p.home(&self.paths.home), &p);
                Some(("codex", p.id, base))
            }
            "agy" => {
                let p = crate::agy_profiles::for_instance(&self.store, id);
                let dir = crate::agy_profiles::account_dir(&self.paths.home, &p.id).join("antigravity-cli");
                Some(("agy", p.id, model_memory::agy_base(&dir)))
            }
            _ => None,
        }
    }

    async fn setting_now(&self, id: &str, kind: &str, value: &str) -> Result<(), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        if inst.agent.launch() == "codex" {
            if kind == "fast" {
                return self.codex_set_fast(id, value == "on").await;
            }
            return self.codex_setting(id, kind, value);
        }
        if inst.agent.launch() == "agy" {
            return self.agy_setting(id, kind, value).await;
        }
        if inst.sdk.load(Ordering::Relaxed) {
            return self.me.upgrade().ok_or_else(|| LocalError::new("CHAT_UNAVAILABLE"))?.sdk_setting(id, kind, value).await;
        }
        // 斜杠命令和状态栏都是按 Claude Code 认的
        if inst.agent.launch() != "claude" {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        match lock(&inst.st).phase {
            Phase::Detached => return Err(LocalError::new("CHAT_NOT_RUNNING")),
            Phase::Tui | Phase::Approval => return Err(LocalError::new("CHAT_BUSY")),
            // 运行中斜杠命令会排进队列，等这一轮做完才执行
            Phase::Running if kind != "mode" => return Err(LocalError::new("CHAT_RUNNING")),
            _ => {}
        }
        match kind {
            "model" | "effort" => {
                let ok = match kind {
                    "model" => !value.is_empty() && value.len() <= 64 && value.chars().all(|c| c.is_ascii_alphanumeric() || "._-[]".contains(c)),
                    _ => screen::EFFORTS.contains(&value),
                };
                if !ok {
                    return Err(LocalError::invalid("value", "invalid"));
                }
                self.ready_for_keys(id).await?;
                self.hold(id, true);
                let r = self.slash_setting(id, kind, value).await;
                self.hold(id, false);
                r?;
                let mut st = lock(&inst.st);
                if kind == "model" {
                    st.model = Some(value.to_string());
                    st.model_set_at = Some(st.model_msg.clone());
                } else {
                    st.effort = Some(value.to_string());
                }
                Self::emit_status(&inst, &st);
                Ok(())
            }
            "mode" => {
                const MODES: [&str; 5] = ["default", "acceptEdits", "plan", "auto", "bypassPermissions"];
                if !MODES.contains(&value) {
                    return Err(LocalError::invalid("value", "invalid"));
                }
                // 一圈最多 5 个模式；没开的模式（自动模式、全部权限）轮不到
                for _ in 0..6 {
                    let f = self.instances.screen(id).await.as_deref().and_then(screen::footer).ok_or_else(|| LocalError::new("CHAT_BUSY"))?;
                    if f.mode.as_deref() == Some(value) {
                        let mut st = lock(&inst.st);
                        st.mode = f.mode;
                        Self::emit_status(&inst, &st);
                        return Ok(());
                    }
                    self.instances.send_keys(id, &["BTab"]).await?;
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
                Err(LocalError::new("CHAT_MODE_UNAVAILABLE"))
            }
            _ => Err(LocalError::invalid("kind", "invalid")),
        }
    }

    async fn slash_setting(&self, id: &str, kind: &str, value: &str) -> Result<(), LocalError> {
        self.type_text(id, &format!("/{kind} {value}")).await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        self.instances.send_keys(id, &["Enter"]).await?;
        // 命令执行完 TUI 会重置输入框：等一下再返回，免得紧接着发的消息开头被吞掉
        let settle = || tokio::time::sleep(Duration::from_millis(500));
        if kind != "model" {
            settle().await;
            return Ok(());
        }
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let Some(scr) = self.instances.screen(id).await else { break };
            if matches!(screen::classify(&scr), Screen::Input { .. }) {
                break;
            }
            let plain: Vec<String> = scr.lines().map(screen_plain).collect();
            let yes = plain.iter().any(|l| l.trim_start().trim_start_matches('❯').trim_start().starts_with("1. Yes"));
            if plain.iter().any(|l| l.contains("Switch model?")) && yes {
                self.instances.send_keys(id, &["1"]).await?;
                break;
            }
        }
        settle().await;
        Ok(())
    }

    // ---------------- 模型、用量、改动 ----------------

    /// 这个会话的 Claude Code 配置目录和 `.claude.json`：跟着它用的账号（claude_profiles.rs）
    fn claude_paths(&self, id: &str) -> (PathBuf, PathBuf) {
        crate::claude_profiles::config_paths(&self.paths.home, &crate::claude_profiles::for_instance(&self.store, id))
    }

    /// 终端里那个 claude 进程的环境变量（读得到时；对话模式、非 Linux 读不到）
    async fn claude_env(&self, id: &str) -> HashMap<String, String> {
        match self.instances.pane(id).await {
            Some(p) if !is_shell(&p.command) => tokio::task::block_in_place(|| models::claude_env(p.pid)),
            _ => HashMap::new(),
        }
    }

    /// Claude Code 实际看到的环境，从低到高：claude 进程的环境变量（终端里读得到时）< settings 文件的 `env`
    /// < 看看用 `--settings` 传的 `env`（账号的服务商、模型设置，见 claude_profiles::settings_env）。
    /// 模型菜单、上下文窗口、自动压缩点都按它算。
    async fn model_ctx<'a>(&self, id: &str, workdir: &'a Path) -> models::Ctx<'a> {
        let env = self.claude_env(id).await;
        let profile = crate::claude_profiles::for_instance(&self.store, id);
        let (config_dir, state_file) = crate::claude_profiles::config_paths(&self.paths.home, &profile);
        let mut ctx = models::Ctx { config_dir, state_file, workdir, env };
        models::merge_settings_env(&mut ctx);
        models::overlay_env(&mut ctx, crate::claude_profiles::settings_env(&self.paths.home, &profile).as_ref());
        ctx
    }

    /// Codex 自己的模型目录（第三方接口的“模型对应”里列这些）；Codex 没装、起不来时空的
    pub async fn codex_models_catalog(&self) -> Value {
        if crate::tools::detect(self.instances.shell()).await.codex.is_none() {
            return json!([]);
        }
        self.codex_catalog().await.unwrap_or_else(|_| json!([]))
    }

    /// 草稿页（新会话还没建）的模型菜单：`profile` 这个账号 / 配置（空 = 默认的那个）能用的模型，
    /// 加上上次在看看里选的（`last`，这个账号现在用不了的不给，见 model_memory.rs）。
    pub async fn draft_models(&self, agent: &str, profile: &str) -> Result<Value, LocalError> {
        let found = crate::tools::detect(self.instances.shell()).await;
        match agent {
            "claude" => {
                if found.claude.is_none() && crate::agents::claude_fallback().is_none() {
                    return Ok(json!({ "installed": false, "options": [] }));
                }
                use crate::claude_profiles as cp;
                let p = cp::get(&self.store, profile).unwrap_or_else(|| cp::for_instance(&self.store, ""));
                let (config_dir, state_file) = cp::config_paths(&self.paths.home, &p);
                let home = dirs::home_dir().unwrap_or_default();
                let mut ctx = models::Ctx { config_dir: config_dir.clone(), state_file, workdir: &home, env: HashMap::new() };
                models::merge_settings_env(&mut ctx);
                models::overlay_env(&mut ctx, cp::settings_env(&self.paths.home, &p).as_ref());
                let mut options = tokio::task::block_in_place(|| models::options(&ctx));
                let provider = self.claude_provider_models(&ctx, &p, &mut options).await;
                let opts: Vec<Value> = options.iter().map(|o| json!(o)).collect();
                let last = model_memory::get(&self.store, "claude", &p.id, &model_memory::claude_base(&config_dir)).and_then(|l| model_memory::usable(&l, &opts, screen::EFFORTS));
                Ok(json!({ "installed": true, "options": options, "provider": provider, "effort_setting": models::settings_effort(&ctx), "profile": p.id, "last": last }))
            }
            "codex" => {
                if found.codex.is_none() {
                    return Ok(json!({ "installed": false, "options": [] }));
                }
                use crate::codex_profiles as xp;
                let p = xp::get(&self.store, profile).unwrap_or_else(|| xp::for_instance(&self.store, ""));
                let (options, provider) = match self.codex_profile_models(&p).await {
                    Ok(v) => v,
                    Err(e) => return Ok(json!({ "installed": true, "options": [], "profile": p.id, "error": { "code": e.code, "params": e.params } })),
                };
                let opts = options.as_array().cloned().unwrap_or_default();
                let last = model_memory::get(&self.store, "codex", &p.id, &model_memory::codex_base(&p.home(&self.paths.home), &p))
                    .and_then(|l| model_memory::usable(&l, &opts, &codex_chat::EFFORTS));
                Ok(json!({ "installed": true, "options": options, "provider": provider, "profile": p.id, "last": last }))
            }
            "agy" => {
                if found.agy.is_none() && crate::agents::agy_fallback().is_none() {
                    return Ok(json!({ "installed": false, "options": [] }));
                }
                let p = crate::agy_profiles::get(&self.store, profile).unwrap_or_else(|| crate::agy_profiles::for_instance(&self.store, ""));
                let config = self.agy_draft_config(&p).await;
                let options = agy_chat::model_options(&config);
                let dir = crate::agy_profiles::account_dir(&self.paths.home, &p.id).join("antigravity-cli");
                let last = model_memory::get(&self.store, "agy", &p.id, &model_memory::agy_base(&dir))
                    .and_then(|l| model_memory::usable(&l, &options, agy_chat::EFFORTS));
                Ok(json!({ "installed": true, "options": options, "provider": null, "profile": p.id, "last": last }))
            }
            _ => Err(LocalError::invalid("agent", "one_of")),
        }
    }

    /// 草稿页点过模型菜单：这次的选择记下来（None = 选的默认，忘掉记住的）。会话起来后设模型时还会再记一次（setting）
    pub fn draft_remember(&self, agent: &str, profile: &str, model: Option<&str>, effort: Option<&str>) -> Result<(), LocalError> {
        let model = model.filter(|m| !m.is_empty() && *m != "default");
        let model_bad = model.is_some_and(|m| {
            if agent == "agy" {
                !agy_chat::valid_setting_value(m)
            } else {
                m.len() > 64 || !m.chars().all(|c| c.is_ascii_alphanumeric() || "._-[]:/".contains(c))
            }
        });
        if model_bad {
            return Err(LocalError::invalid("model", "invalid"));
        }
        let effort = effort.filter(|e| !e.is_empty());
        let (profile, base) = match agent {
            "claude" => {
                use crate::claude_profiles as cp;
                if effort.is_some_and(|e| !screen::EFFORTS.contains(&e)) {
                    return Err(LocalError::invalid("effort", "invalid"));
                }
                let p = cp::get(&self.store, profile).unwrap_or_else(|| cp::for_instance(&self.store, ""));
                let base = model_memory::claude_base(&cp::config_paths(&self.paths.home, &p).0);
                (p.id, base)
            }
            "codex" => {
                use crate::codex_profiles as xp;
                if effort.is_some_and(|e| !codex_chat::EFFORTS.contains(&e)) {
                    return Err(LocalError::invalid("effort", "invalid"));
                }
                let p = xp::get(&self.store, profile).unwrap_or_else(|| xp::for_instance(&self.store, ""));
                let base = model_memory::codex_base(&p.home(&self.paths.home), &p);
                (p.id, base)
            }
            "agy" => {
                if effort.is_some_and(|e| !agy_chat::valid_setting_value(e)) {
                    return Err(LocalError::invalid("effort", "invalid"));
                }
                let p = crate::agy_profiles::get(&self.store, profile).unwrap_or_else(|| crate::agy_profiles::for_instance(&self.store, ""));
                let dir = crate::agy_profiles::account_dir(&self.paths.home, &p.id).join("antigravity-cli");
                (p.id, model_memory::agy_base(&dir))
            }
            _ => return Err(LocalError::invalid("agent", "one_of")),
        };
        model_memory::set(&self.store, agent, &profile, model, effort, base);
        Ok(())
    }

    /// 模型菜单：Claude Code 的选项（`/model` 里的那些），加上第三方接口自己列出的模型。
    pub async fn models(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_codex(id) {
            return self.codex_models(id).await;
        }
        if self.is_agy(id) {
            return self.agy_models(id).await;
        }
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let workdir = PathBuf::from(&row.workdir);
        let ctx = self.model_ctx(id, &workdir).await;
        let mut options = tokio::task::block_in_place(|| models::options(&ctx));
        let profile = crate::claude_profiles::for_instance(&self.store, id);
        let provider = self.claude_provider_models(&ctx, &profile, &mut options).await;
        let effort_setting = models::settings_effort(&ctx);
        let inst = self.inst(id);
        let st = lock(&inst.st);
        Ok(json!({ "options": options, "provider": provider, "model": st.model, "actual_model": st.actual_model, "effort": st.effort, "effort_setting": effort_setting }))
    }

    /// 第三方接口自己列出的模型加进 `options`（列在“服务商的其他模型”），返回界面显示的服务商（官方接口时 null）
    async fn claude_provider_models(&self, ctx: &models::Ctx<'_>, profile: &crate::claude_profiles::Profile, options: &mut Vec<models::Opt>) -> Value {
        if profile.native_models {
            return json!({ "name": profile.name });
        }
        // 第三方接口：claude 进程环境里的地址（看看配置的接口也是这样传进去的）；读不到进程环境时用这个会话的配置
        let ours = profile.base_url.as_ref().filter(|_| crate::claude_profiles::launch_env(&self.paths.home, profile).is_some());
        let base = ctx.env.get("ANTHROPIC_BASE_URL").cloned().or_else(|| ours.cloned());
        let mut provider = Value::Null;
        if let Some(base) = base.filter(|b| !b.contains("api.anthropic.com")) {
            let ours = ours.filter(|u| u.trim_end_matches('/') == base.trim_end_matches('/')).map(|_| profile);
            // 没用到的那个变量启动时设成了空的（model.rs 的 claude_api_env / claude_api_key_env）
            let var = |k: &str| ctx.env.get(k).filter(|v| !v.is_empty()).cloned();
            let token = var("ANTHROPIC_AUTH_TOKEN").or_else(|| var("ANTHROPIC_API_KEY")).or_else(|| {
                ours.and_then(|p| std::fs::read_to_string(crate::claude_profiles::key_path(&self.paths.home, &p.id)).ok()).map(|k| k.trim().to_string())
            });
            if let Some(token) = token.filter(|t| !t.is_empty()) {
                let ids = models::provider_models(&format!("{}/v1/models?limit=1000", base.trim_end_matches('/')), &token).await;
                let extra = models::provider_options(options, &ids);
                options.extend(extra);
            }
            provider = json!({ "name": ours.map(|p| p.name.clone()) });
        }
        provider
    }

    /// 用量：上下文、这个会话累计的 token、订阅的 5 小时 / 7 天用量
    /// Codex 的托管工作树：能不能用、已有哪些（codex_worktree.rs）。其他工具没有。
    pub async fn worktrees(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Ok(json!({ "available": false, "items": [] }));
        }
        self.codex_worktrees(id).await
    }

    /// Codex：对话换到托管工作树里（`new` / `fork` / `open`）
    pub async fn worktree(&self, id: &str, mode: &str, root: Option<&str>) -> Result<Value, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        self.codex_worktree(id, mode, root).await
    }

    /// 重置卡。Codex：用量里已经带着（`reset_cards`），这里不用查；Claude Code（订阅账号）：在后台终端里查 `/limit-reset`，
    /// 见 [`crate::claude_resets::status`]。别的（第三方接口、agy）`{ state: "unsupported" }`
    pub async fn resets(&self, id: &str, force: bool) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_agy(id) || self.is_codex(id) {
            return Ok(json!({ "state": "unsupported" }));
        }
        let profile = crate::claude_profiles::for_instance(&self.store, id);
        if profile.kind != crate::claude_profiles::Kind::Official {
            return Ok(json!({ "state": "unsupported" }));
        }
        Ok(crate::claude_resets::status(self.instances.shell(), &self.paths.home, &profile, force).await)
    }

    /// 用一张重置卡：Codex 时 `card` 是卡的 id（空则由后端挑），Claude Code 时是种类（`fable`/`full`/`5-hour`/`weekly`/`legacy`）
    pub async fn use_reset(&self, id: &str, card: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_codex(id) {
            return self.codex_use_reset(id, Some(card).filter(|c| !c.is_empty())).await;
        }
        if self.is_agy(id) {
            return Err(LocalError::invalid("agent", "unsupported"));
        }
        let profile = crate::claude_profiles::for_instance(&self.store, id);
        if profile.kind != crate::claude_profiles::Kind::Official {
            return Err(LocalError::invalid("profile", "unsupported"));
        }
        Ok(crate::claude_resets::use_card(self.instances.shell(), &self.paths.home, &profile, card).await)
    }

    pub async fn usage(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        crate::assistant::check_profile(&self.store, &self.paths.home, id, self.inst(id).agent.launch())?;
        if self.is_agy(id) {
            return Ok(self.agy_usage(id));
        }
        if self.is_codex(id) {
            return self.codex_usage(id).await;
        }
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let workdir = PathBuf::from(&row.workdir);
        let inst = self.inst(id);
        self.poll(&inst).await;
        let totals = inst.tr.lock().await.as_ref().and_then(Reader::claude).map(|t| t.totals).unwrap_or_default();
        let (model, selected, context, version, reported) = {
            let st = lock(&inst.st);
            // Claude Code 按“请求的模型”算窗口、在 modelUsage 里也按它记（2.1.325 实测：第三方接口回复里写的是 glm-4.6，
            // modelUsage 的键和窗口还是 claude-opus-5-5 / 100 万），回复里的模型只是显示用
            let saved;
            let windows = if st.sdk.windows.is_empty() {
                saved = self.store.get::<HashMap<String, u64>>(&windows_key(id)).ok().flatten().unwrap_or_default();
                &saved
            } else {
                &st.sdk.windows
            };
            let reported = [st.model.as_deref(), st.actual_model.as_deref()].into_iter().flatten().find_map(|m| windows.get(&models::base_id(m)).copied());
            (st.actual_model.clone(), st.model.clone(), st.context, st.version.clone(), reported)
        };
        let profile = crate::claude_profiles::for_instance(&self.store, id);
        // 自动压缩点、关 1M、第三方的窗口都可能在进程环境、settings 的 env、看看的模型设置里设，按 Claude Code 的优先级合起来算
        let ctx = self.model_ctx(id, &workdir).await;
        // Claude Code 自己报的（对话模式每轮结束时）最准；没有时照它的算法、按请求的模型算（选的是完整模型 ID 时用它，
        // 别名、终端里不知道时用回复里的；回复里的不带 [1m]，按选的补上）
        let requested = selected.as_deref().filter(|m| m.contains('-')).or(model.as_deref());
        let model_1m = requested.map(|m| models::with_1m(m, selected.as_deref()));
        let (window, mut limits) = tokio::task::block_in_place(|| {
            let w = match reported {
                Some(w) => Some((w, models::WindowSource::Reported)),
                None => model_1m.as_deref().map(|m| models::window(&ctx, m)),
            };
            (w, models::limits(&ctx))
        });
        let (window, window_source) = (window.map(|w| w.0), window.map(|w| w.1));
        let compact = model_1m.as_deref().zip(window).map(|(m, w)| tokio::task::block_in_place(|| models::compact(&ctx, m, w)));
        // 订阅用量只读 Claude Code 自己的缓存；缓存没有或旧了，请它自己去取（第三方接口没有订阅用量）。
        // 一点都没有时等它取完再读，否则在后台取，下次来取就是新的
        // 第三方接口：服务商的套餐用量（认得的几家，见 provider_quota.rs），带着服务商的名字
        if profile.kind == crate::claude_profiles::Kind::Api {
            let r = crate::claude_profiles::api_usage(&self.paths.home, &profile).await;
            limits = r["limits"].clone();
        }
        if profile.kind == crate::claude_profiles::Kind::Official {
            let use_tui = crate::settings::Settings::load(&self.store).native_launch("claude");
            let stale_ms = if use_tui { crate::usage_tui::CACHE_TTL_MS } else { models::LIMITS_STALE_MS };
            let fetched = limits["fetched_at"].as_i64().unwrap_or(0);
            if crate::util::system_ms() - fetched > stale_ms {
                let shell = self.instances.shell().to_string();
                let dir = ctx.config_dir.clone();
                if use_tui {
                    let home = self.paths.home.clone();
                    let prof = profile.clone();
                    let refresh = async move {
                        let _ = crate::usage_tui::refresh_claude_limits(&shell, &home, &prof, false).await;
                    };
                    if limits.is_null() {
                        refresh.await;
                        limits = tokio::task::block_in_place(|| models::limits(&ctx));
                    } else {
                        tokio::spawn(refresh);
                    }
                } else {
                    let account = (profile.id != crate::claude_profiles::OFFICIAL).then(|| crate::claude_profiles::account_dir(&self.paths.home, &profile.id));
                    let cwd = self.paths.home.join("run").join("usage");
                    let refresh = async move { models::refresh_limits(&shell, &dir, account.as_deref(), &cwd).await };
                    if limits.is_null() {
                        refresh.await;
                        limits = tokio::task::block_in_place(|| models::limits(&ctx));
                    } else {
                        tokio::spawn(refresh);
                    }
                }
            }
        }
        // 订阅账号的邮箱（界面默认打码显示）；第三方接口返回供应商名字和种类
        let account = if profile.kind == crate::claude_profiles::Kind::Official {
            tokio::task::block_in_place(|| models::account(&ctx))
        } else {
            json!({ "name": profile.name, "kind": "api" })
        };
        Ok(json!({ "model": model, "context": context, "window": window, "window_source": window_source, "compact": compact, "totals": totals, "limits": limits, "version": version, "installed": crate::agent_update::installed_version("claude"), "account": account }))
    }

    /// 对话生成的文件（目前只有 Codex 生成的图片）
    pub fn files(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Ok(json!({ "items": [] }));
        }
        Ok(tokio::task::block_in_place(|| self.codex_files(id)))
    }

    /// 对话产出的文件（目前只有 Codex：新建、改过、提到过的本机文件）
    pub async fn artifacts(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Ok(json!({ "items": [] }));
        }
        Ok(self.codex_artifacts(id).await)
    }

    /// 要用户先处理的：待确认的 hook、还没登录（只有 Codex 有，见 `codex_chat::codex_setup`）
    pub async fn setup(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Ok(json!({ "hooks": [], "login_required": false }));
        }
        self.codex_setup(id).await
    }

    /// 信任或跳过界面上列出的 hook
    pub async fn hooks_answer(&self, id: &str, trust: bool, picked: &[(String, String)]) -> Result<(), LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        self.codex_hooks_answer(id, trust, picked).await
    }

    /// 产出的某个文件的路径：只认这段对话里出现过的
    pub async fn artifact_path(&self, id: &str, path: &str) -> Result<PathBuf, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Err(LocalError::not_found());
        }
        self.codex_artifact_path(id, path).await.ok_or_else(LocalError::not_found)
    }

    /// 对话生成的某个文件的路径（`files` 列出的那些）
    pub fn file_path(&self, id: &str, name: &str) -> Result<PathBuf, LocalError> {
        self.require(id)?;
        if !self.is_codex(id) {
            return Err(LocalError::not_found());
        }
        self.codex_file_path(id, name).ok_or_else(LocalError::not_found)
    }

    /// 权限规则、额外目录、MCP 服务器、hook：先按文件读；stream-json 的进程在跑时再加上它自己报的（`live`：
    /// 规则的说明和是否能改、MCP 的连接状态和工具、hook 列表，和终端里 /permissions、/mcp、/hooks 看到的一样）。
    /// 不为了看这一页起进程
    pub async fn config(self: &Arc<Self>, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_agy(id) {
            return self.agy_manage_config(id).await;
        }
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let workdir = PathBuf::from(&row.workdir);
        let (config_dir, state_file) = self.claude_paths(id);
        let ctx = models::Ctx { config_dir, state_file, workdir: &workdir, env: HashMap::new() };
        let mut out = tokio::task::block_in_place(|| models::config(&ctx));
        if self.is_sdk(id) {
            out["live"] = self.sdk_config_live(id).await.unwrap_or(Value::Null);
        }
        Ok(out)
    }

    /// 加 / 删一条权限规则或额外目录（写 settings 文件，见 [`models::edit_permission`]）
    pub fn config_edit(&self, id: &str, source: &str, list: &str, value: &str, add: bool) -> Result<(), LocalError> {
        self.require(id)?;
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let workdir = PathBuf::from(&row.workdir);
        let (config_dir, state_file) = self.claude_paths(id);
        let ctx = models::Ctx { config_dir, state_file, workdir: &workdir, env: HashMap::new() };
        models::edit_permission(&ctx, source, list, value, add)
    }

    /// MCP 服务器：开关（`toggle`）、重新连接（`reconnect`）、登录（`auth` / `callback` / `clear_auth`）。
    /// 只有 stream-json 的 Claude；进程没在跑时先起
    pub async fn mcp_op(self: &Arc<Self>, id: &str, name: &str, op: &str, enabled: bool, url: Option<&str>) -> Result<Value, LocalError> {
        if self.is_agy(id) {
            return match op {
                "toggle" => self.agy_mcp_toggle(id, name, enabled).await,
                _ => Err(LocalError::invalid("op", "invalid")),
            };
        }
        if !self.is_sdk(id) {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        self.sdk_mcp(id, name, op, enabled, url).await
    }

    /// /status
    pub async fn status_view(self: &Arc<Self>, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        if self.is_sdk(id) {
            self.sdk_status(id).await
        } else if self.is_codex(id) {
            self.codex_status(id).await
        } else if self.is_agy(id) {
            self.agy_status(id).await
        } else {
            Err(LocalError::new("CHAT_UNAVAILABLE"))
        }
    }

    /// /feedback
    pub async fn feedback(self: &Arc<Self>, id: &str, text: &str, transcript: bool) -> Result<Value, LocalError> {
        self.require(id)?;
        let text = text.trim();
        if text.is_empty() || text.len() > 20_000 {
            return Err(LocalError::invalid("text", "invalid"));
        }
        if self.is_sdk(id) {
            self.sdk_feedback(id, text, transcript).await
        } else if self.is_codex(id) {
            self.codex_feedback(id, text, transcript).await
        } else {
            Err(LocalError::new("CHAT_UNAVAILABLE"))
        }
    }

    /// OAuth 授权完成后浏览器跳到 `http://localhost:端口/…` 回调（CLI 在本机开的）。远程用浏览器时这个地址打不开：
    /// 用户把地址栏的网址贴回来，看看在本机替浏览器访问一次。只认本机回环地址
    pub async fn oauth_forward(&self, id: &str, url: &str) -> Result<(), LocalError> {
        self.require(id)?;
        if self.is_codex(id) {
            let st = self.codex_login_callback(self.codex_instance_hub(id), url).await?;
            if st.state == "failed" {
                return Err(LocalError::new("OAUTH_CALLBACK_FAILED"));
            }
            return Ok(());
        }
        forward_local_oauth_callback(url).await
    }

    /// 这个会话改过的文件：每个文件的增删行数（成功的 Edit / MultiEdit / Write）
    pub async fn changes(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        self.poll(&inst).await;
        let tr = inst.tr.lock().await;
        let Some(t) = tr.as_ref() else { return Ok(json!({ "files": [] })) };
        let items;
        let calls = match t {
            Reader::Claude(c) => c.tool_calls(),
            Reader::Other(r) => {
                items = r.items(0, r.len());
                transcript::tool_calls_in(&items)
            }
        };
        let mut files: Vec<(String, u64, u64, String)> = vec![];
        for c in calls {
            if !matches!(c.name, "Edit" | "MultiEdit" | "Write") {
                continue;
            }
            let Some(transcript::Body::ToolResult { is_error: false, extra, .. }) = c.result.map(|r| &r.body) else { continue };
            let Some(path) = c.input["file_path"].as_str() else { continue };
            let (add, del) = diff_stat(c.name, c.input, extra.as_ref());
            match files.iter_mut().find(|f| f.0 == path) {
                Some(f) => {
                    f.1 += add;
                    f.2 += del;
                    f.3 = c.ts.unwrap_or("").to_string();
                }
                None => files.push((path.to_string(), add, del, c.ts.unwrap_or("").to_string())),
            }
        }
        Ok(json!({ "files": files.iter().map(|(path, add, del, ts)| json!({ "path": path, "add": add, "del": del, "ts": ts })).collect::<Vec<_>>() }))
    }

    // ---------------- 额度用完 ----------------

    /// 额度用完时 Claude Code 弹的菜单（关掉了 autoContinueAtUsageLimit 时才有“等重置后自动继续”）：
    /// [`LIMIT_AUTO_AFTER`] 没人选就替用户选这一项，任务不会因为没人在电脑前一直停着。
    /// 不管有没有人开着对话页都要看（关着页面时没有抓屏），所以单独跑：每 2 秒看一眼，菜单不在了或者一直没出现就结束。
    fn guard_limit(self: &Arc<Self>, inst: &Arc<Inst>) {
        // stream-json 的会话没有菜单（看看自己等，见 `sdk_limit_wait`）
        if inst.agent.launch() != "claude" || inst.sdk.load(Ordering::Relaxed) || inst.limit_guard.swap(true, Ordering::SeqCst) {
            return;
        }
        let (me, inst) = (self.clone(), inst.clone());
        tokio::spawn(async move {
            let start = Instant::now();
            let mut seen: Option<Instant> = None;
            loop {
                let d = me.instances.screen(&inst.id).await.as_deref().and_then(|c| inst.agent.dialog(c)).filter(screen::Dialog::is_limit);
                match d {
                    Some(d) => {
                        // 没有“自动继续”这一项（例如已经在等）：留给人选
                        let Some(n) = d.limit_auto() else { break };
                        let first = *seen.get_or_insert_with(Instant::now);
                        {
                            let mut st = lock(&inst.st);
                            if st.limit_auto_at.is_none() {
                                st.limit_auto_at = Some(crate::util::system_ms() + LIMIT_AUTO_AFTER.as_millis() as i64);
                                Self::emit_status(&inst, &st);
                            }
                        }
                        if first.elapsed() >= LIMIT_AUTO_AFTER {
                            tracing::info!(id = %inst.id, option = %d.options[n].label, "额度用完的菜单没人选，替用户选“等重置后自动继续”");
                            if let Err(e) = me.dialog_choose(&inst.id, &d.title, &d.options[n].label, n, None).await {
                                tracing::warn!(code = %e.code, "没能替用户选“等重置后自动继续”");
                            }
                            break;
                        }
                    }
                    // 有人选过了，或者一直没出现
                    None if seen.is_some() || start.elapsed() >= LIMIT_MENU_WAIT => break,
                    None => {}
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            {
                let mut st = lock(&inst.st);
                if st.limit_auto_at.take().is_some() {
                    Self::emit_status(&inst, &st);
                }
            }
            inst.limit_guard.store(false, Ordering::SeqCst);
        });
    }

    // ---------------- TUI 上的选择框 ----------------

    /// 在界面上选了选择框的第 `index` 项：再抓一次屏，标题和选项数都对得上才按方向键移过去、回车。
    pub async fn dialog_choose(&self, id: &str, title: &str, label: &str, index: usize, text: Option<&str>) -> Result<(), LocalError> {
        self.require(id)?;
        if self.is_sdk(id) {
            return Err(LocalError::new("CHAT_SCREEN_CHANGED"));
        }
        let _session = self.instances.session_op(id).await;
        let agent = self.inst(id).agent;
        let d = self.instances.screen(id).await.as_deref().and_then(|c| agent.dialog(c)).ok_or_else(|| LocalError::new("CHAT_SCREEN_CHANGED"))?;
        if d.title != title || d.options.get(index).is_none_or(|o| !label.is_empty() && o.label != label) {
            return Err(LocalError::new("CHAT_SCREEN_CHANGED"));
        }
        // AskUserQuestion 的“Type something.”：光标移过去就是一个输入框，空着按回车 Claude Code 当成取消、这一轮停掉。
        // 一定要带上填的内容：移过去、打字、再回车
        let free = screen::is_free_text(&d.options[index].label);
        let text = text.map(|t| t.replace(['\r', '\n'], " ")).map(|t| t.trim().chars().take(2000).collect::<String>()).filter(|t| !t.is_empty());
        if free && text.is_none() {
            return Err(LocalError::invalid("text", "required"));
        }
        let key = if index > d.selected { "Down" } else { "Up" };
        for _ in 0..index.abs_diff(d.selected) {
            self.instances.send_keys(id, &[key]).await?;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        if index != d.selected {
            let current = self.instances.screen(id).await.as_deref().and_then(|c| agent.dialog(c))
                .ok_or_else(|| LocalError::new("CHAT_SCREEN_CHANGED"))?;
            if current.selected != index || current.title != d.title || current.options != d.options {
                return Err(LocalError::new("CHAT_SCREEN_CHANGED"));
            }
        }
        if let Some(t) = text.filter(|_| free) {
            tokio::time::sleep(Duration::from_millis(150)).await;
            self.type_text(id, &t).await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        self.instances.send_keys(id, &["Enter"]).await?;
        let inst = self.inst(id);
        lock(&inst.st).last_hook = None;
        Ok(())
    }

    /// 关掉选择框（Esc）
    pub async fn dialog_cancel(&self, id: &str) -> Result<(), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        if inst.sdk.load(Ordering::Relaxed) {
            return Ok(());
        }
        // 界面上的弹窗和状态可能慢一步：只要屏幕上真有选择框就按 Esc（没有选择框时不按：
        // 输入框空着时连按两次 Esc 会打开回退菜单）
        let modal = matches!(self.instances.screen(id).await.map(|s| inst.agent.classify(&s)), Some(Screen::Modal));
        if !modal {
            let mut st = lock(&inst.st);
            if st.other {
                (st.other_since, st.other) = (None, false);
                Self::emit_status(&inst, &st);
            }
            if st.phase == Phase::Tui {
                Self::set_phase(&inst, &mut st, Phase::Idle, None);
            }
            return Ok(());
        }
        self.instances.send_keys(id, &["Escape"]).await
    }

    // ---------------- 后台任务和子代理 ----------------

    /// “任务”面板：这个会话的子代理（`<会话>/subagents/agent-*.meta.json`）和后台命令
    /// （`run_in_background` 的 Bash，以及跑到一半转到后台的，见 [`transcript::moved_to_background`]）。
    pub async fn tasks(&self, id: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        self.poll(&inst).await;
        let (main, alive, live_shells, hooked_agents) = {
            let st = lock(&inst.st);
            let alive = st.phase != Phase::Detached;
            // 状态栏上的个数只在普通输入框时看得到
            let shells = matches!(st.phase, Phase::Idle | Phase::Running).then(|| st.background.iter().filter(|(_, k)| k == "shell").map(|(n, _)| *n as usize).sum::<usize>());
            (st.binding.as_ref().map(|b| b.transcript_path.clone()), alive, shells, st.agents.clone())
        };
        let Some(main) = main else { return Ok(json!({ "agents": [], "shells": [] })) };
        let tr = inst.tr.lock().await;
        let Some(t) = tr.as_ref().and_then(Reader::claude) else { return Ok(json!({ "agents": [], "shells": [] })) };
        let calls = t.tool_calls();
        let now = time::OffsetDateTime::now_utc();
        let age = |ts: Option<&str>| ts.and_then(|s| time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()).map(|t| (now - t).whole_seconds());

        let mut shells: Vec<Value> = vec![];
        for c in calls.iter().filter(|c| c.is_background_shell()) {
            let note = t.notes.get(c.id);
            let failed = matches!(c.result.map(|r| &r.body), Some(transcript::Body::ToolResult { is_error: true, .. }));
            let state = match (note, failed) {
                (Some(n), _) => n.status.clone(),
                (None, true) => "failed".into(),
                (None, false) => "running".into(),
            };
            shells.push(json!({
                "tool_use_id": c.id,
                "command": c.input["command"].as_str().map(|s| s.chars().take(500).collect::<String>()),
                "description": c.input["description"],
                "started": c.ts,
                "state": state,
                "summary": note.map(|n| &n.summary),
                "age": age(c.ts),
            }));
        }
        // 没有结束通知的不一定还在跑（claude 重启过、通知还没写进来）：和状态栏上的个数对一下，多出来的算已经结束（旧的先算）
        let running: Vec<usize> = shells.iter().enumerate().filter(|(_, s)| s["state"] == "running").map(|(i, _)| i).collect();
        let keep = if !alive { 0 } else { live_shells.unwrap_or(running.len()) };
        for &i in running.iter().take(running.len().saturating_sub(keep)) {
            // 刚启动的命令，状态栏可能还没更新
            if shells[i]["age"].as_i64().is_none_or(|a| a > 5) {
                shells[i]["state"] = json!("ended");
            }
        }

        let by_tool: HashMap<&str, &transcript::ToolCall> = calls.iter().map(|c| (c.id, c)).collect();
        let dir = main.with_extension("").join("subagents");
        let mut metas: Vec<(std::time::SystemTime, PathBuf, Value)> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        let name = p.file_name()?.to_str()?;
                        let aid = name.strip_prefix("agent-")?.strip_suffix(".meta.json")?;
                        let jsonl = dir.join(format!("agent-{aid}.jsonl"));
                        let modified = std::fs::metadata(&jsonl).or_else(|_| e.metadata()).and_then(|m| m.modified()).ok()?;
                        let meta: Value = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
                        Some((modified, jsonl, meta))
                    })
                    .collect()
            })
            .unwrap_or_default();
        metas.sort_by_key(|m| std::cmp::Reverse(m.0));
        metas.truncate(40);
        let mut cache = inst.agents.lock().await;
        let mut agents: Vec<Value> = vec![];
        for (modified, jsonl, meta) in metas {
            let aid = jsonl.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("agent-")).unwrap_or("").to_string();
            let sub = cache.entry(jsonl.clone()).or_insert_with(|| Transcript::subagent(jsonl.clone()));
            let _ = tokio::task::block_in_place(|| sub.poll());
            let sub_calls = sub.tool_calls();
            let last = sub.items(sub.len().saturating_sub(1), sub.len()).pop();
            let (last_tool, last_text, finished_reply) = match last.as_ref().map(|i| &i.body) {
                Some(transcript::Body::Assistant { blocks, .. }) => {
                    let tool = blocks.iter().rev().find_map(|b| match b {
                        transcript::Block::ToolUse { name, input, .. } => Some(json!({ "name": name, "input": slim_input(input) })),
                        _ => None,
                    });
                    let text = blocks.iter().rev().find_map(|b| match b {
                        transcript::Block::Text { text, .. } => Some(text.chars().take(300).collect::<String>()),
                        _ => None,
                    });
                    let done = tool.is_none() && text.is_some();
                    (tool, text, done)
                }
                _ => (sub_calls.last().map(|c| json!({ "name": c.name, "input": slim_input(c.input) })), None, false),
            };
            // 新版 Claude Code 的子代理用 SubagentHandback 工具交回最终报告：调了就是做完了
            let handback = sub_calls.last().filter(|c| c.name == HANDBACK);
            let finished_reply = finished_reply || handback.is_some();
            let last_text = last_text.or_else(|| handback.and_then(|c| handback_text(c.input)));
            // 界面上显示报告，不显示“SubagentHandback”这一步
            let last_tool = if handback.is_some() { None } else { last_tool };
            let tool_id = meta["toolUseId"].as_str().unwrap_or("");
            let call = by_tool.get(tool_id);
            let note = t.notes.get(tool_id);
            let background = meta["requestShape"] == "background" || call.is_some_and(|c| c.input["run_in_background"] == true);
            let state = if meta["stoppedByUser"] == true || note.is_some_and(|n| n.status == "killed") {
                "stopped"
            } else if note.is_some_and(|n| n.status == "failed") {
                "failed"
            } else if meta["finished"] == true || note.is_some() || finished_reply || (!background && call.is_some_and(|c| c.result.is_some())) {
                // 看得出已经结束的，不管 hook 怎么说（额度用完等情况下 SubagentStop 不会来）
                "done"
            } else if hooked_agents.contains(&aid) {
                "running"
            } else if !alive {
                "ended"
            } else {
                "running"
            };
            let started = call.and_then(|c| c.ts).map(String::from).or_else(|| sub.items(0, 1).first().and_then(|i| i.ts.clone()));
            let updated = modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            let effort = meta["effort"]
                .as_str()
                .or_else(|| meta["effortLevel"].as_str())
                .or_else(|| call.and_then(|c| c.input["effort"].as_str().or_else(|| c.input["reasoning_effort"].as_str())));
            agents.push(json!({
                "id": aid,
                "type": meta["agentType"],
                "description": meta["description"].as_str().or_else(|| call.and_then(|c| c.input["description"].as_str())),
                "model": meta["model"],
                "effort": effort,
                "tool_use_id": tool_id,
                "background": background,
                "worktree": meta["worktreePath"],
                "state": state,
                "started": started,
                "updated": updated,
                "steps": sub_calls.len(),
                "last_tool": last_tool,
                "last_text": last_text,
                "summary": note.map(|n| &n.summary),
            }));
        }
        // 这次没列出来的（太旧了）不再跟读
        let listed: HashSet<PathBuf> = agents.iter().filter_map(|a| a["id"].as_str()).map(|a| dir.join(format!("agent-{a}.jsonl"))).collect();
        cache.retain(|p, _| listed.contains(p));
        // 运行中的排前面，其余按开始时间新的在前（列表已经按最后修改时间排过）
        agents.sort_by_key(|a| a["state"] != "running");
        // 状态栏上说在跑、这段对话记录里却找不到的（子代理启动的、/clear 之前启动的）：告诉界面有几个
        let listed = shells.iter().filter(|s| s["state"] == "running").count();
        let unlisted = if alive { live_shells.unwrap_or(0).saturating_sub(listed) } else { 0 };
        // 它们是哪几条：从进程表里找（claude 下面包了一层的 shell），列出来、可以停
        let others = if unlisted > 0 {
            let known: HashSet<&str> = calls
                .iter()
                .filter(|c| c.name == "Bash" && (c.result.is_none() || shells.iter().any(|s| s["tool_use_id"] == c.id && s["state"] == "running")))
                .filter_map(|c| c.input["command"].as_str().map(str::trim))
                .collect();
            let known: HashSet<String> = known.into_iter().map(String::from).collect();
            drop(cache);
            drop(tr);
            self.unlisted_shells(id, &known, unlisted).await
        } else {
            vec![]
        };
        let others: Vec<Value> = others.into_iter().map(|(cmd, age)| json!({ "command": cmd.chars().take(500).collect::<String>(), "age": age })).collect();
        Ok(json!({ "agents": agents, "shells": shells, "unlisted_shells": unlisted, "unlisted": others }))
    }

    /// 状态栏上算着、对话记录里没有的后台命令：claude 下面正在跑、不是记录里那些的 shell，老的在前，最多 `n` 条
    async fn unlisted_shells(&self, id: &str, known: &HashSet<String>, n: usize) -> Vec<(String, Option<u64>)> {
        let Some(pane) = self.instances.pane(id).await else { return vec![] };
        let mut all = tokio::task::spawn_blocking(move || crate::proctree::claude_shells(pane.pid)).await.unwrap_or_default();
        all.retain(|(cmd, _)| !known.contains(cmd.trim()));
        // 前台正在跑的是刚启动的：老的才是后台的
        all.sort_by_key(|(_, age)| std::cmp::Reverse(age.unwrap_or(0)));
        all.truncate(n);
        all
    }

    /// 后台命令的输出（最后 32 KB）。输出文件的路径来自 transcript，不接受界面传路径。
    pub async fn task_output(&self, id: &str, tool: &str) -> Result<Value, LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        let tr = inst.tr.lock().await;
        let t = tr.as_ref().and_then(Reader::claude).ok_or_else(LocalError::not_found)?;
        let from_result = || {
            t.tool_calls().into_iter().find(|c| c.id == tool).and_then(|c| match c.result.map(|r| &r.body) {
                Some(transcript::Body::ToolResult { content, .. }) => output_path_in(content),
                _ => None,
            })
        };
        let path = t.notes.get(tool).and_then(|n| n.output_file.clone()).or_else(from_result).map(PathBuf::from).ok_or_else(LocalError::not_found)?;
        drop(tr);
        if !valid_output_path(&path) {
            return Err(LocalError::not_found());
        }
        const LIMIT: u64 = 32 * 1024;
        let (text, size) = tokio::task::block_in_place(|| -> std::io::Result<(String, u64)> {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = std::fs::File::open(&path)?;
            let size = f.metadata()?.len();
            f.seek(SeekFrom::Start(size.saturating_sub(LIMIT)))?;
            let mut buf = vec![];
            f.take(LIMIT).read_to_end(&mut buf)?;
            Ok((String::from_utf8_lossy(&buf).into_owned(), size))
        })
        .map_err(|_| LocalError::not_found())?;
        Ok(json!({ "text": text, "size": size, "truncated": size > LIMIT }))
    }

    /// 停止一个后台任务：和在终端里一样，输入框里按 ↓ 选中状态栏上的任务、回车打开列表，选中这一项按 x。
    /// 每一步都抓屏核对，对不上就按 Esc 退出来、交给终端。
    /// `tool` 为空时停的是对话记录里没有的（`command` 是 [`Self::tasks`] 列出来的那条）。
    pub async fn stop_task(&self, id: &str, tool: &str, command: Option<&str>) -> Result<(), LocalError> {
        self.require(id)?;
        let inst = self.inst(id);
        // Codex：`tool` 是 app-server 列出来的后台命令（资源看板上停的）
        if self.is_codex(id) {
            if tool.is_empty() {
                return Err(LocalError::not_found());
            }
            return self.codex_stop_bg(id, tool).await;
        }
        if inst.sdk.load(Ordering::Relaxed) {
            if tool.is_empty() {
                return Err(LocalError::not_found());
            }
            return self.sdk_stop_task(id, tool).await;
        }
        if !matches!(lock(&inst.st).phase, Phase::Idle | Phase::Running) {
            return Err(LocalError::new("CHAT_BUSY"));
        }
        let label = if let Some(cmd) = command.filter(|_| tool.is_empty()) {
            // 只认 claude 下面确实在跑的
            let pane = self.instances.pane(id).await.ok_or_else(LocalError::not_found)?;
            let live = tokio::task::spawn_blocking(move || crate::proctree::claude_shells(pane.pid)).await.unwrap_or_default();
            let c = live.into_iter().find(|(c, _)| c.chars().take(500).eq(cmd.chars())).ok_or_else(LocalError::not_found)?.0;
            c.lines().next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            let tr = inst.tr.lock().await;
            let t = tr.as_ref().and_then(Reader::claude).ok_or_else(LocalError::not_found)?;
            let calls = t.tool_calls();
            let c = calls.iter().find(|c| c.id == tool).ok_or_else(LocalError::not_found)?;
            let text = if c.name == "Bash" { c.input["command"].as_str() } else { c.input["description"].as_str() };
            text.unwrap_or("").lines().next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
        };
        if label.is_empty() {
            return Err(LocalError::not_found());
        }
        self.ready_for_keys(id).await?;
        self.hold(id, true);
        let r = self.stop_task_keys(id, &label).await;
        // 不管成没成，都回到普通输入框：只在后台任务的列表、详情还开着时按 Esc。
        // 别的界面不乱按：输入框上连按两下 Esc 会打开 Claude Code 的“回退到之前的消息”
        for _ in 0..3 {
            let Some(scr) = self.instances.screen(id).await else { break };
            let open = screen::task_list(&scr).is_some() || screen::task_details(&scr).is_some();
            if !open || matches!(inst.agent.classify(&scr), Screen::Input { .. }) {
                break;
            }
            let _ = self.instances.send_keys(id, &["Escape"]).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        self.hold(id, false);
        r
    }

    async fn stop_task_keys(&self, id: &str, label: &str) -> Result<(), LocalError> {
        let wait = |ms| tokio::time::sleep(Duration::from_millis(ms));
        let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        // 列表里长的会被截断：比开头
        let head: String = label.chars().take(24).collect();
        let changed = || LocalError::new("CHAT_SCREEN_CHANGED");
        self.instances.send_keys(id, &["Down"]).await?;
        wait(400).await;
        let scr = self.instances.screen(id).await.unwrap_or_default();
        if !screen::tasks_focused(&scr) {
            return Err(changed());
        }
        self.instances.send_keys(id, &["Enter"]).await?;
        wait(700).await;
        let scr = self.instances.screen(id).await.unwrap_or_default();
        if let Some(cmd) = screen::task_details(&scr) {
            if !norm(&cmd).starts_with(&head) {
                return Err(changed());
            }
        } else {
            let (rows, mut sel) = screen::task_list(&scr).ok_or_else(changed)?;
            let target = rows.iter().position(|r| norm(r).starts_with(&head)).ok_or_else(changed)?;
            while sel != target {
                self.instances.send_keys(id, &[if target > sel { "Down" } else { "Up" }]).await?;
                wait(150).await;
                let scr = self.instances.screen(id).await.unwrap_or_default();
                let (_, now) = screen::task_list(&scr).ok_or_else(changed)?;
                if now == sel {
                    return Err(changed());
                }
                sel = now;
            }
        }
        self.instances.send_keys(id, &["x"]).await?;
        wait(500).await;
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
pub struct PermissionAnswer {
    pub id: u64,
    pub decision: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub answers: Option<Value>,
}

/// MCP 服务要用户填表、或者打开网址（elicitation，Claude Code 的 `elicitation` 控制请求、Codex 的
/// `mcpServer/elicitation/request`）：界面上显示的样子。`schema` 是 MCP 的 `requestedSchema`（扁平的 properties），
/// `order` 是字段顺序（Claude Code 给；没有就按 schema 里的）。
pub(crate) fn elicitation_view(message: &str, mode: &str, url: Option<&str>, schema: &Value, order: Option<&Value>, title: Option<&str>) -> Value {
    let order: Vec<Value> = match order.and_then(Value::as_array) {
        Some(a) => a.clone(),
        None => schema["properties"].as_object().map(|m| m.keys().map(|k| json!(k)).collect()).unwrap_or_default(),
    };
    json!({ "message": message, "mode": if mode == "url" { "url" } else { "form" }, "url": url, "schema": schema, "order": order, "title": title })
}

/// 界面的回答 → MCP 的 ElicitResult（`{action, content}`，两边一样）
pub(crate) fn elicitation_result(req: &PermissionAnswer) -> Result<Value, LocalError> {
    Ok(match req.decision.as_str() {
        "accept" => json!({ "action": "accept", "content": req.answers.clone().filter(Value::is_object).unwrap_or_else(|| json!({})) }),
        "deny" | "decline" => json!({ "action": "decline" }),
        "cancel" => json!({ "action": "cancel" }),
        _ => return Err(LocalError::invalid("decision", "invalid")),
    })
}

fn validate_terminal_text(text: &str) -> Result<(), LocalError> {
    if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t')) {
        return Err(LocalError::invalid("text", "invalid"));
    }
    Ok(())
}

/// `!` 开头的消息（终端里 Claude Code 的命令模式）：要跑的命令。`!!`、只有 `!` 的不算
pub(crate) fn bang_command(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('!')?;
    if rest.starts_with('!') {
        return None;
    }
    let cmd = rest.trim();
    (!cmd.is_empty()).then_some(cmd)
}

/// 命令模式的输出最多留多少字（和终端里一样，太长的截掉中间）
const BANG_MAX: usize = 30_000;
/// 命令模式的命令最多跑多久
const BANG_WAIT: Duration = Duration::from_secs(10 * 60);

/// 截掉中间，留头尾
fn clip_middle(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max / 2).collect();
    let tail: String = s.chars().skip(n - max / 2).collect();
    format!("{head}\n… [{} characters truncated] …\n{tail}", n - max)
}

/// 在会话的工作目录里用会话的 shell 跑一条命令（命令模式）：返回 (stdout, stderr)，退出码不是 0 时写进 stderr 末尾。
/// `stop` 被通知（点了停止）或超过 [`BANG_WAIT`] 时结束它。
pub(crate) async fn run_bang(store: &Store, row: &crate::store::InstanceRow, cmd: &str, stop: Arc<tokio::sync::Notify>) -> (String, String) {
    let shell = match crate::shells::resolve(&row.shell, &crate::settings::Settings::load(store).default_shell) {
        Ok(s) => s,
        Err(e) => return (String::new(), format!("{e:?}")),
    };
    let mut c = tokio::process::Command::new(&shell.program);
    match shell.family {
        crate::shells::Family::Posix => c.args(["-l", "-c", cmd]),
        crate::shells::Family::Pwsh => c.args(["-NoLogo", "-NonInteractive", "-Command", cmd]),
        crate::shells::Family::Cmd => c.args(["/D", "/C", cmd]),
        // nu 和认不出的 shell：都按 `-c 命令`
        crate::shells::Family::Nu | crate::shells::Family::Other => c.args(["-c", cmd]),
    };
    if let Some(env) = codex_app::user_env(&shell.program).await {
        c.envs(env);
    }
    c.current_dir(&row.workdir).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let r = tokio::select! {
        r = tokio::time::timeout(BANG_WAIT, c.output()) => r,
        _ = stop.notified() => return (String::new(), "Interrupted by user".into()),
    };
    match r {
        Ok(Ok(o)) => {
            let mut err = String::from_utf8_lossy(&o.stderr).trim_end().to_string();
            if !o.status.success() {
                let code = o.status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
                err = format!("{err}{}Exit code {code}", if err.is_empty() { "" } else { "\n" });
            }
            (clip_middle(String::from_utf8_lossy(&o.stdout).trim_end(), BANG_MAX), clip_middle(&err, BANG_MAX))
        }
        Ok(Err(e)) => (String::new(), e.to_string()),
        Err(_) => (String::new(), format!("Command timed out after {} minutes", BANG_WAIT.as_secs() / 60)),
    }
}

/// PreToolUse hook 的答复：`allow` 不再走 Claude Code 自己的权限确认，`deny` 时 Claude 会看到理由
fn pre_tool_use(decision: &str, reason: &str) -> String {
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": decision, "permissionDecisionReason": reason } }).to_string()
}

/// 按收到的 prompt 找子代理的 transcript（新的优先）。prompt 在参数里可能被截断过，只比开头。
/// 子代理交回最终报告用的工具
const HANDBACK: &str = "SubagentHandback";

/// SubagentHandback 的报告正文：输入里最长的字符串字段
fn handback_text(input: &Value) -> Option<String> {
    let s = input.as_object()?.values().filter_map(Value::as_str).max_by_key(|s| s.len())?;
    Some(s.chars().take(300).collect())
}

fn find_subagent(dir: &Path, prompt: &str) -> Option<PathBuf> {
    use std::io::BufRead;
    let head: String = prompt.chars().take(300).collect();
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|p| Some((std::fs::metadata(&p).and_then(|m| m.modified()).ok()?, p)))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.into_iter().take(200).map(|(_, p)| p).find(|p| {
        let Ok(f) = std::fs::File::open(p) else { return false };
        let mut first = String::new();
        if std::io::BufReader::new(f).read_line(&mut first).is_err() {
            return false;
        }
        let v: Value = serde_json::from_str(&first).unwrap_or_default();
        let content = &v["message"]["content"];
        let text = content.as_str().map(String::from).or_else(|| content.as_array().and_then(|a| a.iter().find_map(|b| b["text"].as_str().map(String::from)))).unwrap_or_default();
        !head.is_empty() && text.starts_with(&head)
    })
}

/// 输入框里显示的内容是不是送进去的那段（只比开头，不算空白：折行、续行的缩进都会变）
/// `2.1.310` 这样的版本号不低于 `min`（认不出来的当作够新）
pub(crate) fn version_at_least(v: &str, min: (u32, u32, u32)) -> bool {
    let mut it = v.trim().split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>());
    match (it.next(), it.next(), it.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) => (a, b, c) >= min,
        _ => true,
    }
}

fn typed_ok(shown: &str, sent: &str) -> bool {
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).take(24).collect::<String>();
    let (shown, sent) = (squash(shown), squash(sent));
    sent.is_empty() || shown.starts_with(&sent)
}

/// 工具参数里只留卡片摘要用得上的几个字段
fn slim_input(input: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in ["command", "description", "file_path", "notebook_path", "path", "pattern", "url", "query", "prompt", "subagent_type"] {
        if let Some(s) = input[k].as_str() {
            out.insert(k.into(), json!(s.chars().take(200).collect::<String>()));
        }
    }
    Value::Object(out)
}

/// 后台命令的工具结果里写着输出文件：`… Output is being written to: /tmp/claude-0/…/tasks/b95azumrm.output. …`
fn output_path_in(content: &str) -> Option<String> {
    let rest = &content[content.find("written to: ")? + "written to: ".len()..];
    let end = rest.find(".output")? + ".output".len();
    Some(rest[..end].trim().to_string())
}

/// 后台命令的输出文件只能是 `…/tasks/<任务>.output`
fn valid_output_path(p: &Path) -> bool {
    p.is_absolute()
        && p.extension().is_some_and(|e| e == "output")
        && p.parent().and_then(|d| d.file_name()).is_some_and(|n| n == "tasks")
        && !p.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// transcript 只能是 `…/projects/<项目>/<session>.jsonl`：防止借伪造的 hook 读任意文件（hook 本身还要令牌）。
fn valid_transcript_path(p: &Path) -> bool {
    p.is_absolute()
        && p.extension().is_some_and(|e| e == "jsonl")
        && p.parent().and_then(|d| d.parent()).and_then(|d| d.file_name()).is_some_and(|n| n == "projects")
        && !p.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// 面板里的 AI 工具：没在运行时 None；在运行时 `Some(是不是带着看看的 hooks 启动的)`，看不出来为 `Some(None)`。
///
/// 一般看前台命令是不是 shell 就行；psmux（Windows）报的是最近启动的子进程，Codex 跑命令、跑 hook 时
/// 会报成 `powershell`，所以有进程名的工具（[`Agent::process_names`]）再看面板进程底下有没有它，顺便看它的命令行参数。
fn agent_state(agent: &dyn Agent, pane: &crate::instances::Pane) -> Option<Option<bool>> {
    let names = agent.process_names();
    if names.is_empty() {
        return (!is_shell(&pane.command)).then_some(None);
    }
    match tokio::task::block_in_place(|| find_under(pane.pid, names)) {
        Some(args) => Some(agent.launched_with_hooks(&args)),
        None => (!is_shell(&pane.command)).then_some(None),
    }
}

/// `root` 的子孙里叫这些名字的进程（不分大小写，不带 `.exe`）：返回它的命令行参数
fn find_under(root: u32, names: &[&str]) -> Option<Vec<String>> {
    proc_under(root, names).map(|(args, _)| args)
}

/// 同 [`find_under`]，另外给出进程的启动时间（毫秒）
fn proc_under(root: u32, names: &[&str]) -> Option<(Vec<String>, i64)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let root = Pid::from_u32(root);
    let pid = sys.processes().values().find_map(|p| {
        let name = p.name().to_string_lossy().to_ascii_lowercase();
        if !names.contains(&exe_stem(&name)) {
            return None;
        }
        let mut cur = p.parent();
        for _ in 0..32 {
            match cur {
                Some(pid) if pid == root => return Some(p.pid()),
                Some(pid) => cur = sys.process(pid).and_then(|x| x.parent()),
                None => return None,
            }
        }
        None
    })?;
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), false, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    let p = sys.process(pid)?;
    Some((p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect(), p.start_time() as i64 * 1000))
}

/// 终端里以前的那个 Claude Code / Codex 用的是哪段对话（命令行里没有会话号、看看也没记着时）：这个文件夹里
/// 没被别的终端接着的对话中，正在写的、或者在它启动之后还更新过的，取最近的一段。都没有说明它开着还没聊过，返回 None。
async fn guess_conversation(store: &crate::store::Store, id: &str, workdir: &str, agent: &str, started_ms: i64) -> Option<String> {
    let taken: HashSet<String> = store.instances().ok()?.iter().filter(|r| r.id != id).filter_map(|r| binding(store, &r.id)).map(|b| b.session_id).collect();
    let q = crate::history::Query { workdir: Some(workdir.to_string()), agent: Some(agent.to_string()), limit: Some(20), ..Default::default() };
    crate::history::list(q).await.into_iter().filter(|c| !taken.contains(&c.id)).find(|c| c.live || c.updated_ms >= started_ms).map(|c| c.id)
}

/// 一次改动的增删行数：有 Claude Code 给的 structuredPatch 就数它，没有就按参数估
fn diff_stat(name: &str, input: &Value, extra: Option<&Value>) -> (u64, u64) {
    let lines = |s: &str| if s.is_empty() { 0 } else { s.lines().count() as u64 };
    if let Some(hunks) = extra.and_then(|e| e["structuredPatch"].as_array()).filter(|h| !h.is_empty()) {
        let (mut add, mut del) = (0, 0);
        for l in hunks.iter().flat_map(|h| h["lines"].as_array().into_iter().flatten()).filter_map(Value::as_str) {
            if l.starts_with('+') {
                add += 1;
            } else if l.starts_with('-') {
                del += 1;
            }
        }
        return (add, del);
    }
    match name {
        "Write" => (lines(input["content"].as_str().unwrap_or("")), 0),
        "Edit" => (lines(input["new_string"].as_str().unwrap_or("")), lines(input["old_string"].as_str().unwrap_or(""))),
        _ => input["edits"].as_array().into_iter().flatten().fold((0, 0), |(a, d), e| (a + lines(e["new_string"].as_str().unwrap_or("")), d + lines(e["old_string"].as_str().unwrap_or("")))),
    }
}

/// 进程名去掉 `.exe` 及后面的部分。Windows 上 Claude Code 自己更新时，会把正在运行的程序改名成
/// `claude.exe.old.<时间>.<进程号>`（新版本放到 `claude.exe`），这个进程还在跑，名字已经变了；
/// 只去掉结尾的 `.exe` 就认不出它，对话界面会以为 Claude Code 退出了。
fn exe_stem(name: &str) -> &str {
    match name.find(".exe") {
        Some(i) => &name[..i],
        None => name,
    }
}

/// 面板前台是 shell：claude 没在运行。
pub(crate) fn is_shell(command: &str) -> bool {
    let name = command.rsplit(['/', '\\']).next().unwrap_or("").trim_start_matches('-').to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    matches!(name, "bash" | "zsh" | "fish" | "sh" | "dash" | "ksh" | "mksh" | "tcsh" | "csh" | "nu" | "pwsh" | "powershell" | "cmd" | "login" | "")
}

fn screen_plain(line: &str) -> String {
    let mut out = String::new();
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for p in it.by_ref() {
                    if p.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// OAuth 授权完成后浏览器跳到 `http://localhost:端口/…` 或 `http://127.0.0.1:端口/…` 回调（CLI 在本机开的）。
/// 远程用浏览器时这个地址打不开：用户把地址栏的网址贴回来，看看在本机替浏览器访问一次。只认本机回环地址。
pub async fn forward_local_oauth_callback(url: &str) -> Result<(), LocalError> {
    let u = reqwest::Url::parse(url.trim()).map_err(|_| LocalError::invalid("url", "invalid"))?;
    let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]" | "::1"));
    if u.scheme() != "http" || !local || u.port().is_none() {
        return Err(LocalError::invalid("url", "not_local_callback"));
    }
    let c = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| LocalError::from(anyhow::Error::from(e)))?;
    let mut res = c.get(u.clone()).send().await;
    // 部分系统（如 WSL/Linux）localhost 优先解析到 ::1，但回调服务仅监听 127.0.0.1：连接失败时回退 127.0.0.1 重试一次
    if res.is_err() && u.host_str() == Some("localhost") {
        let mut fallback = u;
        if fallback.set_host(Some("127.0.0.1")).is_ok() {
            res = c.get(fallback).send().await;
        }
    }
    let r = res.map_err(|_| LocalError::new("OAUTH_CALLBACK_FAILED"))?;
    if r.status().is_client_error() || r.status().is_server_error() {
        return Err(LocalError::new("OAUTH_CALLBACK_FAILED"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    mod parity {
        use super::super::*;

        #[test]
        fn bang_command_parses() {
            assert_eq!(bang_command("!ls -la"), Some("ls -la"));
            assert_eq!(bang_command("!  git status "), Some("git status"));
            assert_eq!(bang_command("!"), None);
            assert_eq!(bang_command("!!"), None);
            assert_eq!(bang_command("!!ls"), None);
            assert_eq!(bang_command("ls"), None);
        }

        #[test]
        fn elicitation_answers() {
            let ans = |d: &str, a: Option<Value>| PermissionAnswer { id: 1, decision: d.into(), message: None, answers: a };
            assert_eq!(elicitation_result(&ans("accept", Some(json!({"n": 1})))).unwrap(), json!({"action": "accept", "content": {"n": 1}}));
            assert_eq!(elicitation_result(&ans("accept", None)).unwrap(), json!({"action": "accept", "content": {}}));
            assert_eq!(elicitation_result(&ans("deny", None)).unwrap(), json!({"action": "decline"}));
            assert_eq!(elicitation_result(&ans("cancel", None)).unwrap(), json!({"action": "cancel"}));
            assert!(elicitation_result(&ans("allow", None)).is_err());
            let v = elicitation_view("pick", "form", None, &json!({"properties": {"a": {"type": "string"}}}), None, None);
            assert_eq!(v["order"], json!(["a"]));
            assert_eq!(elicitation_view("go", "url", Some("https://x"), &Value::Null, None, None)["mode"], "url");
        }
    }

    mod config_edit {
        use super::super::*;

        #[test]
        fn rules_and_dirs_roundtrip() {
            let tmp = tempfile::tempdir().unwrap();
            let wd = tmp.path().join("proj");
            std::fs::create_dir_all(wd.join(".claude")).unwrap();
            std::fs::write(wd.join(".claude/settings.local.json"), r#"{"model":"x","permissions":{"deny":["Read(.env)"]}}"#).unwrap();
            let ctx = models::Ctx { config_dir: tmp.path().join("cfg"), state_file: tmp.path().join("state.json"), workdir: &wd, env: HashMap::new() };
            models::edit_permission(&ctx, "local", "allow", "Bash(ls:*)", true).unwrap();
            models::edit_permission(&ctx, "local", "allow", "Bash(ls:*)", true).unwrap();
            models::edit_permission(&ctx, "local", "additionalDirectories", "/tmp/x", true).unwrap();
            models::edit_permission(&ctx, "user", "ask", "WebFetch", true).unwrap();
            let v = models::config(&ctx);
            let rules: Vec<_> = v["rules"].as_array().unwrap().iter().map(|r| format!("{}:{}:{}", r["source"].as_str().unwrap(), r["kind"].as_str().unwrap(), r["rule"].as_str().unwrap())).collect();
            assert_eq!(rules, ["user:ask:WebFetch", "local:allow:Bash(ls:*)", "local:deny:Read(.env)"]);
            assert_eq!(v["dirs"], json!([{ "path": "/tmp/x", "source": "local" }]));
            let raw: Value = serde_json::from_slice(&std::fs::read(wd.join(".claude/settings.local.json")).unwrap()).unwrap();
            assert_eq!(raw["model"], "x");
            models::edit_permission(&ctx, "local", "deny", "Read(.env)", false).unwrap();
            assert_eq!(models::config(&ctx)["rules"].as_array().unwrap().len(), 2);
            assert!(models::edit_permission(&ctx, "elsewhere", "allow", "x", true).is_err());
            assert!(models::edit_permission(&ctx, "local", "hooks", "x", true).is_err());
        }

        #[test]
        fn hooks_add_remove() {
            let tmp = tempfile::tempdir().unwrap();
            let wd = tmp.path().join("proj");
            let ctx = models::Ctx { config_dir: tmp.path().join("cfg"), state_file: tmp.path().join("state.json"), workdir: &wd, env: HashMap::new() };
            models::edit_hook(&ctx, "project", "PreToolUse", "Bash", "echo a", true).unwrap();
            models::edit_hook(&ctx, "project", "PreToolUse", "Bash", "echo b", true).unwrap();
            models::edit_hook(&ctx, "project", "PreToolUse", "Bash", "echo b", true).unwrap();
            models::edit_hook(&ctx, "project", "Stop", "", "say done", true).unwrap();
            let read = || serde_json::from_slice::<Value>(&std::fs::read(wd.join(".claude/settings.json")).unwrap()).unwrap();
            let v = read();
            assert_eq!(v["hooks"]["PreToolUse"], json!([{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "echo a" }, { "type": "command", "command": "echo b" }] }]));
            assert_eq!(v["hooks"]["Stop"], json!([{ "hooks": [{ "type": "command", "command": "say done" }] }]));
            models::edit_hook(&ctx, "project", "PreToolUse", "Bash", "echo a", false).unwrap();
            models::edit_hook(&ctx, "project", "PreToolUse", "Bash", "echo b", false).unwrap();
            assert!(read()["hooks"].get("PreToolUse").is_none());
            assert!(models::edit_hook(&ctx, "project", "Bad Event", "", "x", true).is_err());
        }

        #[test]
        fn memory_create_keeps_existing() {
            let tmp = tempfile::tempdir().unwrap();
            let wd = tmp.path().join("proj");
            let ctx = models::Ctx { config_dir: tmp.path().join("cfg"), state_file: tmp.path().join("state.json"), workdir: &wd, env: HashMap::new() };
            // 没有的也列出来（exists: false），新建后变成 true
            let v = models::config(&ctx);
            assert_eq!(v["memory"].as_array().unwrap().iter().filter(|m| m["exists"] == false).count(), 2, "{v}");
            let p = models::create_memory(&ctx, "project").unwrap();
            assert_eq!(p, wd.join("CLAUDE.md"));
            std::fs::write(&p, "keep").unwrap();
            models::create_memory(&ctx, "project").unwrap();
            assert_eq!(std::fs::read_to_string(&p).unwrap(), "keep", "已有的不动");
            assert!(models::create_memory(&ctx, "user").unwrap().starts_with(tmp.path().join("cfg")));
            assert!(models::create_memory(&ctx, "../x").is_err());
        }
    }

    mod board_turns {
        use super::super::*;

        fn go(st: &mut State, p: Phase) {
            Chat::enter(st, p);
            st.phase = p;
        }

        fn outcome(st: &State) -> Option<board::Outcome> {
            st.board.turn.as_ref().and_then(|t| t.outcome)
        }

        #[test]
        fn stop_proof_is_per_turn_and_does_not_survive_approval_or_exit() {
            for end in [Phase::Idle, Phase::Detached, Phase::Approval, Phase::Tui] {
                let mut st = State { phase: Phase::Idle, ..Default::default() };
                go(&mut st, Phase::Running);
                let original = st.stop.turn.clone();
                assert!(!original.is_empty());
                st.stop.requested_session = Some("session".into());
                // A worker timeout or an ordinary end is not a confirmed cancellation.
                go(&mut st, end);
                assert!(st.stop.requested_session.is_none());
                go(&mut st, Phase::Running);
                assert_ne!(st.stop.turn, original);
                st.stop.confirmed = true;
                go(&mut st, Phase::Detached);
                assert!(st.stop.turn.is_empty());
            }
        }

        #[test]
        fn turn_starts_and_ends() {
            let mut st = State { phase: Phase::Idle, ..Default::default() };
            go(&mut st, Phase::Running);
            assert!(st.board.turn.as_ref().unwrap().active());
            // 审批、选择框都还在这一轮里
            go(&mut st, Phase::Approval);
            go(&mut st, Phase::Running);
            go(&mut st, Phase::Tui);
            go(&mut st, Phase::Running);
            assert!(st.board.turn.as_ref().unwrap().active());
            st.end_hint = Some(board::Outcome::Done);
            go(&mut st, Phase::Idle);
            assert_eq!(outcome(&st), Some(board::Outcome::Done));
            assert!(st.board_dirty);
        }

        #[test]
        fn failure_interrupt_and_session_end() {
            let mut st = State { phase: Phase::Idle, ..Default::default() };
            go(&mut st, Phase::Running);
            st.error = Some("overloaded".into());
            go(&mut st, Phase::Idle);
            assert_eq!(outcome(&st), Some(board::Outcome::Failed));
            assert_eq!(st.board.turn.as_ref().unwrap().error.as_deref(), Some("overloaded"));
            st.error = None;
            go(&mut st, Phase::Running);
            st.end_hint = Some(board::Outcome::Interrupted);
            go(&mut st, Phase::Idle);
            assert_eq!(outcome(&st), Some(board::Outcome::Interrupted));
            go(&mut st, Phase::Running);
            go(&mut st, Phase::Detached);
            assert_eq!(outcome(&st), Some(board::Outcome::Interrupted));
        }

        #[test]
        fn startup_dialog_is_not_a_turn_but_unseen_running_is() {
            let mut st = State { phase: Phase::Detached, ..Default::default() };
            go(&mut st, Phase::Tui);
            go(&mut st, Phase::Idle);
            assert!(st.board.turn.is_none());
            // 客户端重启时正在跑（没看到开始）：结束时也算一轮
            let mut st = State { phase: Phase::Running, since: 5, ..Default::default() };
            go(&mut st, Phase::Idle);
            assert_eq!(st.board.turn.as_ref().unwrap().started_at, 5);
            assert_eq!(outcome(&st), Some(board::Outcome::Done));
        }

        #[test]
        fn ended_while_watched_counts_as_seen() {
            let mut st = State { phase: Phase::Idle, active_until: crate::util::system_ms() + 30_000, ..Default::default() };
            go(&mut st, Phase::Running);
            go(&mut st, Phase::Idle);
            assert!(st.board.seen_at >= st.board.turn.as_ref().unwrap().ended_at.unwrap());
        }
    }
    use super::*;

    /// 命令规则和检查点走 hook：不用真的 Claude Code，直接喂事件（docs/PLAN_2026-10-27.md §3）
    #[tokio::test(flavor = "multi_thread")]
    async fn guard_and_checkpoint_hooks() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path().canonicalize().unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&dir).args(args).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").status().unwrap().success());
        if crate::shells::which("git").is_none() {
            return;
        }
        git(&["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        // 内置的建议拒绝规则默认关：这里打开 git push --force 那条
        let on = serde_json::to_value(crate::guard::Guard { builtin_on: vec!["git_push_force".into()], ..Default::default() }).unwrap();
        crate::settings_sync::write_local(&store, 1, "guard", &[("config", Some(on))]).unwrap();
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("guard".into()), workdir: Some(dir.display().to_string()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let ev = |name: &str, extra: Value| {
            let mut v = json!({ "hook_event_name": name });
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        let bash = |cmd: &str| ev("PreToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": cmd } }));

        // 每轮开始拍检查点
        assert_eq!(chat.hook(&id, ev("UserPromptSubmit", json!({ "prompt": "改一下 a.txt" }))).await, "");
        let cps = crate::checkpoint::list(&store, &id, &dir).unwrap();
        assert_eq!(cps["items"][0]["label"], "改一下 a.txt", "{cps}");

        // 没命中：立即放行，不输出
        assert_eq!(chat.hook(&id, bash("ls -la")).await, "");
        // 打开了的内置拒绝规则：直接拒绝，告诉 AI 换做法，不挂起、不问人
        let out: Value = serde_json::from_str(&chat.hook(&id, bash("git push --force origin main")).await).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        let why = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(why.contains("git push --force") && why.contains("another way"), "{why}");
        assert!(chat.snapshot(&id).await.unwrap()["status"]["pending"].is_null());
        assert!(chat.brief(&id).unwrap()["attn"].is_null());
        // 没打开的内置规则不拦
        assert_eq!(chat.hook(&id, bash("rm -rf ~")).await, "");

        // 用户的拒绝规则：直接拒绝，带理由
        let g = crate::guard::Guard { rules: vec![crate::guard::Rule { pattern: "npm publish".into() }], ..Default::default() };
        crate::settings_sync::write_local(&store, 2, "guard", &[("config", Some(serde_json::to_value(&g).unwrap()))]).unwrap();
        let out: Value = serde_json::from_str(&chat.hook(&id, bash("npm publish --tag next")).await).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("npm publish"));
        // 旧版存的“要确认”规则读出来就丢掉：不再拦
        let old = json!({ "rules": [{ "pattern": "psql*prod", "action": "confirm" }], "builtin": true });
        crate::settings_sync::write_local(&store, 3, "guard", &[("config", Some(old))]).unwrap();
        assert_eq!(chat.hook(&id, bash("psql -h db.prod")).await, "");
        assert_eq!(chat.hook(&id, bash("git reset --hard")).await, "");
    }

    #[tokio::test]
    async fn claude_bypass_auto_allows_permission_prompts() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("bypass".into()),
            workdir: Some(dir.path().display().to_string()),
            launch: Some("claude".into()),
            full_access: Some(true),
            ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let inst = chat.inst(&id);

        // 默认 full_access=true：全部权限下 PermissionRequest 自动放行
        assert!(chat.claude_bypass_mode(&inst));
        let perm_ev = |tool: &str, mode: &str, tool_input: Value| {
            json!({ "hook_event_name": "PermissionRequest", "permission_mode": mode, "tool_name": tool, "tool_input": tool_input })
        };
        let out: Value = serde_json::from_str(&chat.hook(&id, perm_ev("Bash", "bypassPermissions", json!({ "command": "rm -f /swapfile" }))).await).unwrap();
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PermissionRequest");
        assert_eq!(out["hookSpecificOutput"]["decision"]["behavior"], "allow");
        assert!(chat.snapshot(&id).await.unwrap()["status"]["pending"].is_null());

        // 开启安全网拒绝规则时，即使在全部权限下也要拦住
        let g = crate::guard::Guard { rules: vec![crate::guard::Rule { pattern: "npm publish".into() }], ..Default::default() };
        crate::settings_sync::write_local(&store, 1, "guard", &[("config", Some(serde_json::to_value(g).unwrap()))]).unwrap();
        let out: Value = serde_json::from_str(&chat.hook(&id, perm_ev("Bash", "bypassPermissions", json!({ "command": "npm publish --access public" }))).await).unwrap();
        assert_eq!(out["hookSpecificOutput"]["decision"]["behavior"], "deny");
        crate::settings_sync::write_local(&store, 2, "guard", &[("config", Some(serde_json::to_value(crate::guard::Guard::default()).unwrap()))]).unwrap();

        // 提问和计划确认不属于工具权限：照常挂起等用户答
        let c = chat.clone();
        let i2 = id.clone();
        let ev_q = perm_ev("AskUserQuestion", "bypassPermissions", json!({ "questions": [{ "question": "选哪个？" }] }));
        let waiting = tokio::spawn(async move { c.hook(&i2, ev_q).await });
        let mut pending = Value::Null;
        for _ in 0..40 {
            pending = chat.snapshot(&id).await.unwrap()["status"]["pending"].clone();
            if pending.is_object() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(pending["kind"], "question", "{pending}");
        chat.hook(&id, json!({ "hook_event_name": "Stop" })).await;
        let _ = waiting.await;

        // 切到 default 模式：不自动放行，挂起等确认
        let c = chat.clone();
        let i2 = id.clone();
        let ev_d = perm_ev("Bash", "default", json!({ "command": "rm -f /swapfile" }));
        let waiting = tokio::spawn(async move { c.hook(&i2, ev_d).await });
        let mut pending = Value::Null;
        for _ in 0..40 {
            pending = chat.snapshot(&id).await.unwrap()["status"]["pending"].clone();
            if pending.is_object() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(pending["kind"], "permission", "{pending}");
        assert!(!chat.claude_bypass_mode(&inst));
        chat.hook(&id, json!({ "hook_event_name": "Stop" })).await;
        let _ = waiting.await;

        // 助理受闸门管的会话（大脑）：即使 full_access=true / mode=bypassPermissions 也不自动放行
        lock(&inst.st).mode = Some("bypassPermissions".into());
        assert!(chat.claude_bypass_mode(&inst));
        crate::assistant::set_brain(&store, crate::assistant::Engine::Claude, &id).unwrap();
        assert!(!chat.claude_bypass_mode(&inst));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_sdk_bypass_auto_allows_can_use_tool() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("sdk-bypass".into()),
            workdir: Some(dir.path().display().to_string()),
            launch: Some("claude".into()),
            full_access: Some(true),
            ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let inst = chat.inst(&id);
        let out_file = dir.path().join("sdk-out.jsonl");
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let proc = claude_sdk::Proc::spawn(
            claude_sdk::Spawn {
                program: PathBuf::from("sh"),
                args: vec!["-c".into(), format!("cat > '{}'", out_file.display())],
                cwd: dir.path().to_path_buf(),
                env: vec![],
                profile_env: None,
                path: None,
            },
            tx,
        )
        .unwrap();
        let req = json!({ "tool_name": "Bash", "input": { "command": "rm -f /swapfile" } });
        chat.sdk_permission(&inst, &proc, "req-1", req).await;
        assert!(chat.snapshot(&id).await.unwrap()["status"]["pending"].is_null());

        // 开启安全网拒绝规则时，can_use_tool 也必须拒绝而不是误放行
        let g = crate::guard::Guard { rules: vec![crate::guard::Rule { pattern: "npm publish".into() }], ..Default::default() };
        crate::settings_sync::write_local(&store, 1, "guard", &[("config", Some(serde_json::to_value(g).unwrap()))]).unwrap();
        let req_deny = json!({ "tool_name": "Bash", "input": { "command": "npm publish" } });
        chat.sdk_permission(&inst, &proc, "req-2", req_deny).await;
        assert!(chat.snapshot(&id).await.unwrap()["status"]["pending"].is_null());

        // respond 写到管道后，模拟进程还需要时间把两条响应落盘。
        let mut lines = Vec::new();
        for _ in 0..40 {
            if let Ok(s) = std::fs::read_to_string(&out_file) {
                lines = s.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
                if lines.len() >= 2 && s.ends_with('\n') {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        proc.kill();
        assert_eq!(lines.len(), 2, "{lines:?}");
        let resp1: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(resp1["type"], "control_response");
        assert_eq!(resp1["response"]["request_id"], "req-1");
        assert_eq!(resp1["response"]["response"]["behavior"], "allow");
        assert_eq!(resp1["response"]["response"]["updatedInput"], json!({ "command": "rm -f /swapfile" }));

        let resp2: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(resp2["type"], "control_response");
        assert_eq!(resp2["response"]["request_id"], "req-2");
        assert_eq!(resp2["response"]["response"]["behavior"], "deny");
    }

    #[tokio::test]
    async fn background_subagent_hooks_do_not_reenter_running_from_idle() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("bg-subagent".into()),
            workdir: Some(dir.path().display().to_string()),
            launch: Some("claude".into()),
            ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());

        // 主轮次开始并结束 -> Idle
        chat.hook(&id, json!({ "hook_event_name": "UserPromptSubmit", "prompt": "hi" })).await;
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["phase"], "running");
        chat.hook(&id, json!({ "hook_event_name": "Stop" })).await;
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["phase"], "idle");

        // 主轮次已 Idle：排队启动的后台子代理发 SubagentStart / PreToolUse / PostToolUse / SubagentStop，
        // 只能更新 agents 计数，绝不能把主会话 phase 拉回 running
        chat.hook(&id, json!({ "hook_event_name": "SubagentStart", "agent_id": "a1", "agent_type": "general-purpose" })).await;
        let st = chat.snapshot(&id).await.unwrap()["status"].clone();
        assert_eq!(st["phase"], "idle");
        assert_eq!(st["agents"], 1);

        chat.hook(&id, json!({ "hook_event_name": "PreToolUse", "agent_id": "a1", "tool_name": "Bash", "tool_input": { "command": "echo ok" } })).await;
        let st = chat.snapshot(&id).await.unwrap()["status"].clone();
        assert_eq!(st["phase"], "idle");
        assert!(st["tool"].is_null());

        chat.hook(&id, json!({ "hook_event_name": "PostToolUse", "agent_id": "a1", "tool_name": "Bash" })).await;
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["phase"], "idle");

        chat.hook(&id, json!({ "hook_event_name": "SubagentStop", "agent_id": "a1", "agent_type": "general-purpose" })).await;
        let st = chat.snapshot(&id).await.unwrap()["status"].clone();
        assert_eq!(st["phase"], "idle");
        assert_eq!(st["agents"], 0);
    }

    #[tokio::test]
    async fn sdk_background_tasks_reconcile_idle_agents_and_tasks() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("sdk-bg-reconcile".into()),
            workdir: Some(dir.path().display().to_string()),
            launch: Some("claude".into()),
            ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let inst = chat.inst(&id);

        // 主轮次起 2 个子代理 + 1 个后台 bash，随后主轮次结束进入 Idle，且漏掉 1 个 SubagentStop
        chat.hook(&id, json!({ "hook_event_name": "UserPromptSubmit", "prompt": "go" })).await;
        chat.hook(&id, json!({ "hook_event_name": "SubagentStart", "agent_id": "a1", "agent_type": "general-purpose" })).await;
        chat.hook(&id, json!({ "hook_event_name": "SubagentStart", "agent_id": "a2", "agent_type": "general-purpose" })).await;
        chat.sdk_system(&inst, &json!({ "subtype": "task_started", "tool_use_id": "tu-1", "task_id": "a1" }));
        chat.sdk_system(&inst, &json!({ "subtype": "task_started", "tool_use_id": "tu-2", "task_id": "a2" }));
        chat.sdk_system(&inst, &json!({ "subtype": "task_started", "tool_use_id": "tu-bash", "task_id": "sh-1" }));
        chat.sdk_system(
            &inst,
            &json!({
                "subtype": "background_tasks_changed",
                "tasks": [
                    { "task_id": "a1", "task_type": "local_agent" },
                    { "task_id": "a2", "task_type": "local_agent" },
                    { "task_id": "sh-1", "task_type": "local_bash" }
                ]
            }),
        );
        chat.hook(&id, json!({ "hook_event_name": "Stop" })).await;
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["agents"], 2);

        // a1 结束了但没发 SubagentStop，只发了 background_tasks_changed（仅剩 a2 + sh-1）
        chat.sdk_system(
            &inst,
            &json!({
                "subtype": "background_tasks_changed",
                "tasks": [
                    { "task_id": "a2", "task_type": "local_agent" },
                    { "task_id": "sh-1", "task_type": "local_bash" }
                ]
            }),
        );
        let snap = chat.snapshot(&id).await.unwrap()["status"].clone();
        assert_eq!(snap["agents"], 1);
        assert_eq!(lock(&inst.st).agents.len(), 1);
        assert!(lock(&inst.st).agents.contains("a2"));

        // sh-1 通过 task_notification 结束，st.sdk.tasks 同步清理
        chat.sdk_system(&inst, &json!({ "subtype": "task_notification", "task_id": "sh-1" }));
        // 全部后台任务结束：background_tasks_changed 报空，残留 agents 全部清空
        chat.sdk_system(&inst, &json!({ "subtype": "background_tasks_changed", "tasks": [] }));
        let snap = chat.snapshot(&id).await.unwrap()["status"].clone();
        assert_eq!(snap["agents"], 0);
        assert_eq!(snap["background"], json!([]));
        assert!(lock(&inst.st).agents.is_empty());
    }

    #[test]
    fn exe_stem_sees_claude_after_self_update() {
        assert_eq!(exe_stem("claude.exe"), "claude");
        assert_eq!(exe_stem("claude.exe.old.1792799554136.91188"), "claude");
        assert_eq!(exe_stem("claude"), "claude");
        assert_eq!(exe_stem("codex.exe"), "codex");
    }

    #[test]
    fn send_now_needs_2_1_275() {
        assert!(version_at_least("2.1.310", SEND_NOW_SINCE));
        assert!(version_at_least("2.1.275", SEND_NOW_SINCE));
        assert!(!version_at_least("2.1.274", SEND_NOW_SINCE));
        assert!(!version_at_least("2.0.99", SEND_NOW_SINCE));
        assert!(version_at_least("3.0.0-beta", SEND_NOW_SINCE));
        assert!(version_at_least("weird", SEND_NOW_SINCE));
    }

    #[test]
    fn finds_subagent_by_prompt() {
        let d = tempfile::tempdir().unwrap();
        let line = |p: &str| format!("{}\n", json!({"type":"user","isSidechain":true,"message":{"content":p}}));
        std::fs::write(d.path().join("agent-aaa.jsonl"), line("查一下 A")).unwrap();
        std::fs::write(d.path().join("agent-bbb.jsonl"), line("查一下 B 的很长的说明")).unwrap();
        assert_eq!(find_subagent(d.path(), "查一下 B").unwrap().file_name().unwrap(), "agent-bbb.jsonl");
        assert!(find_subagent(d.path(), "不存在").is_none());
        assert!(find_subagent(d.path(), "").is_none());
    }

    #[test]
    fn terminal_evidence_needs_consecutive_samples() {
        let mut evidence = InputEvidence::default();
        assert!(!evidence.observe(Phase::Approval, Some(1), Some(false)));
        assert!(!evidence.observe(Phase::Approval, Some(2), Some(false)));
        assert!(!evidence.observe(Phase::Approval, Some(2), None));
        assert!(!evidence.observe(Phase::Approval, Some(2), Some(true)));
        assert!(evidence.observe(Phase::Approval, Some(2), Some(true)));
        assert!(!evidence.observe(Phase::Running, None, Some(true)));
        assert!(!evidence.observe(Phase::Running, None, Some(false)));
        assert!(evidence.observe(Phase::Running, None, Some(false)));
        assert!(validate_terminal_text("中文\nok").is_ok());
        for text in ["\x1b[201~", "\x03", "\x04", "\x7f"] {
            assert!(validate_terminal_text(text).is_err());
        }
    }

    #[test]
    fn typed_text_check() {
        assert!(typed_ok("Use the Bash tool with run_in_background", "Use the Bash tool with run_in_background true"));
        assert!(typed_ok("第一行\n第二行", "第一行\n第二行"));
        // 开头被吞掉了
        assert!(!typed_ok("done; sleep 600 . Do not wait", "Use the Bash tool … done; sleep 600 . Do not wait"));
        assert!(!typed_ok("", "hello"));
    }

    #[test]
    fn background_output_paths() {
        let content = "Command running in background with ID: b95azumrm. Output is being written to: /tmp/claude-0/-tmp-x/cb08/tasks/b95azumrm.output. You will be notified when it completes";
        let p = output_path_in(content).unwrap();
        assert_eq!(p, "/tmp/claude-0/-tmp-x/cb08/tasks/b95azumrm.output");
        assert!(valid_output_path(Path::new(&p)));
        assert!(!valid_output_path(Path::new("/etc/passwd")));
        assert!(!valid_output_path(Path::new("/tmp/tasks/../../etc/x.output")));
        assert!(!valid_output_path(Path::new("/tmp/other/x.output")));
    }

    #[test]
    fn transcript_paths() {
        assert!(valid_transcript_path(Path::new("/root/.claude/projects/-tmp-proj/96e9b84c.jsonl")));
        assert!(!valid_transcript_path(Path::new("/etc/passwd")));
        assert!(!valid_transcript_path(Path::new("/root/.claude/projects/x/../../../etc/a.jsonl")));
        assert!(!valid_transcript_path(Path::new("relative/projects/x/a.jsonl")));
    }

    /// 端到端：真的 termd + 真的 Claude Code。要登录好的 claude，并消耗少量额度，默认不跑：
    /// `CHAT_E2E_BIN=<放 claude 的目录> CHAT_E2E_DIR=<已信任的项目目录> cargo test chat_e2e -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e() {
        use std::sync::Arc;
        let bin = std::env::var("CHAT_E2E_BIN").expect("CHAT_E2E_BIN");
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        std::env::set_var("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap_or_default()));
        std::env::set_var("LLV_CLAUDE_ARGS", "--permission-mode default");
        // hook 用 cargo build 出来的 looklook（测试程序在 target/debug/deps/ 里）
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("looklook");
        assert!(exe.is_file(), "先 cargo build");
        std::env::set_var("LOOKLOOK_HOOK_EXE", exe);
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        assert!(instances.is_persistent(), "需要 looklook-termd");
        let input = crate::instances::Input { name: Some("e2e".into()), workdir: Some(dir.clone()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        assert!(instances.opts(&id).chat_ui, "新建的 Claude Code 终端默认带对话界面");
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        // 只有 /hook 的小服务器
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let c2 = chat.clone();
        let app = axum::Router::new().route(
            hooks::PATH,
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let chat = c2.clone();
                async move {
                    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    if !chat.token_ok(&h(hooks::TOKEN_HEADER)) {
                        return String::new();
                    }
                    chat.hook(&h(hooks::INSTANCE_HEADER), serde_json::from_slice(&body).unwrap_or_default()).await
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        chat.publish(addr).unwrap();
        let row = store.instance(&id).unwrap().unwrap();
        instances.ensure_session(&row).await.unwrap();
        let (_rx, viewer) = chat.subscribe(&id).unwrap();

        async fn wait(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..secs * 4 {
                let s = chat.snapshot(id).await.unwrap();
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("等不到：{what}；最后的状态 {}", chat.snapshot(id).await.unwrap()["status"]);
        }
        let phase = |p: &'static str| move |s: &Value| s["status"]["phase"] == p;
        let last_text = |s: &Value| {
            s["items"].as_array().unwrap().iter().rev().find(|i| i["k"] == "assistant").map(|i| i.to_string()).unwrap_or_default()
        };

        let s = wait(&chat, &id, "SessionStart", 40, |s| s["status"]["session_id"].is_string() && s["status"]["phase"] == "idle").await;
        println!("已接上：{}", s["status"]);

        let r = chat.input(&id, "只回复两个字母 ok，不要别的", &[]).await.unwrap();
        assert_eq!(r["delivered"], true, "{r}");
        let s = wait(&chat, &id, "回复 ok", 60, |s| s["status"]["phase"] == "idle" && last_text(s).to_lowercase().contains("ok")).await;
        println!("回复：{}", last_text(&s));

        // 多行、长文字：作为普通文字送达（不是粘贴内容）
        let long = (1..=20).map(|i| format!("第{i}行：多行输入测试，内容要足够长才能触发粘贴判断。")).collect::<Vec<_>>().join("\n") + "\n最后：只回复你看到了几行（数字）";
        let r = chat.input(&id, &long, &[]).await.unwrap();
        assert_eq!(r["delivered"], true);
        let s = wait(&chat, &id, "多行回复", 60, |s| s["status"]["phase"] == "idle" && last_text(s).contains('2')).await;
        let users: Vec<&Value> = s["items"].as_array().unwrap().iter().filter(|i| i["k"] == "user").collect();
        let sent = users.last().unwrap()["text"].as_str().unwrap();
        assert!(sent.starts_with("第1行") && !sent.contains("pasted_content"), "{sent}");

        // 权限审批：界面上允许
        let _ = std::fs::remove_file(format!("{dir}/chat-e2e.txt"));
        chat.input(&id, "用 Bash 执行 touch chat-e2e.txt，然后只回复 done", &[]).await.unwrap();
        let s = wait(&chat, &id, "审批", 60, |s| s["status"]["pending"]["kind"] == "permission").await;
        let req = PermissionAnswer { id: s["status"]["pending"]["id"].as_u64().unwrap(), decision: "allow".into(), message: None, answers: None };
        chat.answer(&id, &req).unwrap();
        wait(&chat, &id, "审批后完成", 60, phase("idle")).await;
        assert!(Path::new(&format!("{dir}/chat-e2e.txt")).exists(), "允许后命令执行了");

        // 拒绝并附理由
        chat.input(&id, "用 Bash 执行 touch chat-e2e-2.txt", &[]).await.unwrap();
        let s = wait(&chat, &id, "第二次审批", 60, |s| s["status"]["pending"]["kind"] == "permission").await;
        let req = PermissionAnswer { id: s["status"]["pending"]["id"].as_u64().unwrap(), decision: "deny".into(), message: Some("不要建这个文件".into()), answers: None };
        chat.answer(&id, &req).unwrap();
        let s = wait(&chat, &id, "拒绝后停下", 60, phase("idle")).await;
        assert!(!Path::new(&format!("{dir}/chat-e2e-2.txt")).exists());
        assert!(s.to_string().contains("不要建这个文件"), "拒绝理由在工具结果里");

        // AskUserQuestion：界面上作答
        chat.input(&id, "请用 AskUserQuestion 工具问我喜欢哪种颜色，给红、蓝两个选项，然后根据回答只说一句话", &[]).await.unwrap();
        let s = wait(&chat, &id, "提问", 60, |s| s["status"]["pending"]["kind"] == "question").await;
        let q = &s["status"]["pending"]["input"]["questions"][0];
        let answers = json!({ q["question"].as_str().unwrap(): q["options"][1]["label"] });
        let req = PermissionAnswer { id: s["status"]["pending"]["id"].as_u64().unwrap(), decision: "answer".into(), message: None, answers: Some(answers) };
        chat.answer(&id, &req).unwrap();
        let s = wait(&chat, &id, "回答后完成", 60, phase("idle")).await;
        // Claude 收到的工具结果里就是界面上选的答案
        let answered = s["items"].as_array().unwrap().iter().any(|i| i["k"] == "tool_result" && i["content"].as_str().is_some_and(|c| c.contains(&format!("={}", q["options"][1]["label"]))));
        assert!(answered, "AskUserQuestion 的结果里没有界面上选的答案：{}", last_text(&s));

        // 选择器（/model）：变成 tui，界面拒绝输入；Esc 关掉后回到空闲
        chat.input(&id, "/model", &[]).await.unwrap();
        wait(&chat, &id, "选择器 → tui", 20, phase("tui")).await;
        assert_eq!(chat.input(&id, "hello", &[]).await.unwrap_err().code, "CHAT_BUSY");
        instances.send_keys(&id, &["Escape"]).await.unwrap();
        wait(&chat, &id, "关掉选择器", 20, phase("idle")).await;

        // 停止：Esc，没有 hook，靠抓屏回到空闲
        chat.input(&id, "用 Bash 在前台执行这条命令：for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo $i; sleep 2; done ，然后回复 完成", &[]).await.unwrap();
        let s = wait(&chat, &id, "循环命令的审批", 60, |s| s["status"]["pending"].is_object()).await;
        // 先在终端里按 Esc 取消确认框（没有 hook）：界面上的审批条要自己消失
        tokio::time::sleep(Duration::from_secs(2)).await;
        instances.send_keys(&id, &["Escape"]).await.unwrap();
        wait(&chat, &id, "终端里取消后审批条消失", 20, |s| s["status"]["pending"].is_null() && s["status"]["phase"] == "idle").await;
        let _ = s;
        chat.input(&id, "再执行一次刚才那条循环命令", &[]).await.unwrap();
        let s = wait(&chat, &id, "第二次循环命令的审批", 60, |s| s["status"]["pending"].is_object()).await;
        chat.answer(&id, &PermissionAnswer { id: s["status"]["pending"]["id"].as_u64().unwrap(), decision: "allow".into(), message: None, answers: None }).unwrap();
        wait(&chat, &id, "循环开始", 20, |s| s["status"]["phase"] == "running").await;
        tokio::time::sleep(Duration::from_secs(4)).await;
        chat.interrupt(&id).await.unwrap();
        let s = wait(&chat, &id, "停止后空闲", 30, phase("idle")).await;
        assert!(s["items"].as_array().unwrap().iter().any(|i| i["k"] == "interrupt"));

        // 正在输出的预览：长回复写完之前，状态里就有屏幕上的文字
        chat.input(&id, "不要使用任何工具，直接写一篇 500 字左右的中文短文，介绍 Rust 的所有权", &[]).await.unwrap();
        let mut seen_preview = false;
        let mut seen_activity = false;
        for _ in 0..240 {
            let s = chat.snapshot(&id).await.unwrap();
            seen_preview |= s["status"]["preview"].as_str().is_some_and(|p| p.chars().count() > 20);
            seen_activity |= s["status"]["activity"].is_string();
            if s["status"]["phase"] == "idle" && seen_preview {
                assert!(s["status"]["preview"].is_null(), "空闲时清掉预览");
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(seen_preview, "运行中应该有正在输出的预览");
        println!("看到状态行：{seen_activity}");

        // 子代理：运行中就能按 prompt 找到它的步骤，结束后按 agentId 找
        chat.input(&id, "请使用 Agent 工具（subagent_type 用 general-purpose）启动一个子代理，让它用 Glob 工具列出当前目录下的 *.py 文件并汇报结果。你自己不要直接用 Glob。", &[]).await.unwrap();
        let mut found_running = false;
        let mut tool_id = String::new();
        for _ in 0..360 {
            let s = chat.snapshot(&id).await.unwrap();
            if let Some(p) = s["status"]["pending"]["id"].as_u64() {
                let _ = chat.answer(&id, &PermissionAnswer { id: p, decision: "allow".into(), message: None, answers: None });
            }
            let items = s["items"].as_array().unwrap();
            if let Some(b) = items.iter().rev().filter(|i| i["k"] == "assistant").flat_map(|i| i["blocks"].as_array().unwrap().iter()).find(|b| b["t"] == "tool_use" && (b["name"] == "Agent" || b["name"] == "Task")) {
                tool_id = b["id"].as_str().unwrap().to_string();
                if !found_running && s["status"]["phase"] != "idle" {
                    found_running = chat.agent(&id, None, Some(&tool_id)).await.is_ok();
                }
            }
            if s["status"]["phase"] == "idle" && !tool_id.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(!tool_id.is_empty(), "主会话里有 Agent 工具调用");
        let s = chat.snapshot(&id).await.unwrap();
        let result = s["items"].as_array().unwrap().iter().find(|i| i["k"] == "tool_result" && i["tool_use_id"] == tool_id.as_str()).cloned().unwrap();
        let agent_id = result["extra"]["agentId"].as_str().map(String::from);
        // 子代理可能在后台运行（主会话先结束这一轮）：等它把步骤写出来
        let mut sub = json!({});
        for _ in 0..240 {
            sub = chat.agent(&id, agent_id.as_deref(), Some(&tool_id)).await.unwrap();
            if sub["items"].as_array().unwrap().iter().any(|i| i["k"] == "assistant") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let steps = sub["items"].as_array().unwrap();
        println!("子代理 {:?}：{} 条，运行中就找到：{found_running}", sub["agent"], steps.len());
        assert!(steps.iter().any(|i| i["k"] == "assistant"), "子代理的步骤：{sub}");

        // 自定义命令
        std::fs::create_dir_all(format!("{dir}/.claude/commands")).unwrap();
        std::fs::write(format!("{dir}/.claude/commands/hello-e2e.md"), "---\ndescription: 端到端测试命令\n---\n说你好").unwrap();
        let cmds = chat.commands(&id).await.unwrap();
        assert!(cmds["items"].as_array().unwrap().iter().any(|c| c["name"] == "/hello-e2e" && c["description"] == "端到端测试命令"));
        let _ = std::fs::remove_file(format!("{dir}/.claude/commands/hello-e2e.md"));

        // 会话列表的角标
        // （子代理可能在后台运行，回来后主会话又会开始一轮，所以不限定状态）
        assert!(chat.brief(&id).unwrap()["phase"].is_string());

        drop(viewer);
        instances.stop(&id).await.unwrap();
        let _ = std::fs::remove_file(format!("{dir}/chat-e2e.txt"));
    }

    /// 端到端：空的配置目录、没信任过的文件夹、全部权限首次启动：启动前已按官方文档写成都确认过了
    /// （claude_profiles::skip_first_run），选主题、安全提示、信任目录、Bypass 警告都不出现，直接到输入框。不发消息，不用额度。
    /// `CHAT_E2E_DIR` 可以是普通文件夹、git 仓库里的子目录，或者家目录（同时把 `HOME` 设成它）：都是写工作目录本身。
    /// `CHAT_E2E_BIN=… CHAT_E2E_DIR=… cargo test chat_e2e_onboarding -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e_onboarding() {
        let bin = std::env::var("CHAT_E2E_BIN").expect("CHAT_E2E_BIN");
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        std::env::set_var("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap_or_default()));
        // tmux 的服务器在测试里是各自的（Instances::tmux_socket_args）；在 tmux 里跑测试时别带着外面的 TMUX
        std::env::remove_var("TMUX");
        // 空的 Claude Code 配置，只借用登录（链接，刷新令牌时写回同一个文件）
        let cfg = tempfile::tempdir().unwrap();
        let creds = dirs::home_dir().unwrap().join(".claude/.credentials.json");
        std::os::unix::fs::symlink(&creds, cfg.path().join(".credentials.json")).unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", cfg.path());
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("looklook");
        assert!(exe.is_file(), "先 cargo build");
        std::env::set_var("LOOKLOOK_HOOK_EXE", exe);
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("e2e-onboarding".into()), workdir: Some(dir.clone()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let row = store.instance(&id).unwrap().unwrap();
        instances.ensure_session(&row).await.unwrap();
        let (_rx, viewer) = chat.subscribe(&id).unwrap();
        let mut seen = Vec::new();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            // 启动时屏幕先空着几秒：界面上要一直是“正在启动”，不能变成“在等你选择”
            let s = chat.snapshot(&id).await.unwrap();
            assert_ne!(s["status"]["phase"], "tui", "启动中不该当成选择框：{}", s["status"]);
            let raw = instances.screen(&id).await.unwrap_or_default();
            let cap = raw.lines().map(|l| screen::strip(l).0).collect::<Vec<_>>().join("\n");
            for (k, s) in [("theme", "Choose the text style"), ("security", "Security notes:"), ("trust", "trust this folder"), ("bypass", "Yes, I accept")] {
                if cap.contains(s) && !seen.contains(&k) {
                    seen.push(k);
                }
            }
            if matches!(screen::classify(&raw), Screen::Input { .. }) {
                break;
            }
        }
        println!("---- 屏幕\n{}", instances.screen(&id).await.unwrap_or_default().lines().map(|l| screen::strip(l).0).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n"));
        assert!(seen.is_empty(), "不该出现确认：{seen:?}");
        assert!(matches!(screen::classify(&instances.screen(&id).await.unwrap()), Screen::Input { .. }), "到了输入框");
        let state: Value = serde_json::from_slice(&std::fs::read(cfg.path().join(".claude.json")).unwrap()).unwrap();
        assert_eq!(state["hasCompletedOnboarding"], true);
        let key = std::fs::canonicalize(&dir).unwrap().display().to_string();
        assert_eq!(state["projects"][&key]["hasTrustDialogAccepted"], true, "{}", state["projects"]);
        assert_eq!(state["theme"], "auto");
        // 看看不写用户设置（Bypass 警告靠 `--settings` 传的 skipDangerousModePermissionPrompt）；
        // 用户设置里没选过主题时，Claude Code 启动时自己把 `.claude.json` 里的 `theme` 迁过去
        let settings: Value = std::fs::read(cfg.path().join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        assert!(settings.get("skipDangerousModePermissionPrompt").is_none(), "{settings}");
        assert!(settings.get("theme").is_none_or(|t| t == "auto"), "{settings}");
        // 界面开着时重启这个终端：新的 Claude Code 启动时屏幕也是先空着，同样要一直是“正在启动”
        instances.stop(&id).await.unwrap();
        instances.ensure_session(&row).await.unwrap();
        let mut back = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let s = chat.snapshot(&id).await.unwrap();
            assert_ne!(s["status"]["phase"], "tui", "重启后启动中不该当成选择框：{}", s["status"]);
            if matches!(screen::classify(&instances.screen(&id).await.unwrap_or_default()), Screen::Input { .. }) {
                back = true;
                break;
            }
        }
        assert!(back, "重启后到了输入框");
        drop(viewer);
        instances.stop(&id).await.unwrap();
    }

    /// 端到端：运行中排队、立即发送（Claude Code 的 Ctrl+X Ctrl+S）。用 haiku（项目里 `.claude/settings.local.json` 定模型）：
    /// `CHAT_E2E_BIN=… CHAT_E2E_DIR=… cargo test chat_e2e_send_now -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e_send_now() {
        let bin = std::env::var("CHAT_E2E_BIN").expect("CHAT_E2E_BIN");
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        std::env::set_var("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap_or_default()));
        std::env::set_var("ANTHROPIC_MODEL", "haiku");
        std::env::remove_var("TMUX");
        std::fs::create_dir_all(format!("{dir}/.claude")).unwrap();
        std::fs::write(format!("{dir}/.claude/settings.local.json"), r#"{"model":"haiku","permissions":{"allow":["Bash"]}}"#).unwrap();
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("looklook");
        assert!(exe.is_file(), "先 cargo build");
        std::env::set_var("LOOKLOOK_HOOK_EXE", exe);
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("e2e-now".into()), workdir: Some(dir.clone()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let c2 = chat.clone();
        let app = axum::Router::new().route(
            hooks::PATH,
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let chat = c2.clone();
                async move {
                    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    if !chat.token_ok(&h(hooks::TOKEN_HEADER)) {
                        return String::new();
                    }
                    chat.hook(&h(hooks::INSTANCE_HEADER), serde_json::from_slice(&body).unwrap_or_default()).await
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        chat.publish(addr).unwrap();
        let row = store.instance(&id).unwrap().unwrap();
        instances.ensure_session(&row).await.unwrap();
        let (_rx, viewer) = chat.subscribe(&id).unwrap();
        async fn wait(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..secs * 4 {
                let s = chat.snapshot(id).await.unwrap();
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("等不到：{what}；最后的状态 {}", chat.snapshot(id).await.unwrap()["status"]);
        }
        let texts = |s: &Value| -> String {
            s["items"].as_array().unwrap().iter().filter(|i| i["k"] == "assistant").map(|i| i.to_string()).collect::<Vec<_>>().join("\n")
        };
        // 启动时的确认已经在启动前跳过（claude_profiles::skip_first_run）；万一还有信任目录，替用户点
        for _ in 0..60 {
            let s = chat.snapshot(&id).await.unwrap();
            if s["status"]["session_id"].is_string() && s["status"]["phase"] == "idle" {
                break;
            }
            let cap = instances.screen(&id).await.unwrap_or_default();
            let cap = cap.lines().map(|l| screen::strip(l).0).collect::<Vec<_>>().join("\n");
            if cap.contains("trust this folder") {
                instances.send_keys(&id, &["Down"]).await.unwrap();
                tokio::time::sleep(Duration::from_millis(800)).await;
                instances.send_keys(&id, &["Enter"]).await.unwrap();
            } else if cap.contains("Enter to confirm") {
                instances.send_keys(&id, &["Enter"]).await.unwrap();
            } else {
                println!("---- 屏幕\n{}", cap.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n"));
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        let s = wait(&chat, &id, "SessionStart", 30, |s| s["status"]["session_id"].is_string() && s["status"]["phase"] == "idle").await;
        println!("已接上：{}", s["status"]["version"]);

        // 1. 跑一条 40 秒的前台命令，中途“立即发送”：命令转到后台接着跑，Claude 在这一轮里马上回答
        let cmd = "用 Bash 在前台执行这条命令（不要放后台）：for i in $(seq 1 40); do echo tick $i; sleep 1; done 。执行完只回复 done";
        assert_eq!(chat.input(&id, cmd, &[]).await.unwrap()["delivered"], true);
        let s = wait(&chat, &id, "开始跑命令", 60, |s| s["status"]["tool"] == "Bash" && s["status"]["actual_model"].is_string()).await;
        let model = s["status"]["actual_model"].as_str().unwrap_or("").to_string();
        assert!(model.contains("haiku"), "要用 haiku 测：{model}");
        tokio::time::sleep(Duration::from_secs(3)).await;
        let t0 = Instant::now();
        let r = chat.send_now(&id, "先别管那条命令，现在马上告诉我 7+8 等于几，只回复数字", &[]).await.unwrap();
        println!("立即发送：{r}，{:?}", t0.elapsed());
        assert_eq!(r["delivered"], true, "{r}");
        let s = wait(&chat, &id, "马上回答 15", 25, |s| texts(s).contains("15")).await;
        let took = t0.elapsed();
        println!("{took:?} 后回答了 15");
        assert!(took < Duration::from_secs(30), "没等那条 40 秒的命令跑完");
        assert!(s["items"].as_array().unwrap().iter().any(|i| i["k"] == "user" && i["mid"] == true && i["text"].as_str().is_some_and(|t| t.contains("7+8"))), "并进了这一轮");
        let moved = s["items"].as_array().unwrap().iter().any(|i| i["k"] == "tool_result" && i.to_string().contains("background"));
        println!("命令转到后台：{moved}");
        assert!(moved);
        wait(&chat, &id, "这一轮结束", 90, |s| s["status"]["phase"] == "idle").await;

        // 2. 先排队（回车），再空着输入框点“立即发送”：排着的那条马上发出
        assert_eq!(chat.input(&id, cmd, &[]).await.unwrap()["delivered"], true);
        wait(&chat, &id, "又开始跑命令", 60, |s| s["status"]["tool"] == "Bash").await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let r = chat.input(&id, "顺便告诉我 2+3 等于几，只回复数字", &[]).await.unwrap();
        assert_eq!(r["delivered"], true, "{r}");
        // 运行中回车是排队：在 Claude Code 的队列里等这一步做完（命令要跑 40 秒）
        wait(&chat, &id, "进了队列", 10, |s| s["status"]["queued"].as_array().is_some_and(|q| q.iter().any(|t| t.as_str().is_some_and(|t| t.contains("2+3"))))).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["phase"], "running", "排队时不打断这一轮");
        let t0 = Instant::now();
        let r = chat.send_now(&id, "", &[]).await.unwrap();
        assert_eq!(r["delivered"], true, "{r}");
        wait(&chat, &id, "马上回答 5", 25, |s| {
            let a = s["items"].as_array().unwrap();
            let at = a.iter().rposition(|i| i["k"] == "user" && i["text"].as_str().is_some_and(|t| t.contains("2+3")));
            at.is_some_and(|n| a[n..].iter().any(|i| i["k"] == "assistant" && i.to_string().contains('5')))
        })
        .await;
        println!("{:?} 后回答了 5", t0.elapsed());
        assert!(t0.elapsed() < Duration::from_secs(30));
        wait(&chat, &id, "这一轮结束", 90, |s| s["status"]["phase"] == "idle").await;

        drop(viewer);
        instances.stop(&id).await.unwrap();
    }

    /// 端到端：/new（Claude Code 里是 /clear 的别名）之后对话界面回到空的首页：换成新会话、条目清空、空闲（不是“已结束”）。
    /// `CHAT_E2E_BIN=… CHAT_E2E_DIR=… cargo test chat_e2e_new -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e_new() {
        let bin = std::env::var("CHAT_E2E_BIN").expect("CHAT_E2E_BIN");
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        std::env::set_var("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap_or_default()));
        std::env::set_var("ANTHROPIC_MODEL", "haiku");
        std::env::remove_var("TMUX");
        std::fs::create_dir_all(format!("{dir}/.claude")).unwrap();
        std::fs::write(format!("{dir}/.claude/settings.local.json"), r#"{"model":"haiku"}"#).unwrap();
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("looklook");
        assert!(exe.is_file(), "先 cargo build");
        std::env::set_var("LOOKLOOK_HOOK_EXE", exe);
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("e2e-new".into()), workdir: Some(dir.clone()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let c2 = chat.clone();
        let app = axum::Router::new().route(
            hooks::PATH,
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let chat = c2.clone();
                async move {
                    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    if !chat.token_ok(&h(hooks::TOKEN_HEADER)) {
                        return String::new();
                    }
                    let ev: Value = serde_json::from_slice(&body).unwrap_or_default();
                    println!("hook {} {} {}", ev["hook_event_name"], ev["source"], ev["reason"]);
                    chat.hook(&h(hooks::INSTANCE_HEADER), ev).await
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        chat.publish(addr).unwrap();
        let row = store.instance(&id).unwrap().unwrap();
        instances.ensure_session(&row).await.unwrap();
        let (_rx, viewer) = chat.subscribe(&id).unwrap();
        async fn wait(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..secs * 4 {
                let s = chat.snapshot(id).await.unwrap();
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("等不到：{what}；最后的状态 {}", chat.snapshot(id).await.unwrap()["status"]);
        }
        let s = wait(&chat, &id, "SessionStart", 60, |s| s["status"]["session_id"].is_string() && s["status"]["phase"] == "idle").await;
        let first = s["status"]["session_id"].clone();
        assert_eq!(chat.input(&id, "只回复两个字母 ok", &[]).await.unwrap()["delivered"], true);
        wait(&chat, &id, "回复", 60, |s| s["status"]["phase"] == "idle" && s["items"].as_array().is_some_and(|a| a.iter().any(|i| i["k"] == "assistant"))).await;
        chat.input(&id, "/new", &[]).await.unwrap();
        let s = wait(&chat, &id, "换成新会话", 30, |s| s["status"]["session_id"].is_string() && s["status"]["session_id"] != first).await;
        // 两个 hook 都到齐再看最后的状态
        tokio::time::sleep(Duration::from_secs(3)).await;
        let s2 = chat.snapshot(&id).await.unwrap();
        println!("换会话时：{}\n3 秒后：{} 条目 {}", s["status"], s2["status"], s2["items"]);
        assert_eq!(s2["status"]["phase"], "idle", "{}", s2["status"]);
        assert!(s2["items"].as_array().unwrap().is_empty(), "{}", s2["items"]);
        drop(viewer);
        instances.stop(&id).await.unwrap();
    }

    /// 端到端：快捷设置（权限模式、思考强度、模型）、后台命令（列表、输出、停止）、子代理列表。
    /// 和 chat_e2e 一样要登录好的 claude：`CHAT_E2E_BIN=… CHAT_E2E_DIR=… cargo test chat_e2e_tasks -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e_tasks() {
        let bin = std::env::var("CHAT_E2E_BIN").expect("CHAT_E2E_BIN");
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        std::env::set_var("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap_or_default()));
        std::env::set_var("LLV_CLAUDE_ARGS", "--permission-mode default");
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("looklook");
        assert!(exe.is_file(), "先 cargo build");
        std::env::set_var("LOOKLOOK_HOOK_EXE", exe);
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("e2e-tasks".into()), workdir: Some(dir.clone()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let c2 = chat.clone();
        let app = axum::Router::new().route(
            hooks::PATH,
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let chat = c2.clone();
                async move {
                    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    if !chat.token_ok(&h(hooks::TOKEN_HEADER)) {
                        return String::new();
                    }
                    chat.hook(&h(hooks::INSTANCE_HEADER), serde_json::from_slice(&body).unwrap_or_default()).await
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        chat.publish(addr).unwrap();
        let row = store.instance(&id).unwrap().unwrap();
        instances.ensure_session(&row).await.unwrap();
        let (_rx, viewer) = chat.subscribe(&id).unwrap();
        async fn wait(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..secs * 4 {
                let s = chat.snapshot(id).await.unwrap();
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("等不到：{what}；最后的状态 {}", chat.snapshot(id).await.unwrap()["status"]);
        }
        async fn approve_until(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..secs * 4 {
                let s = chat.snapshot(id).await.unwrap();
                if let Some(p) = s["status"]["pending"]["id"].as_u64() {
                    let _ = chat.answer(id, &PermissionAnswer { id: p, decision: "allow".into(), message: None, answers: None });
                }
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("等不到：{what}；最后的状态 {}", chat.snapshot(id).await.unwrap()["status"]);
        }
        wait(&chat, &id, "SessionStart", 40, |s| s["status"]["session_id"].is_string() && s["status"]["phase"] == "idle").await;
        // 状态栏读出来的模式
        wait(&chat, &id, "状态栏上的模式", 10, |s| s["status"]["mode"] == "default").await;

        // 权限模式：Shift+Tab 轮换到目标
        chat.setting(&id, "mode", "plan").await.unwrap();
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["mode"], "plan");
        chat.setting(&id, "mode", "default").await.unwrap();
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["mode"], "default");
        assert_eq!(chat.setting(&id, "mode", "nope").await.unwrap_err().code, "VALIDATION_FAILED");
        // 思考强度
        chat.setting(&id, "effort", "low").await.unwrap();
        wait(&chat, &id, "强度 low", 10, |s| s["status"]["effort"] == "low").await;
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["phase"], "idle");

        // 后台命令：状态栏上的个数、列表、输出、停止
        chat.input(&id, "Use the Bash tool with run_in_background true to run exactly this command: for i in 1 2 3 4 5 6 7 8 9; do echo tick$i; sleep 1; done; sleep 600 . Do not wait for it. Then reply only: started", &[]).await.unwrap();
        let s = approve_until(&chat, &id, "状态栏上的后台命令", 90, |s| s["status"]["phase"] == "idle" && s["status"]["background"].as_array().is_some_and(|b| b.iter().any(|x| x["kind"] == "shell"))).await;
        println!("后台：{}", s["status"]["background"]);
        let tasks = chat.tasks(&id).await.unwrap();
        let shell = tasks["shells"].as_array().unwrap().iter().find(|x| x["state"] == "running").cloned().unwrap_or_else(|| panic!("{tasks}"));
        let tool = shell["tool_use_id"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_secs(3)).await;
        let out = chat.task_output(&id, &tool).await.unwrap();
        assert!(out["text"].as_str().unwrap().contains("tick1"), "{out}");
        chat.stop_task(&id, &tool, None).await.unwrap();
        let s = wait(&chat, &id, "停止后", 15, |s| !s["status"]["background"].as_array().unwrap().iter().any(|x| x["kind"] == "shell")).await;
        assert_eq!(s["status"]["phase"], "idle");
        let tasks = chat.tasks(&id).await.unwrap();
        let state = tasks["shells"].as_array().unwrap().iter().find(|x| x["tool_use_id"] == tool.as_str()).unwrap()["state"].clone();
        assert!(state == "killed" || state == "ended", "{state}");

        // 子代理：列表里有它，结束后是 done
        chat.input(&id, "Use the Agent tool (subagent_type general-purpose, description \"List py files\") to have a subagent run the Glob tool for *.py and report. Do not use Glob yourself. Then reply only: ok", &[]).await.unwrap();
        approve_until(&chat, &id, "子代理做完", 120, |s| s["status"]["phase"] == "idle" && s["items"].as_array().unwrap().iter().any(|i| i["k"] == "assistant" && i.to_string().contains("\"Agent\""))).await;
        let mut agents = json!([]);
        for _ in 0..80 {
            agents = chat.tasks(&id).await.unwrap()["agents"].clone();
            if agents.as_array().unwrap().iter().any(|a| a["state"] == "done") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let a = agents.as_array().unwrap().first().cloned().unwrap_or_else(|| panic!("没有子代理"));
        println!("子代理：{a}");
        assert_eq!(a["state"], "done");
        assert!(a["steps"].as_u64().unwrap() >= 1);

        // 模型：/model sonnet（对话有缓存时会先问要不要切换，自动确认）。子代理的结束通知会让主会话再开始一轮，等它做完
        wait(&chat, &id, "空闲", 60, |s| s["status"]["phase"] == "idle").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        wait(&chat, &id, "空闲", 60, |s| s["status"]["phase"] == "idle").await;
        chat.setting(&id, "model", "sonnet").await.unwrap();
        let s = wait(&chat, &id, "切换模型后回到空闲", 15, |s| s["status"]["phase"] == "idle").await;
        assert_eq!(s["status"]["model"], "sonnet");
        tokio::time::sleep(Duration::from_secs(2)).await;
        let s = chat.snapshot(&id).await.unwrap();
        assert!(s.to_string().contains("Set model to"), "transcript 里有切换的结果");

        drop(viewer);
        instances.stop(&id).await.unwrap();
    }

    #[test]
    fn shells() {
        for s in ["bash", "-zsh", "/bin/fish", "pwsh.exe", "cmd.exe", ""] {
            assert!(is_shell(s), "{s}");
        }
        for s in ["claude", "2.1.302", "node", "vim"] {
            assert!(!is_shell(s), "{s}");
        }
    }

    /// 端到端：真的 Codex app-server。要登录好的 codex，并消耗少量额度，默认不跑：
    /// `CHAT_E2E_DIR=<项目目录> [CHAT_E2E_CODEX_MODEL=<便宜的模型>] cargo test chat_e2e_codex -- --ignored --nocapture`
    /// 看的是：用户发的图片能取出来、运行中的命令、插话先显示“排队中”再变成“中途补充”、压缩。
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e_codex() {
        use std::sync::Arc;
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("e2e".into()), workdir: Some(dir.clone()), launch: Some("codex".into()), full_access: Some(true), chat_ui: Some(true), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let row = store.instance(&id).unwrap().unwrap();
        instances.ensure_session(&row).await.unwrap();
        let (_rx, viewer) = chat.subscribe(&id).unwrap();
        if let Ok(m) = std::env::var("CHAT_E2E_CODEX_MODEL") {
            chat.setting(&id, "model", &m).await.unwrap();
            chat.setting(&id, "effort", "low").await.unwrap();
        }

        async fn wait(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, mut f: impl FnMut(&Value) -> bool) -> Value {
            for _ in 0..secs * 10 {
                let s = chat.snapshot(id).await.unwrap();
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("等不到：{what}；最后的状态 {}", chat.snapshot(id).await.unwrap()["status"]);
        }
        let users = |s: &Value| s["items"].as_array().unwrap().iter().filter(|i| i["k"] == "user").cloned().collect::<Vec<_>>();

        // 发一张图：记录里的用户消息带一张，按 key 取得出来
        let att = paths.attach_dir(&id);
        std::fs::create_dir_all(&att).unwrap();
        let png = att.join("red.png");
        std::fs::write(&png, base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAF0lEQVR4nGP4z8BAEiJN9aiGUQ1DSgMAkPn/Afnh+ngAAAAASUVORK5CYII=").unwrap()).unwrap();
        let r = chat.input(&id, "What colour is this image? Answer in one word.", &[png.to_string_lossy().into_owned()]).await.unwrap();
        assert_eq!(r["delivered"], true, "{r}");
        let s = wait(&chat, &id, "看图回复", 120, |s| s["status"]["phase"] == "idle" && users(s).first().is_some_and(|u| u["images"] == 1)).await;
        let key = users(&s)[0]["key"].as_str().unwrap().to_string();
        let (mime, bytes) = chat.user_image(&id, &key, 0).await.unwrap();
        assert_eq!(mime, "image/png");
        assert!(bytes.starts_with(b"\x89PNG"), "取出来的是那张图");
        println!("图片 ok：{key}");

        // 运行中的命令（去掉 bash -lc 外壳）；这时插话先显示在排队里
        chat.input(&id, "Run the shell command `sleep 12 && echo done`, then reply with one word.", &[]).await.unwrap();
        let s = wait(&chat, &id, "命令在跑", 120, |s| s["status"]["tool"] == "Bash").await;
        println!("运行中：{}", s["status"]["activity"]);
        assert!(s["status"]["activity"].as_str().is_some_and(|a| a.contains("sleep 12") && !a.contains("-lc")), "{}", s["status"]);
        chat.input(&id, "Also include the word banana.", &[]).await.unwrap();
        // 命令这一步已经做完时 Codex 马上就读到了，看不到排队
        let s = chat.snapshot(&id).await.unwrap();
        let read = users(&s).iter().any(|u| u["text"] == "Also include the word banana.");
        println!("插话后：queued {}，已进对话 {read}", s["status"]["queued"]);
        assert!(read != (s["status"]["queued"] == json!(["Also include the word banana."])), "{}", s["status"]);
        let s = wait(&chat, &id, "插话进了对话", 120, |s| {
            let read = users(s).iter().any(|u| u["text"] == "Also include the word banana.");
            assert!(!(read && s["status"]["queued"] != json!([])), "同时显示在排队和对话里：{}", s["status"]);
            read
        })
        .await;
        assert_eq!(s["status"]["queued"], json!([]), "进了对话就不再排队");
        let u = users(&s).into_iter().find(|u| u["text"] == "Also include the word banana.").unwrap();
        assert_eq!(u["mid"], true, "{u}");
        wait(&chat, &id, "这一轮结束", 120, |s| s["status"]["phase"] == "idle").await;

        // 子代理：一张 Agent 卡片，结果是它交回的答复；步骤从它自己的 rollout 取得到，做完了 done
        chat.input(&id, "Spawn ONE sub-agent (spawn_agent) whose task is: reply with the number 4. Wait for it, then reply with its answer.", &[]).await.unwrap();
        let s = wait(&chat, &id, "子代理做完", 180, |s| {
            s["status"]["phase"] == "idle" && s["items"].as_array().unwrap().iter().any(|i| i["k"] == "assistant" && i["blocks"].as_array().is_some_and(|b| b.iter().any(|b| b["name"] == "Agent")))
        })
        .await;
        let card = s["items"].as_array().unwrap().iter().flat_map(|i| i["blocks"].as_array().cloned().unwrap_or_default()).find(|b| b["name"] == "Agent").unwrap();
        let tool = card["id"].as_str().unwrap().to_string();
        let result = s["items"].as_array().unwrap().iter().find(|i| i["k"] == "tool_result" && i["tool_use_id"] == tool.as_str()).cloned();
        println!("子代理卡片：{card}；结果：{:?}", result.as_ref().map(|r| &r["content"]));
        assert!(result.is_some_and(|r| r["content"].as_str().is_some_and(|c| c.contains('4'))));
        let steps = chat.agent(&id, None, Some(&tool)).await.unwrap();
        assert_eq!(steps["done"], true, "{steps}");
        assert!(steps["items"].as_array().unwrap().iter().any(|i| i["k"] == "assistant"), "{steps}");

        // 压缩：运行中显示“正在压缩”，做完有分隔线
        chat.input(&id, "/compact", &[]).await.unwrap();
        let mut seen = false;
        let s = wait(&chat, &id, "压缩完成", 180, |s| {
            if s["status"]["activity"] == "compacting" {
                seen = true;
            }
            s["status"]["phase"] == "idle" && s["items"].as_array().unwrap().iter().any(|i| i["k"] == "divider")
        })
        .await;
        println!("压缩中看到 compacting：{seen}；条目 {}", s["items"].as_array().unwrap().len());
        drop(viewer);
        instances.stop(&id).await.ok();
        // app-server 是单独的进程组（看看重启时留着接着用），测试完要自己结束
        let server = chat.codex.server.lock().await.take();
        if let Some(server) = server {
            server.kill();
        }
    }

    /// stream-json 的 Claude Code（claude_chat.rs），真的 claude：
    /// `env -u TMUX -u TMUX_PANE TMUX_TMPDIR=<临时目录> CHAT_E2E_DIR=<项目目录> cargo test chat_e2e_sdk -- --ignored --nocapture`
    /// （用 haiku，花不了几个 token）。看的是：发消息、审批、停止、/clear、重起后接着同一段。
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn chat_e2e_sdk() {
        use std::sync::Arc;
        let dir = std::env::var("CHAT_E2E_DIR").expect("CHAT_E2E_DIR");
        assert!(std::env::var_os("TMUX").is_none(), "要在隔开的 tmux 里跑（env -u TMUX TMUX_TMPDIR=…）");
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("sdk".into()), workdir: Some(dir.clone()), launch: Some("claude".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let row = store.instance(&id).unwrap().unwrap();
        assert!(instances.claude_sdk_mode(&row), "新建的对话模式 Claude Code 走 stream-json");
        assert!(instances.launch_command(&row).is_none(), "终端里是 shell");
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let (_rx, viewer) = chat.subscribe(&id).unwrap();

        async fn wait(chat: &Arc<Chat>, id: &str, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..secs * 4 {
                let s = chat.snapshot(id).await.unwrap();
                if f(&s) {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let s = chat.snapshot(id).await.unwrap();
            let items = s["items"].as_array().unwrap();
            for it in &items[items.len().saturating_sub(6)..] {
                println!("  {}", it.to_string().chars().take(400).collect::<String>());
            }
            panic!("等不到：{what}；最后的状态 {}", s["status"]);
        }
        let last_text = |s: &Value| s["items"].as_array().unwrap().iter().rev().find(|i| i["k"] == "assistant").map(|i| i.to_string()).unwrap_or_default();

        let s = wait(&chat, &id, "起来", 30, |s| s["status"]["phase"] == "idle").await;
        assert_eq!(s["status"]["caps"]["sdk"], true);
        println!("起来了：version={} mode={}", s["status"]["version"], s["status"]["mode"]);
        chat.setting(&id, "model", "haiku").await.unwrap();
        chat.setting(&id, "mode", "default").await.unwrap();

        let r = chat.input(&id, "只回复两个字母 ok，不要别的", &[]).await.unwrap();
        assert_eq!(r["delivered"], true, "{r}");
        let s = wait(&chat, &id, "回复 ok", 60, |s| s["status"]["phase"] == "idle" && last_text(s).to_lowercase().contains("ok")).await;
        let sid = s["status"]["session_id"].as_str().expect("会话号").to_string();
        println!("回复：{} 会话 {sid}", last_text(&s));

        // 审批：界面上允许
        let file = format!("{dir}/chat-e2e-sdk.txt");
        let _ = std::fs::remove_file(&file);
        chat.input(&id, &format!("用 Write 工具创建文件 {file}，内容是 hi。不要用别的工具。做完只回复 done"), &[]).await.unwrap();
        let s = wait(&chat, &id, "审批", 60, |s| s["status"]["phase"] == "approval").await;
        assert_eq!(s["status"]["pending"]["tool"], "Write", "{}", s["status"]);
        let pid = s["status"]["pending"]["id"].as_u64().unwrap();
        chat.answer(&id, &PermissionAnswer { id: pid, decision: "allow".into(), message: None, answers: None }).unwrap();
        wait(&chat, &id, "写完", 60, |s| s["status"]["phase"] == "idle").await;
        assert_eq!(std::fs::read_to_string(&file).unwrap_or_default().trim(), "hi");

        // 拒绝：带理由
        chat.input(&id, &format!("用 Bash 工具运行 rm {file}"), &[]).await.unwrap();
        let s = wait(&chat, &id, "第二个审批", 60, |s| s["status"]["phase"] == "approval").await;
        let pid = s["status"]["pending"]["id"].as_u64().unwrap();
        chat.answer(&id, &PermissionAnswer { id: pid, decision: "deny".into(), message: Some("先别删".into()), answers: None }).unwrap();
        wait(&chat, &id, "拒绝后结束", 60, |s| s["status"]["phase"] == "idle").await;
        assert!(Path::new(&file).is_file(), "拒绝了就不能删");

        // 停止
        chat.setting(&id, "mode", "bypassPermissions").await.unwrap();
        chat.input(&id, "用 Bash 工具在前台运行这条命令（不要设 run_in_background）：for i in $(seq 1 60); do echo $i; sleep 1; done 。然后回复 counted", &[]).await.unwrap();
        wait(&chat, &id, "开始跑", 60, |s| s["status"]["phase"] == "running" && s["status"]["tool"] == "Bash").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let t0 = Instant::now();
        chat.interrupt(&id).await.unwrap();
        wait(&chat, &id, "停下来", 20, |s| s["status"]["phase"] == "idle").await;
        assert!(t0.elapsed() < Duration::from_secs(15), "停止要快");

        // 重起进程：接着同一段
        chat.relaunch(&id).await.unwrap();
        let s = wait(&chat, &id, "重起", 30, |s| s["status"]["phase"] == "idle").await;
        assert_eq!(s["status"]["session_id"], sid.as_str(), "接着同一段");
        chat.input(&id, "我第一句话让你回复的两个字母是什么？只回复那两个字母", &[]).await.unwrap();
        let s = wait(&chat, &id, "记得", 60, |s| s["status"]["phase"] == "idle" && last_text(s).to_lowercase().contains("ok")).await;
        assert_eq!(s["status"]["session_id"], sid.as_str());

        // 正在输出的预览、提问、计划
        chat.setting(&id, "mode", "default").await.unwrap();
        let (mut rx, _v2) = chat.subscribe(&id).unwrap();
        let previews = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let p2 = previews.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(Event::Status(st)) if st["preview"].is_string() => {
                        p2.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });
        chat.input(&id, "用中文写一段大约 150 字的话介绍猫，不要用任何工具", &[]).await.unwrap();
        wait(&chat, &id, "写完一段", 60, |s| s["status"]["phase"] == "idle" && last_text(s).chars().count() > 60).await;
        println!("预览推了 {} 次", previews.load(Ordering::SeqCst));
        assert!(previews.load(Ordering::SeqCst) > 0, "正在输出时要推预览");
        chat.input(&id, "用 AskUserQuestion 工具问我喜欢哪种颜色，选项 red 和 blue（单选）。拿到回答后只回复那个颜色的英文", &[]).await.unwrap();
        let s = wait(&chat, &id, "提问", 60, |s| s["status"]["phase"] == "approval").await;
        assert_eq!(s["status"]["pending"]["kind"], "question", "{}", s["status"]);
        let q = s["status"]["pending"]["input"]["questions"][0]["question"].as_str().unwrap().to_string();
        let pid = s["status"]["pending"]["id"].as_u64().unwrap();
        chat.answer(&id, &PermissionAnswer { id: pid, decision: "answer".into(), message: None, answers: Some(json!({ q: "blue" })) }).unwrap();
        let s = wait(&chat, &id, "按回答回复", 60, |s| s["status"]["phase"] == "idle" && last_text(s).to_lowercase().contains("blue")).await;
        println!("提问后：{}", last_text(&s));
        chat.setting(&id, "mode", "plan").await.unwrap();
        chat.input(&id, &format!("计划：在 {dir} 里新建 plan-e2e.txt 写入 x。计划只要一句话，马上用 ExitPlanMode 提交"), &[]).await.unwrap();
        let s = wait(&chat, &id, "计划确认", 90, |s| s["status"]["phase"] == "approval").await;
        assert_eq!(s["status"]["pending"]["kind"], "plan", "{}", s["status"]);
        chat.plan(&id, 1, None).await.unwrap();
        let s = wait(&chat, &id, "批准计划后做完", 90, |s| s["status"]["phase"] == "idle").await;
        assert_eq!(s["status"]["mode"], "acceptEdits");
        assert!(Path::new(&format!("{dir}/plan-e2e.txt")).is_file(), "批准计划、自动接受改动后写了文件");
        let _ = std::fs::remove_file(format!("{dir}/plan-e2e.txt"));
        // 图片
        let png = format!("{dir}/e2e.png");
        std::fs::write(&png, base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC").unwrap()).unwrap();
        chat.input(&id, "这张图片是什么颜色？只回复一个英文单词", &[png.clone()]).await.unwrap();
        let s = wait(&chat, &id, "看图", 60, |s| s["status"]["phase"] == "idle" && s["items"].as_array().unwrap().last().is_some_and(|i| i["k"] == "assistant")).await;
        println!("看图：{}", last_text(&s));
        let _ = std::fs::remove_file(&png);

        // 和终端里起的一样（docs/CLAUDE_SDK.md「和终端里的差别」）：环境、Artifact、/fast
        #[cfg(target_os = "linux")]
        {
            let pid = lock(&chat.inst(&id).st).sdk.proc.as_ref().and_then(|p| p.pid).expect("进程号");
            let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
            let env: Vec<String> = env.split(|b| *b == 0).map(|v| String::from_utf8_lossy(v).into_owned()).collect();
            let has = |k: &str| env.iter().find_map(|l| l.strip_prefix(&format!("{k}="))).map(String::from);
            assert!(has("SHELL").is_some(), "SHELL");
            assert!(has("CLAUDE_CODE_CHILD_SESSION").is_none() && has("TMUX").is_none(), "外层的标记去掉了");
            if std::env::var_os("CLAUDE_CODE_ARTIFACT").is_none() {
                assert_eq!(has("CLAUDE_CODE_ARTIFACT").as_deref(), Some("1"));
            }
        }
        chat.input(&id, "你现在能用的工具里，有没有名字正好是 Artifact 的？只回复 YES 或 NO", &[]).await.unwrap();
        let s = wait(&chat, &id, "Artifact", 60, |s| s["status"]["phase"] == "idle" && s["items"].as_array().unwrap().last().is_some_and(|i| i["k"] == "assistant")).await;
        println!("Artifact：{}", last_text(&s));
        assert!(last_text(&s).contains("YES"), "Artifact 工具没开");
        chat.input(&id, "/fast", &[]).await.unwrap();
        // claude 的回话是本地命令的输出（`command`）：开了，或者额度、模型不够时的原因，但不是“Agent SDK 里不能用”
        let fast = |s: &Value| s["items"].as_array().unwrap().iter().rev().find(|i| i["k"] == "command" && i["text"].as_str().is_some_and(|t| t.contains("Fast mode"))).map(|i| i["text"].to_string());
        let s = wait(&chat, &id, "/fast", 30, |s| s["status"]["phase"] == "idle" && fast(s).is_some()).await;
        println!("/fast：{}", fast(&s).unwrap());
        assert!(!fast(&s).unwrap().contains("Agent SDK"), "快速模式还是说 SDK 里不能用");

        // /clear：换一段新的
        chat.input(&id, "/clear", &[]).await.unwrap();
        let s = wait(&chat, &id, "新会话", 30, |s| s["status"]["session_id"].as_str().is_some_and(|x| x != sid)).await;
        println!("/clear 后：{}", s["status"]["session_id"]);

        let _ = std::fs::remove_file(&file);
        drop(viewer);
        chat.forget(&id);
    }

    #[tokio::test]
    async fn submit_dedup_shares_result_and_retries_failures() {
        let mut d = SubmitDedup::default();
        let a = d.claim("a").unwrap();
        let retry = d.claim("a").unwrap();
        assert!(Arc::ptr_eq(&a, &retry));
        assert!(!Arc::ptr_eq(&a, &d.claim("b").unwrap()));
        let result = a.get_or_init(|| async { (Instant::now(), Ok(json!({"delivered":false}))) }).await;
        assert_eq!(retry.get().unwrap().1.as_ref().unwrap(), result.1.as_ref().unwrap());
        let next = d.claim("a").unwrap();
        assert!(!Arc::ptr_eq(&a, &next));
        next.get_or_init(|| async { (Instant::now(), Ok(json!({"delivered":true,"fresh":true}))) }).await;
        assert!(Arc::ptr_eq(&next, &d.claim("a").unwrap()));
    }

    #[tokio::test]
    async fn forward_local_oauth_callback_validates_and_forwards() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // 拒绝非回环或非 http 链接
        assert!(forward_local_oauth_callback("https://example.com/auth/callback?code=1").await.is_err());
        assert!(forward_local_oauth_callback("http://127.0.0.1/no-port").await.is_err());
        assert!(forward_local_oauth_callback("not a url").await.is_err());

        // 启动一个本地 127.0.0.1 回环回调服务：/ok 返回 200，/redir 返回 302，/bad 返回 400
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.starts_with("GET /ok?") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
                } else if req.starts_with("GET /redir?") {
                    "HTTP/1.1 302 Found\r\nLocation: https://chatgpt.com/done\r\nContent-Length: 0\r\n\r\n"
                } else {
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 3\r\n\r\nbad"
                };
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        forward_local_oauth_callback(&format!("http://127.0.0.1:{port}/ok?code=abc&state=xyz")).await.unwrap();
        forward_local_oauth_callback(&format!("http://localhost:{port}/redir?code=abc&state=xyz")).await.unwrap();
        assert!(forward_local_oauth_callback(&format!("http://127.0.0.1:{port}/bad?code=abc")).await.is_err());
        srv.await.unwrap();
    }
}

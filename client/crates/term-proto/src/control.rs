//! Control and stream attachment IPC messages between `looklook-termd` and the host `looklook`
//! process (pure Rust `serde` types shared across `term-proto`, `termd`, and `looklook-client`).

use serde::{Deserialize, Serialize};

use crate::types::{CoreEvent, HistorySlice, ScreenSnapshot};

/// Daemon control IPC protocol version.
pub const TERMD_CONTROL_VERSION: u32 = 1;

/// Build identifier stamped into `looklook-termd` and `looklook` to trigger upgrades cleanly.
pub const fn default_binary_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Session creation parameters passed from `looklook` to `looklook-termd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionReq {
    pub id: String,
    pub cmd: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub env_remove: Vec<String>,
    pub cols: u16,
    pub rows: u16,
}

/// Capture formatting mode for daemon-side inspection queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    /// Active viewport with SGR ANSI escapes (matching `tmux capture-pane -e -p`).
    ScreenAnsi,
    /// Trailing `lines` across scrollback + screen with SGR ANSI escapes.
    RecentAnsi { lines: usize },
    /// Entire available scrollback + screen with SGR ANSI escapes.
    FullAnsi,
    /// Plain UTF-8 text joining soft-wrapped rows (`include_scrollback` includes history).
    PlainText { include_scrollback: bool },
}

/// Summary metadata about a session managed by `termd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    pub exit_code: Option<i32>,
    pub child_pid: u32,
    pub fg_pid: Option<u32>,
    pub fg_process: Option<String>,
    pub created_at_ms: i64,
    pub last_output_at_ms: i64,
    pub last_input_at_ms: i64,
    pub viewer_count: usize,
}

/// Pane process & status metadata matching `instances::Pane` fields (§4.6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInfo {
    pub id: String,
    pub alive: bool,
    pub exit_code: Option<i32>,
    pub pid: u32,
    pub fg_pid: Option<u32>,
    pub fg_process: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub last_activity_at_ms: i64,
    #[serde(default)]
    pub alt_screen: bool,
    #[serde(default)]
    pub mouse_active: bool,
}

/// Requests sent over a local Unix socket / Windows named pipe connection to `termd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlRequest {
    Ping,
    ShutdownIfIdle,
    BeginHandover { takeover_socket: String },
    CreateSession(CreateSessionReq),
    StopSession { id: String },
    ListSessions,
    GetPane { id: String },
    PanePids { id: String },
    SendKeys { id: String, keys: Vec<String> },
    SendLiteral { id: String, data: String },
    Paste { id: String, data: String },
    Resize { id: String, cols: u16, rows: u16 },
    Capture { id: String, mode: CaptureMode },
    History {
        id: String,
        epoch: Option<u64>,
        start_seq: Option<u64>,
        count: Option<u32>,
        tail_lines: Option<u32>,
    },
    OutputActivity,
    ListOrphans { known_ids: Vec<String> },
    SweepOrphans { keep_ids: Vec<String> },
    /// Upgrade this IPC connection to a duplex `looklook-term.v1` stream (`ClientMsg` up / zstd
    /// `ServerMsg` chunks down) for session `id`.
    OpenTermStream { id: String },
    /// Upgrade this IPC connection to a legacy ttyd-compatible raw byte stream (`LegacyUpMsg` up /
    /// `LegacyDownMsg` down) for session `id`.
    OpenLegacyStream {
        id: String,
        cols: u16,
        rows: u16,
        client_id: String,
    },
    /// Return the current structured `ScreenSnapshot` (cells, style table, cursor, modes, title, cwd)
    /// without round-tripping through ANSI SGR text.
    Snapshot { id: String },
    /// Upgrade this IPC connection to a push stream of `SessionEventMsg` frames.
    /// `id = Some(sid)` filters to one session; `id = None` streams events for all sessions.
    SubscribeEvents { id: Option<String> },
    /// Set or update a keyed status pill on an active session (e.g. `key = "agent"`, `label = "Waiting"`).
    SetStatus {
        id: String,
        key: String,
        label: String,
        tone: Option<String>,
        icon: Option<String>,
        priority: i32,
    },
    /// Clear one status pill (`key = Some(k)`) or all status pills (`key = None`) on a session.
    ClearStatus { id: String, key: Option<String> },
    /// Push a structured notification (e.g. from an explicit Hook/gateway call) into the same
    /// unread lifecycle as OSC 9/99/777 notifications.
    PushNotify {
        id: String,
        source: String,
        title: Option<String>,
        body: String,
    },
    /// Mark all unread notifications on a session as read (e.g. when the user focuses the pane).
    MarkRead { id: String },
    /// Query keyed status pills and unread notification metadata (`id = None` returns all sessions).
    GetAgentMeta { id: Option<String> },
}

/// Keyed sidebar/header status badge attached to a terminal session (cmux-inspired, multi-source safe).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusPill {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub priority: i32,
    pub updated_at_ms: i64,
}

/// Last notification recorded for a session (from OSC 9/99/777 or explicit `PushNotify`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionNotification {
    pub source: String,
    pub title: Option<String>,
    pub body: String,
    pub at_ms: i64,
}

/// Aggregated agent/status/unread metadata for one session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAgentMeta {
    pub id: String,
    pub statuses: Vec<StatusPill>,
    pub unread_count: u32,
    pub last_notify: Option<SessionNotification>,
}

/// Responses returned by `termd` for synchronous control requests and stream upgrades.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlResponse {
    Pong {
        control_version: u32,
        protocol_version: String,
        binary_version: String,
        pid: u32,
        session_count: usize,
        handover_supported: bool,
    },
    Ok {
        changed: bool,
    },
    Session(SessionInfo),
    Sessions(Vec<SessionInfo>),
    Pane(Option<PaneInfo>),
    Pids(Vec<u32>),
    Text(Option<String>),
    History {
        slice: Option<HistorySlice>,
        epoch_mismatch: bool,
    },
    Activity(Vec<(String, i64)>),
    Ids(Vec<String>),
    StreamReady,
    Error {
        code: String,
        message: String,
    },
    Snapshot(Option<ScreenSnapshot>),
    AgentMeta(Vec<SessionAgentMeta>),
}

/// Asynchronous events pushed over an upgraded `SubscribeEvents` IPC stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionEventMsg {
    /// A terminal state-machine event (Title, Bell, CwdChanged, Progress, PromptMark, Notify, etc.).
    Core {
        session_id: String,
        event: CoreEvent,
    },
    /// Viewport content changed (monotonic per-session generation counter + timestamp).
    ScreenDirty {
        session_id: String,
        generation: u64,
        at_ms: i64,
    },
    /// The PTY child process exited.
    Exited {
        session_id: String,
        exit_code: Option<i32>,
    },
    /// Session was stopped/removed from the daemon.
    Closed {
        session_id: String,
        reason: String,
    },
    /// Keyed status pills changed for this session (sorted by descending priority, then key).
    StatusChanged {
        session_id: String,
        statuses: Vec<StatusPill>,
    },
    /// Unread notification count changed (incremented on OSC/PushNotify, cleared on user input/MarkRead).
    UnreadChanged {
        session_id: String,
        unread_count: u32,
        last_notify: Option<SessionNotification>,
    },
}

impl SessionEventMsg {
    pub fn session_id(&self) -> &str {
        match self {
            Self::Core { session_id, .. }
            | Self::ScreenDirty { session_id, .. }
            | Self::Exited { session_id, .. }
            | Self::Closed { session_id, .. }
            | Self::StatusChanged { session_id, .. }
            | Self::UnreadChanged { session_id, .. } => session_id,
        }
    }
}

/// Framing packets exchanged after `OpenTermStream` succeeds (`StreamReady`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TermStreamDown {
    /// Pre-compressed zstd chunk encoding one or more `ServerMsg`s on this viewer's stream.
    ZstdChunk(Vec<u8>),
    /// Uncompressed fallback or control notice if needed.
    Closed { reason: String },
}

/// Messages sent from `looklook` gateway to `termd` on an `OpenLegacyStream` connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegacyUpMsg {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    NoteActivity,
}

/// Messages sent from `termd` to `looklook` gateway on an `OpenLegacyStream` connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegacyDownMsg {
    Init {
        backlog: Vec<u8>,
        title: Option<String>,
    },
    Output(Vec<u8>),
    Title(String),
    Exited {
        exit_code: Option<i32>,
    },
}

//! Unified structured data models for terminal-driven AI agents.

use serde::{Deserialize, Serialize};
use term_proto::types::{ProgressState, PromptMarkKind};

pub use crate::native::model::*;

/// Supported CLI coding agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    Agy,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn default_bin(self) -> &'static str {
        self.as_str()
    }
}

/// Terminal-level events intercepted from VT / OSC streams (including OSC 9/99/777).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    Title { title: Option<String> },
    Bell,
    CwdChanged { cwd: String },
    Progress { state: String, percent: Option<u8> },
    PromptMark { kind: String, exit_code: Option<i32> },
    AltScreen { active: bool },
    Notify { source: String, title: Option<String>, body: String },
}

impl TerminalEvent {
    pub fn from_progress(p: ProgressState) -> Self {
        match p {
            ProgressState::Hidden => Self::Progress { state: "hidden".into(), percent: None },
            ProgressState::Normal(v) => Self::Progress { state: "normal".into(), percent: Some(v) },
            ProgressState::Error(v) => Self::Progress { state: "error".into(), percent: Some(v) },
            ProgressState::Indeterminate => Self::Progress { state: "indeterminate".into(), percent: None },
            ProgressState::Paused(v) => Self::Progress { state: "paused".into(), percent: Some(v) },
        }
    }

    pub fn from_prompt_mark(m: PromptMarkKind) -> Self {
        match m {
            PromptMarkKind::PromptStart => Self::PromptMark { kind: "prompt_start".into(), exit_code: None },
            PromptMarkKind::CommandStart => Self::PromptMark { kind: "command_start".into(), exit_code: None },
            PromptMarkKind::CommandExecuted => Self::PromptMark { kind: "command_executed".into(), exit_code: None },
            PromptMarkKind::CommandFinished(c) => Self::PromptMark { kind: "command_finished".into(), exit_code: c },
        }
    }
}

/// Structured approval decision mapped to TUI dialog options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    Allow,
    AllowSession,
    Deny { reason: Option<String> },
}

/// Result returned by any driver operation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub action: String,
    pub detail: String,
    pub state: AgentState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

impl ActionResult {
    pub fn ok(action: impl Into<String>, detail: impl Into<String>, state: AgentState) -> Self {
        Self {
            ok: true,
            action: action.into(),
            detail: detail.into(),
            state,
            payload: None,
        }
    }

    pub fn with_payload(mut self, payload: serde_json::Value) -> Self {
        self.payload = Some(payload);
        self
    }

    pub fn err(action: impl Into<String>, detail: impl Into<String>, state: AgentState) -> Self {
        Self {
            ok: false,
            action: action.into(),
            detail: detail.into(),
            state,
            payload: None,
        }
    }
}

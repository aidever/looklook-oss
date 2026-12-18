//! Unified structured data models for terminal-driven AI agents.

use serde::{Deserialize, Serialize};

/// Blocker detected on startup or during a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockerKind {
    TrustFolder,
    BypassWarning,
    Onboarding,
    LoggedOut,
    UpdatePrompt,
}

/// Semantic category of an interactive TUI dialog / modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogKind {
    Permission,
    Question,
    Plan,
    RateLimit,
    Rewind,
    Picker,
    Confirm,
}

/// One selectable option extracted from the VT screen grid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogOption {
    pub index: usize,
    pub number: Option<u8>,
    pub label: String,
    pub selected: bool,
}

/// Structured representation of an active modal/dialog on screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogModel {
    pub kind: DialogKind,
    pub title: String,
    pub body: Vec<String>,
    pub options: Vec<DialogOption>,
    pub selected: Option<usize>,
}

/// High-level agent state classified directly from the structured VT grid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AgentState {
    Booting,
    Blocker {
        blocker: BlockerKind,
        summary: String,
    },
    Idle {
        input_text: String,
        model: Option<String>,
        mode: Option<String>,
    },
    Working {
        activity: String,
        input_text: String,
        can_interrupt: bool,
    },
    RateLimited {
        reset_hint: String,
        can_cancel: bool,
    },
    Dialog(DialogModel),
    Exited {
        exit_code: Option<i32>,
    },
}

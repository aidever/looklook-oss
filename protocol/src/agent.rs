//! Optional JSON observations on agent-tui. The client owns state and dialog
//! payloads. These observations are never commands or permissions.
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DriverEvent<S, D> {
    /// Replace indexed viewport rows, including rows erased to empty strings.
    /// On reset discard the previous viewport first. This is not a transcript.
    Output {
        reset: bool,
        alt_screen: bool,
        cols: u16,
        rows: Vec<(usize, String)>,
    },
    StateChanged {
        state: S,
    },
    ApprovalRequested {
        dialog: D,
    },
    RateLimited {
        reset_hint: Option<String>,
        can_cancel: bool,
    },
    Exited {
        exit_code: Option<i32>,
    },
}

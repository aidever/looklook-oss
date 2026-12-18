//! Low-level terminal session wrapping `termd::pty::PlatformPty` + `term_core::AlacrittyCore`.
//!
//! Key upgrades over raw `capture-pane` scraping:
//! 1. Reads structured `ScreenSnapshot` cells directly (`StyleFlags::DIM` / `INVERSE`, cursor, modes)
//!    instead of round-tripping through ANSI SGR strings and regex stripping.
//! 2. Intercepts `CoreEvent` + `OSC 9` / `OSC 99` / `OSC 777` desktop notifications in-band.
//! 3. Sanitizes Bracketed Paste payloads against `\x1b[201~` breakout and adapts key encodings
//!    to the active `DECCKM` (`app_cursor`) mode.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use term_core::{AlacrittyCore, CoreConfig, TerminalCore};
use term_proto::types::{CellSpacer, CoreEvent, ScreenSnapshot, StyleFlags};
use termd::keys::translate_tmux_keys;
use termd::pty::{PlatformPty, PtyEvent};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::model::TerminalEvent;

/// One structured row extracted directly from `ScreenSnapshot` cells.
#[derive(Clone, Debug)]
pub struct GridLine {
    /// All visible text on this row (trimmed of trailing blanks).
    pub plain: String,
    /// Only non-DIM text (strips gray placeholder / ghost suggestions natively via cell flags).
    pub bright: String,
    /// Whether any non-blank cell on this row carries `StyleFlags::INVERSE` (selection highlight).
    pub has_inverse: bool,
}

/// Structured view over the current terminal viewport.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct GridView {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<GridLine>,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub alt_screen: bool,
    pub bracketed_paste: bool,
    pub app_cursor: bool,
    pub title: Option<String>,
}

impl GridView {
    pub fn from_snapshot(snap: &ScreenSnapshot) -> Self {
        let mut lines = Vec::with_capacity(snap.lines.len());
        let default_style = term_proto::types::Style::default();
        for row in &snap.lines {
            let last_non_empty = row
                .cells
                .iter()
                .rposition(|c| !c.is_blank_default() && c.spacer != CellSpacer::WideLeading);
            let end = last_non_empty.map_or(0, |idx| idx + 1);
            let mut plain = String::new();
            let mut bright = String::new();
            let mut has_inverse = false;
            let mut held_inverse: Option<char> = None;

            for cell in row.cells.iter().take(end) {
                if cell.spacer != CellSpacer::None {
                    continue;
                }
                let style = snap
                    .style_table
                    .styles
                    .get(cell.style_id as usize)
                    .unwrap_or(&default_style);
                let is_dim = style.flags.contains(StyleFlags::DIM);
                let is_inv = style.flags.contains(StyleFlags::INVERSE);
                if is_inv && cell.c != ' ' {
                    has_inverse = true;
                }

                plain.push(cell.c);
                plain.push_str(&cell.extra);

                // If cursor (INVERSE) sits on the first char of a DIM placeholder,
                // decide whether it belongs to `bright` based on the following cell.
                if let Some(hc) = held_inverse.take() {
                    if !is_dim {
                        bright.push(hc);
                    }
                }
                if is_inv && !is_dim && cell.extra.is_empty() {
                    held_inverse = Some(cell.c);
                } else if !is_dim {
                    bright.push(cell.c);
                    bright.push_str(&cell.extra);
                }
            }
            if let Some(hc) = held_inverse.take() {
                bright.push(hc);
            }

            lines.push(GridLine {
                plain: plain.trim_end().to_string(),
                bright: bright.trim_end().to_string(),
                has_inverse,
            });
        }

        Self {
            cols: snap.cols,
            rows: snap.rows,
            lines,
            cursor_row: snap.cursor.row,
            cursor_col: snap.cursor.col,
            alt_screen: snap.modes.alt_screen,
            bracketed_paste: snap.modes.bracketed_paste,
            app_cursor: snap.modes.app_cursor,
            title: snap.title.clone(),
        }
    }

    /// Build a synthetic `GridView` from plain lines (for unit tests).
    #[cfg(test)]
    pub fn from_plain_lines(raw: &str) -> Self {
        let lines = raw
            .lines()
            .map(|l| GridLine {
                plain: l.trim_end().to_string(),
                bright: l.trim_end().to_string(),
                has_inverse: false,
            })
            .collect();
        Self {
            cols: 160,
            rows: 48,
            lines,
            cursor_row: 0,
            cursor_col: 0,
            alt_screen: false,
            bracketed_paste: true,
            app_cursor: false,
            title: None,
        }
    }

    /// Feed a real ANSI capture (such as `tmux capture-pane -e -p`) through `AlacrittyCore`
    /// so tests exercise the exact same VT cell flags (`DIM`, `INVERSE`, OSC 8) as live PTY sessions.
    #[cfg(test)]
    pub fn from_ansi_capture(raw: &str, cols: u16, rows: u16) -> Self {
        let mut core = AlacrittyCore::new(CoreConfig {
            cols,
            rows,
            ..CoreConfig::default()
        })
        .expect("AlacrittyCore::new");
        // Normalize bare LF to CRLF for VT feeding.
        let normalized = raw.replace("\r\n", "\n").replace('\n', "\r\n");
        core.feed_bytes(normalized.as_bytes());
        core.flush_sync();
        Self::from_snapshot(&core.snapshot())
    }

    pub fn non_empty_tail(&self, max_lines: usize) -> &[GridLine] {
        let mut end = self.lines.len();
        while end > 0 && self.lines[end - 1].plain.trim().is_empty() {
            end -= 1;
        }
        let start = end.saturating_sub(max_lines);
        &self.lines[start..end]
    }

    pub fn plain_text(&self) -> String {
        let mut end = self.lines.len();
        while end > 0 && self.lines[end - 1].plain.trim().is_empty() {
            end -= 1;
        }
        self.lines[..end]
            .iter()
            .map(|l| l.plain.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Live PTY + `AlacrittyCore` session.
pub struct TerminalSession {
    pty: PlatformPty,
    core: AlacrittyCore,
    rx: UnboundedReceiver<PtyEvent>,
    events: Vec<TerminalEvent>,
    pub closed: bool,
    pub exit_code: Option<i32>,
    last_output: Instant,
}

impl TerminalSession {
    pub fn spawn(
        id: &str,
        cmd: String,
        args: Vec<String>,
        cwd: &Path,
        env: Vec<(String, String)>,
        cols: u16,
        rows: u16,
    ) -> Result<Self> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let req = term_proto::CreateSessionReq {
            id: id.into(),
            cmd,
            args,
            cwd: cwd.display().to_string(),
            env,
            env_remove: vec![
                "TMUX".into(),
                "TMUX_PANE".into(),
                "CLAUDECODE".into(),
                "CLAUDE_CODE_ENTRYPOINT".into(),
            ],
            cols,
            rows,
        };
        let pty = PlatformPty::spawn(&req, tx)?;
        let core = AlacrittyCore::new(CoreConfig {
            cols,
            rows,
            ..CoreConfig::default()
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Self {
            pty,
            core,
            rx,
            events: Vec::new(),
            closed: false,
            exit_code: None,
            last_output: Instant::now(),
        })
    }

    /// Pump incoming PTY output for up to `dur`, updating the VT grid and event queue.
    pub async fn pump(&mut self, dur: Duration) -> bool {
        let end = tokio::time::Instant::now() + dur;
        let mut got_bytes = false;
        loop {
            match tokio::time::timeout_at(end, self.rx.recv()).await {
                Ok(Some(PtyEvent::Output(b))) => {
                    got_bytes = true;
                    self.last_output = Instant::now();
                    self.ingest(&b);
                }
                Ok(Some(PtyEvent::Closed { exit_code })) => {
                    self.closed = true;
                    self.exit_code = exit_code;
                    return got_bytes;
                }
                Ok(None) => {
                    self.closed = true;
                    return got_bytes;
                }
                Err(_) => return got_bytes,
            }
        }
    }

    /// Wait until output has been quiet for `quiet` ms (or `max_wait` elapses).
    pub async fn wait_settle(&mut self, quiet: Duration, max_wait: Duration) {
        let deadline = Instant::now() + max_wait;
        while Instant::now() < deadline && !self.closed {
            let got = self.pump(Duration::from_millis(60)).await;
            if !got && self.last_output.elapsed() >= quiet && !self.core.in_sync_update() {
                break;
            }
        }
    }

    fn ingest(&mut self, bytes: &[u8]) {
        self.core.feed_bytes(bytes);
        for ev in self.core.take_events() {
            match ev {
                CoreEvent::PtyWrite(reply) => {
                    let _ = self.pty.write_all(&reply);
                }
                CoreEvent::Title(title) => self.events.push(TerminalEvent::Title { title }),
                CoreEvent::Bell => self.events.push(TerminalEvent::Bell),
                CoreEvent::CwdChanged(cwd) => self.events.push(TerminalEvent::CwdChanged { cwd }),
                CoreEvent::Progress(p) => self.events.push(TerminalEvent::from_progress(p)),
                CoreEvent::PromptMark(m) => self.events.push(TerminalEvent::from_prompt_mark(m)),
                CoreEvent::AltScreenChanged(active) => {
                    self.events.push(TerminalEvent::AltScreen { active })
                }
                CoreEvent::Notify {
                    source,
                    title,
                    body,
                } => self.events.push(TerminalEvent::Notify {
                    source,
                    title,
                    body,
                }),
                CoreEvent::ClipboardStore(_) | CoreEvent::ScrollbackCleared { .. } => {}
            }
        }
    }

    pub fn grid(&mut self) -> GridView {
        self.core.flush_sync();
        GridView::from_snapshot(&self.core.snapshot())
    }

    pub fn take_events(&mut self) -> Vec<TerminalEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn send_keys(&self, keys: &[&str]) -> Result<()> {
        let app_cursor = self.core.modes().app_cursor;
        let owned: Vec<String> = keys.iter().map(|s| (*s).to_string()).collect();
        let bytes = translate_tmux_keys(&owned, app_cursor);
        self.pty.write_all(&bytes)?;
        Ok(())
    }

    pub fn send_literal(&self, text: &str) -> Result<()> {
        self.pty.write_all(text.as_bytes())?;
        Ok(())
    }

    /// Safe bracketed paste: strips `\x1b[201~` so user text cannot break out of paste framing.
    pub fn paste(&self, text: &str) -> Result<()> {
        let sanitized = text.replace("\x1b[201~", "");
        if self.core.modes().bracketed_paste {
            let mut framed = Vec::with_capacity(sanitized.len() + 12);
            framed.extend_from_slice(b"\x1b[200~");
            framed.extend_from_slice(sanitized.as_bytes());
            framed.extend_from_slice(b"\x1b[201~");
            self.pty.write_all(&framed)?;
        } else {
            self.pty.write_all(sanitized.as_bytes())?;
        }
        Ok(())
    }

    pub fn terminate(&mut self) {
        self.pty.terminate();
        self.closed = true;
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.pty.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_osc_scanner_parses_osc9_99_777_and_skips_progress() {
        let mut core = AlacrittyCore::new(CoreConfig::default()).unwrap();
        core.feed_bytes(
            b"\x1b]9;4;1;50\x07\x1b]9;Approval needed\x07\x1b]99;i=1:p=body;Task done\x1b\\\x1b]777;notify;Codex;Waiting for input\x07",
        );
        let notify: Vec<_> = core
            .take_events()
            .into_iter()
            .filter_map(|ev| match ev {
                CoreEvent::Notify { source, title, body } => {
                    Some(TerminalEvent::Notify { source, title, body })
                }
                _ => None,
            })
            .collect();
        assert_eq!(notify.len(), 3);
        assert_eq!(
            notify[0],
            TerminalEvent::Notify {
                source: "osc9".into(),
                title: None,
                body: "Approval needed".into()
            }
        );
        assert_eq!(
            notify[1],
            TerminalEvent::Notify {
                source: "osc99".into(),
                title: None,
                body: "Task done".into()
            }
        );
        assert_eq!(
            notify[2],
            TerminalEvent::Notify {
                source: "osc777".into(),
                title: Some("Codex".into()),
                body: "Waiting for input".into()
            }
        );
    }
}

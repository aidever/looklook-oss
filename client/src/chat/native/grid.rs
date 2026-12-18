#[cfg(test)]
use term_core::{AlacrittyCore, CoreConfig, TerminalCore};
use term_proto::types::{CellSpacer, ScreenSnapshot, StyleFlags};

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
#[derive(Clone, Debug, Default)]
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
}

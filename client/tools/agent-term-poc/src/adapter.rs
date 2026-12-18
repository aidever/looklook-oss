//! Thin per-agent screen classifiers & command mappings (Claude Code, Codex, Agy).
//!
//! Each adapter maps the structured VT `GridView` into `AgentState` and declares
//! agent-specific slash commands / key bindings.

use crate::model::{AgentKind, AgentState, BlockerKind, DialogKind, DialogModel, DialogOption};
use crate::term::{GridLine, GridView};

/// How permission mode switching is performed for an agent.
#[derive(Clone, Copy, Debug)]
pub enum ModeSwitchStrategy {
    /// Cycle with Shift+Tab (`BTab`) until the status line matches the target mode.
    CycleShiftTab,
    /// Open a slash-command picker (e.g. `/permissions` or `/mode`) and pick the matching option.
    SlashPicker(&'static str),
}

pub trait AgentAdapter: Send + Sync {
    #[allow(dead_code)]
    fn kind(&self) -> AgentKind;
    fn classify(&self, grid: &GridView) -> AgentState;

    /// Slash command for clearing / starting a fresh conversation.
    fn clear_cmd(&self) -> &'static str {
        "/clear"
    }
    /// Slash command for compacting context.
    fn compact_cmd(&self) -> &'static str {
        "/compact"
    }
    /// Slash command for model selection.
    fn model_cmd(&self) -> &'static str {
        "/model"
    }
    /// Slash command for effort selection (None if folded into `/model`).
    fn effort_cmd(&self) -> Option<&'static str> {
        Some("/effort")
    }
    /// Slash command for usage / status overlay.
    fn usage_cmd(&self) -> &'static str {
        "/usage"
    }
    /// Slash command for rewinding conversation.
    fn rewind_cmd(&self) -> &'static str {
        "/rewind"
    }
    /// Slash command for fast mode toggle (None if unsupported).
    fn fast_cmd(&self) -> Option<&'static str> {
        Some("/fast")
    }
    /// Strategy for switching permission mode.
    fn mode_strategy(&self) -> ModeSwitchStrategy;
}

pub fn adapter_for(kind: AgentKind) -> Box<dyn AgentAdapter> {
    match kind {
        AgentKind::Claude => Box::new(ClaudeAdapter),
        AgentKind::Codex => Box::new(CodexAdapter),
        AgentKind::Agy => Box::new(AgyAdapter),
    }
}

// ============================================================================
// Shared structured grid helpers
// ============================================================================

const SPINNERS: &[char] = &['·', '✢', '✳', '✶', '✻', '✽', '*', '∗', '⏺', '◆'];

fn is_rule(line: &str) -> bool {
    let t = line.trim();
    let count = t
        .chars()
        .filter(|&c| matches!(c, '─' | '━' | '▔' | '▁' | '╌'))
        .count();
    count >= 16 && count * 10 >= t.chars().count().max(1) * 8
}

fn is_top_rule(line: &str) -> bool {
    is_rule(line) || line.trim_end().ends_with(" ─")
}

fn parse_numbered_prefix(s: &str) -> Option<(u8, String)> {
    let trimmed = s.trim_start();
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 2 {
        return None;
    }
    let rest = &trimmed[digits..];
    if !rest.starts_with('.') && !rest.starts_with(')') {
        return None;
    }
    if rest.len() > 1 && !rest[1..].starts_with(' ') && !rest[1..].starts_with('\u{a0}') {
        return None;
    }
    let num = trimmed[..digits].parse::<u8>().ok()?;
    Some((num, rest[1..].trim().to_string()))
}

fn is_slider_row(t: &str) -> bool {
    let low = t.to_lowercase();
    (low.starts_with("effort") && (t.contains('◂') || t.contains('▸') || t.contains('━')))
        || (t.contains('◂') && t.contains('▸'))
}

fn infer_dialog_kind(title: &str, body: &[String], options: &[DialogOption]) -> DialogKind {
    let mut joined = title.to_lowercase();
    for b in body {
        joined.push(' ');
        joined.push_str(&b.to_lowercase());
    }
    for o in options {
        joined.push(' ');
        joined.push_str(&o.label.to_lowercase());
    }
    if joined.contains("stop and wait for limit to reset")
        || joined.contains("wait here, then continue automatically")
        || joined.contains("switch to usage credits")
    {
        DialogKind::RateLimit
    } else if joined.contains("rewind conversation") || joined.contains("rewind to") {
        DialogKind::Rewind
    } else if joined.contains("ready to execute")
        || joined.contains("ready to code?")
        || joined.contains("would you like to proceed")
        || joined.contains("approve plan")
    {
        DialogKind::Plan
    } else if joined.contains("allow")
        || joined.contains("approve")
        || joined.contains("permission")
        || joined.contains("run command")
        || joined.contains("do you want to")
        || joined.contains("don't ask again")
        || joined.contains("yes, proceed")
    {
        DialogKind::Permission
    } else if joined.contains("select model")
        || joined.contains("switch model")
        || joined.contains("choose model")
        || joined.contains("reasoning effort")
        || joined.contains("approval mode")
    {
        DialogKind::Picker
    } else if title.ends_with('?')
        || title.ends_with('？')
        || body.iter().any(|b| b.ends_with('?') || b.ends_with('？'))
        || options
            .iter()
            .any(|o| o.label.to_lowercase().contains("type something"))
    {
        DialogKind::Question
    } else {
        DialogKind::Confirm
    }
}

/// Extract a selector / numbered dialog from the bottom viewport lines.
///
/// Anchors on the last cursor-marked option and trims above the preceding horizontal divider so
/// numbered lists inside an earlier plan/message body are never mixed into dialog options.
fn parse_dialog_from_lines(lines: &[GridLine], cursor_glyphs: &[char]) -> Option<DialogModel> {
    let has_nav_hint = lines.iter().any(|l| {
        let low = l.plain.to_lowercase();
        low.contains("enter to select")
            || low.contains("enter select")
            || low.contains("enter to confirm")
            || low.contains("enter continue")
            || low.contains("esc to cancel")
            || low.contains("esc cancel")
            || low.contains("esc back")
            || low.contains("↑/↓")
            || low.contains("up/down")
    });

    // Find the last row that starts with a cursor glyph (`❯`, `›`, `>`).
    let anchor_cursor = lines.iter().rposition(|line| {
        let t = line.plain.trim_start();
        cursor_glyphs.iter().any(|&g| {
            t.strip_prefix(g)
                .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('\u{a0}'))
        })
    });

    // Bound the option scan above `anchor_cursor` at the last horizontal divider so plan steps
    // (e.g. `1. Use Write tool...`) above the divider do not pollute the bottom option menu.
    let scan_start = match anchor_cursor {
        Some(pos) => lines[..pos]
            .iter()
            .rposition(|l| is_rule(&l.plain))
            .map(|r| r + 1)
            .unwrap_or(0),
        None => 0,
    };

    let slice = &lines[scan_start..];
    fn strip_cursor<'a>(t: &'a str, glyphs: &[char]) -> (bool, &'a str) {
        for &g in glyphs {
            if let Some(rest) = t.strip_prefix(g) {
                if rest.starts_with(' ') || rest.starts_with('\u{a0}') || rest.is_empty() {
                    return (true, rest.trim_start());
                }
            }
        }
        (false, t)
    }

    // Pass 1: numbered options (`❯ 1. Yes` / `  2. No`). Prefer numbered mode whenever present so
    // earlier history lines starting with `› ` (like user messages in Codex) are never mistaken
    // for unnumbered picker options.
    let mut options: Vec<DialogOption> = Vec::new();
    let mut first_opt_row: Option<usize> = None;

    for (idx, line) in slice.iter().enumerate() {
        let t = line.plain.trim();
        if t.is_empty() || is_rule(t) || is_slider_row(t) {
            continue;
        }
        let (cursor_hit, after_cursor) = strip_cursor(t, cursor_glyphs);
        if let Some((num, label)) = parse_numbered_prefix(after_cursor) {
            if !label.is_empty() {
                first_opt_row.get_or_insert(idx);
                options.push(DialogOption {
                    index: options.len(),
                    number: Some(num),
                    label,
                    selected: cursor_hit || line.has_inverse,
                });
            }
        }
    }

    // Pass 2: unnumbered picker (e.g. Agy `/model`, `/rewind`, or trust/bypass dialogs without numbers).
    // Collect contiguous sibling rows around the last cursor row so earlier screen text is excluded.
    if options.is_empty() && has_nav_hint {
        if let Some(rel_anchor) = anchor_cursor.and_then(|pos| pos.checked_sub(scan_start)) {
            let is_picker_item = |line: &GridLine| -> Option<(bool, String)> {
                let t = line.plain.trim();
                if t.is_empty()
                    || is_rule(t)
                    || is_slider_row(t)
                    || t.starts_with("Keyboard:")
                    || t.starts_with("Enter ")
                    || t.starts_with("Esc ")
                    || t.starts_with("Search:")
                {
                    return None;
                }
                let (cursor_hit, after) = strip_cursor(t, cursor_glyphs);
                if cursor_hit && !after.is_empty() {
                    return Some((true, after.to_string()));
                }
                // Sibling option row indented by 2 spaces (not 4+ spaces sub-metadata like `(1m ago)`).
                if line.plain.starts_with("  ") && !line.plain.starts_with("    ") {
                    return Some((line.has_inverse, t.to_string()));
                }
                None
            };

            // Expand upward from anchor_cursor across contiguous picker items (allowing indented metadata).
            let mut start = rel_anchor;
            while start > 0 {
                let prev = &slice[start - 1];
                let t = prev.plain.trim();
                if is_picker_item(prev).is_some() {
                    start -= 1;
                } else if prev.plain.starts_with("    ") || t.starts_with('(') {
                    // Metadata line under a picker item (e.g. `    (1m ago)` in Agy rewind)
                    if start >= 2 && is_picker_item(&slice[start - 2]).is_some() {
                        start -= 1;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }

            // Expand downward from anchor_cursor.
            let mut end = rel_anchor + 1;
            while end < slice.len() {
                let cur = &slice[end];
                let t = cur.plain.trim();
                if is_picker_item(cur).is_some() {
                    end += 1;
                } else if cur.plain.starts_with("    ") || t.starts_with('(') {
                    end += 1;
                } else {
                    break;
                }
            }

            for (idx, line) in slice[start..end].iter().enumerate() {
                if let Some((selected, label)) = is_picker_item(line) {
                    first_opt_row.get_or_insert(start + idx);
                    options.push(DialogOption {
                        index: options.len(),
                        number: None,
                        label,
                        selected,
                    });
                }
            }
        }
    }

    if options.is_empty() {
        return None;
    }

    let first_row = first_opt_row.unwrap_or(0);
    let mut header_lines: Vec<String> = slice[..first_row]
        .iter()
        .rev()
        .take(8)
        .map(|l| l.plain.trim().trim_matches('│').trim().to_string())
        .filter(|s| !s.is_empty() && !is_rule(s) && s != ">" && s != "❯" && s != "›")
        .collect();
    header_lines.reverse();

    let title = header_lines.first().cloned().unwrap_or_default();
    let body = if header_lines.len() > 1 {
        header_lines[1..].to_vec()
    } else {
        Vec::new()
    };
    let selected = options.iter().position(|o| o.selected);
    let kind = infer_dialog_kind(&title, &body, &options);

    Some(DialogModel {
        kind,
        title,
        body,
        options,
        selected,
    })
}

fn detect_common_blocker(plain_lower: &str) -> Option<(BlockerKind, String)> {
    if plain_lower.contains("select login method")
        || (plain_lower.contains("/login") && plain_lower.contains("not logged in"))
        || plain_lower.contains("log in with google")
        || plain_lower.contains("sign in with google")
        || plain_lower.contains("sign in with chatgpt")
        || plain_lower.contains("provide your own api key")
        || plain_lower.contains("authentication required")
    {
        return Some((BlockerKind::LoggedOut, "Authentication required".into()));
    }
    if (plain_lower.contains("bypass permissions mode") || plain_lower.contains("dangerously-skip-permissions"))
        && (plain_lower.contains("yes, i accept") || plain_lower.contains("accept all responsibility"))
    {
        return Some((
            BlockerKind::BypassWarning,
            "Bypass permissions warning confirmation".into(),
        ));
    }
    if plain_lower.contains("trust this folder")
        || plain_lower.contains("i trust this folder")
        || plain_lower.contains("trust and continue")
        || plain_lower.contains("do you trust the contents of this")
        || plain_lower.contains("yes, i trust this")
    {
        return Some((BlockerKind::TrustFolder, "Workspace trust confirmation".into()));
    }
    if plain_lower.contains("choose the text style")
        || (plain_lower.contains("security notes") && plain_lower.contains("press enter to continue"))
        || (plain_lower.contains("terminal setup") && plain_lower.contains("shift+enter"))
        || (plain_lower.contains("recommended settings") && plain_lower.contains("press enter"))
    {
        return Some((BlockerKind::Onboarding, "First-run onboarding prompt".into()));
    }
    if plain_lower.contains("update available") && plain_lower.contains("skip") {
        return Some((BlockerKind::UpdatePrompt, "CLI update prompt".into()));
    }
    None
}

fn detect_rate_limit_wait(lines: &[GridLine]) -> Option<String> {
    const KEYS: [&str; 2] = ["Continuing automatically ", "Continuing shortly"];
    for line in lines.iter().rev() {
        let t = line.plain.as_str();
        if !t.contains("esc to cancel") {
            continue;
        }
        for key in KEYS {
            if let Some(i) = t.find(key) {
                let when = if key.ends_with(' ') {
                    t[i + key.len()..].split('·').next().unwrap_or("").trim()
                } else {
                    "shortly"
                };
                if !when.is_empty() {
                    return Some(when.to_string());
                }
            }
        }
    }
    None
}

/// Extract model name from a status line, splitting first on wide column gaps (`  `) so left-side
/// hints like `Press up to edit queued messages       Gemini 4 Neon` are never glued onto the model.
fn extract_model_hint(status: &str) -> Option<String> {
    let mut best: Option<String> = None;
    for col in status.split("  ") {
        let col = col.trim();
        if col.is_empty() {
            continue;
        }
        for token in col.split(['|', '·', '•']) {
            let t = token.trim();
            if t.is_empty() {
                continue;
            }
            let low = t.to_lowercase();
            // Skip sentences / shortcuts that just happen to mention a brand word.
            if low.contains("press ") || low.contains("shift+tab") || low.contains("shortcuts") {
                continue;
            }
            if low.contains("claude")
                || low.contains("opus")
                || low.contains("sonnet")
                || low.contains("haiku")
                || low.contains("fable")
                || low.contains("gpt-")
                || low.contains("o3")
                || low.contains("o4")
                || low.contains("codex")
                || low.contains("gemini")
            {
                best = Some(t.to_string());
            }
        }
    }
    best
}

// ============================================================================
// 1. Claude Code Adapter
// ============================================================================

pub struct ClaudeAdapter;

impl AgentAdapter for ClaudeAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn mode_strategy(&self) -> ModeSwitchStrategy {
        ModeSwitchStrategy::CycleShiftTab
    }

    fn classify(&self, grid: &GridView) -> AgentState {
        let bottom = grid.non_empty_tail(36);
        if bottom.is_empty() {
            return AgentState::Booting;
        }
        let joined_lower = bottom
            .iter()
            .map(|l| l.plain.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();

        if let Some((blocker, summary)) = detect_common_blocker(&joined_lower) {
            return AgentState::Blocker { blocker, summary };
        }

        if let Some(reset_hint) = detect_rate_limit_wait(bottom) {
            return AgentState::RateLimited {
                reset_hint,
                can_cancel: true,
            };
        }

        // Standard Claude input box:
        // ──────────────────────
        // ❯ <input>
        // ──────────────────────
        //   status line (mode / esc to interrupt)
        for i in (1..bottom.len()).rev() {
            let trimmed = bottom[i].plain.trim_start();
            let Some(after_prompt) = trimmed.strip_prefix('❯').or_else(|| trimmed.strip_prefix('>')) else {
                continue;
            };
            // `❯ 1. Yes` is a dialog option, never an input box.
            if parse_numbered_prefix(after_prompt).is_some() {
                continue;
            }
            if !is_top_rule(&bottom[i - 1].plain) {
                continue;
            }
            let Some(rel_close) = bottom[i + 1..].iter().position(|l| is_rule(&l.plain)) else {
                continue;
            };
            let close_idx = i + 1 + rel_close;
            // Continuation lines inside an input box are blank or indented.
            if bottom[i + 1..close_idx]
                .iter()
                .any(|l| !l.plain.is_empty() && !l.plain.starts_with(' '))
            {
                continue;
            }

            let mut input_lines = Vec::new();
            let first = bottom[i]
                .bright
                .trim_start()
                .trim_start_matches(['❯', '>'])
                .trim_start();
            if !first.is_empty() {
                input_lines.push(first.to_string());
            }
            for row in &bottom[i + 1..close_idx] {
                let t = row.bright.trim();
                if !t.is_empty() {
                    input_lines.push(t.to_string());
                }
            }
            let input_text = input_lines.join("\n");

            let status_lines = &bottom[close_idx + 1..];
            let status_joined = status_lines
                .iter()
                .map(|l| l.plain.trim())
                .collect::<Vec<_>>()
                .join("  ");
            let status_low = status_joined.to_lowercase();

            // Detect busy state:
            // 1) explicit "esc to interrupt"
            // 2) narrow-screen spinner above top rule, skipping indented `⎿ Tip:` lines (up to 12 rows).
            let mut busy = status_low.contains("esc to interrupt") || joined_lower.contains("esc to interrupt");
            let mut activity = String::new();
            let top = i - 1;
            let mut j = top;
            while j > 0
                && top - j < 12
                && (bottom[j - 1].plain.trim().is_empty() || bottom[j - 1].plain.starts_with("  "))
            {
                j -= 1;
            }
            if j > 0 {
                let t = bottom[j - 1].plain.trim();
                let first_word_ellipsis = t
                    .trim_start_matches(SPINNERS)
                    .split_whitespace()
                    .next()
                    .is_some_and(|w| w.ends_with('…') || w.ends_with("..."));
                if !t.starts_with('⏺')
                    && t.starts_with(SPINNERS)
                    && (first_word_ellipsis || t.contains("esc to interrupt"))
                {
                    busy = true;
                    activity = t.trim_start_matches(SPINNERS).trim().to_string();
                }
            }

            if busy {
                return AgentState::Working {
                    activity: if activity.is_empty() { "Working".into() } else { activity },
                    input_text,
                    can_interrupt: true,
                };
            }

            let mode = extract_claude_mode(&status_low);
            let model = extract_model_hint(&status_joined);
            return AgentState::Idle {
                input_text,
                model,
                mode,
            };
        }

        if let Some(dialog) = parse_dialog_from_lines(bottom, &['❯', '>']) {
            return AgentState::Dialog(dialog);
        }

        AgentState::Booting
    }
}

fn extract_claude_mode(status_low: &str) -> Option<String> {
    if status_low.contains("plan mode") {
        Some("plan".into())
    } else if status_low.contains("accept edits") {
        Some("accept_edits".into())
    } else if status_low.contains("bypass permissions") {
        Some("bypass_permissions".into())
    } else if status_low.contains("auto mode") {
        Some("auto".into())
    } else {
        Some("default".into())
    }
}

// ============================================================================
// 2. Codex Adapter
// ============================================================================

pub struct CodexAdapter;

impl AgentAdapter for CodexAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn clear_cmd(&self) -> &'static str {
        "/new"
    }

    fn usage_cmd(&self) -> &'static str {
        "/status"
    }

    fn effort_cmd(&self) -> Option<&'static str> {
        None // Codex changes reasoning effort inside `/model`
    }

    fn mode_strategy(&self) -> ModeSwitchStrategy {
        ModeSwitchStrategy::SlashPicker("/permissions")
    }

    fn classify(&self, grid: &GridView) -> AgentState {
        let bottom = grid.non_empty_tail(28);
        if bottom.is_empty() {
            return AgentState::Booting;
        }
        let joined_lower = bottom
            .iter()
            .map(|l| l.plain.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();

        if let Some((blocker, summary)) = detect_common_blocker(&joined_lower) {
            return AgentState::Blocker { blocker, summary };
        }

        // Last `›` line in Codex is either the prompt or a numbered dialog option (`› 1. ...`).
        if let Some(i) = bottom.iter().rposition(|l| l.plain.trim_start().starts_with('›')) {
            let after = bottom[i]
                .plain
                .trim_start()
                .strip_prefix('›')
                .unwrap_or("")
                .trim_start();
            if parse_numbered_prefix(after).is_some() {
                if let Some(dialog) = parse_dialog_from_lines(bottom, &['›', '>']) {
                    return AgentState::Dialog(dialog);
                }
            }

            let mut input_lines = Vec::new();
            let first = bottom[i]
                .bright
                .trim_start()
                .strip_prefix('›')
                .unwrap_or("")
                .trim();
            if !first.is_empty() {
                input_lines.push(first.to_string());
            }
            for row in &bottom[i + 1..] {
                if row.plain.trim().is_empty() || !row.plain.starts_with("  ") {
                    break;
                }
                let cont = row.bright.trim();
                if !cont.is_empty() {
                    input_lines.push(cont.to_string());
                }
            }
            let input_text = input_lines.join("\n");

            let activity = bottom
                .iter()
                .rev()
                .find(|l| l.plain.to_lowercase().contains("esc to interrupt"))
                .map(|l| l.plain.trim().trim_start_matches('•').trim().to_string());

            if let Some(act) = activity {
                return AgentState::Working {
                    activity: act,
                    input_text,
                    can_interrupt: true,
                };
            }

            let status_joined = bottom[i + 1..]
                .iter()
                .map(|l| l.plain.trim())
                .collect::<Vec<_>>()
                .join("  ");
            let model = extract_model_hint(&status_joined);
            let mode = extract_codex_mode(&status_joined.to_lowercase());

            return AgentState::Idle {
                input_text,
                model,
                mode,
            };
        }

        if let Some(dialog) = parse_dialog_from_lines(bottom, &['›', '>']) {
            return AgentState::Dialog(dialog);
        }

        AgentState::Booting
    }
}

fn extract_codex_mode(status_low: &str) -> Option<String> {
    if status_low.contains("full access") || status_low.contains("danger-full-access") {
        Some("full_access".into())
    } else if status_low.contains("read-only") || status_low.contains("read only") {
        Some("read_only".into())
    } else if status_low.contains("auto") {
        Some("auto".into())
    } else {
        None
    }
}

// ============================================================================
// 3. Antigravity (Agy) Adapter
// ============================================================================

pub struct AgyAdapter;

impl AgentAdapter for AgyAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Agy
    }

    fn fast_cmd(&self) -> Option<&'static str> {
        None
    }

    fn mode_strategy(&self) -> ModeSwitchStrategy {
        ModeSwitchStrategy::CycleShiftTab
    }

    fn classify(&self, grid: &GridView) -> AgentState {
        let bottom = grid.non_empty_tail(32);
        if bottom.is_empty() {
            return AgentState::Booting;
        }
        let joined_lower = bottom
            .iter()
            .map(|l| l.plain.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();

        if let Some((blocker, summary)) = detect_common_blocker(&joined_lower) {
            return AgentState::Blocker { blocker, summary };
        }

        // Check explicit modal/picker first (Agy uses `Keyboard: ↑/↓ Navigate ... enter Select esc ...`)
        if joined_lower.contains("keyboard:")
            && (joined_lower.contains("navigate") || joined_lower.contains("select"))
        {
            if let Some(dialog) = parse_dialog_from_lines(bottom, &['>', '❯', '›']) {
                return AgentState::Dialog(dialog);
            }
        }

        // Standard Agy input box:
        // ──────────────────────
        // > <input>
        // ──────────────────────
        for i in (1..bottom.len()).rev() {
            if !bottom[i].plain.starts_with('>') && !bottom[i].plain.trim_start().starts_with('❯') {
                continue;
            }
            if !is_top_rule(&bottom[i - 1].plain) {
                continue;
            }
            let Some(rel_close) = bottom[i + 1..].iter().position(|l| is_rule(&l.plain)) else {
                continue;
            };
            let close_idx = i + 1 + rel_close;

            let mut input_lines = Vec::new();
            let first = bottom[i]
                .bright
                .trim_start()
                .trim_start_matches(['>', '❯'])
                .trim_start();
            if !first.is_empty() {
                input_lines.push(first.to_string());
            }
            for row in &bottom[i + 1..close_idx] {
                let t = row.bright.trim();
                if !t.is_empty() {
                    input_lines.push(t.to_string());
                }
            }
            let input_text = input_lines.join("\n");

            let status_joined = bottom[close_idx + 1..]
                .iter()
                .map(|l| l.plain.trim())
                .collect::<Vec<_>>()
                .join("  ");
            let status_low = status_joined.to_lowercase();

            if status_low.contains("esc to interrupt")
                || status_low.contains("esc to cancel")
                || joined_lower.contains("esc to interrupt")
            {
                let act = bottom[..i]
                    .iter()
                    .rev()
                    .find(|l| !l.plain.trim().is_empty() && !is_rule(&l.plain))
                    .map(|l| l.plain.trim().to_string())
                    .unwrap_or_else(|| "Working".into());
                return AgentState::Working {
                    activity: act,
                    input_text,
                    can_interrupt: true,
                };
            }

            let mode = extract_agy_mode(&status_low);
            // Also check banner lines above input box for model hint if status bar lacks it.
            let model = extract_model_hint(&status_joined).or_else(|| {
                let banner = bottom[..i]
                    .iter()
                    .map(|l| l.plain.as_str())
                    .collect::<Vec<_>>()
                    .join("  ");
                extract_model_hint(&banner)
            });
            return AgentState::Idle {
                input_text,
                model,
                mode,
            };
        }

        if let Some(dialog) = parse_dialog_from_lines(bottom, &['>', '❯', '›']) {
            return AgentState::Dialog(dialog);
        }

        AgentState::Booting
    }
}

fn extract_agy_mode(status_low: &str) -> Option<String> {
    if status_low.contains("plan") {
        Some("plan".into())
    } else if status_low.contains("accept-edits") || status_low.contains("accept edits") {
        Some("accept_edits".into())
    } else if status_low.contains("auto") {
        Some("auto".into())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_testdata(name: &str, cols: u16, rows: u16) -> GridView {
        let path = format!("{}/../../src/chat/testdata/{name}", env!("CARGO_MANIFEST_DIR"));
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        GridView::from_ansi_capture(&raw, cols, rows)
    }

    #[test]
    fn claude_real_testdata_matrix() {
        let a = ClaudeAdapter;

        // 1. Real trust prompt
        let trust = load_testdata("trust.txt", 120, 40);
        assert!(matches!(
            a.classify(&trust),
            AgentState::Blocker { blocker: BlockerKind::TrustFolder, .. }
        ));

        // 2. Real bypass permissions warning
        let bypass = load_testdata("bypass.txt", 120, 40);
        assert!(matches!(
            a.classify(&bypass),
            AgentState::Blocker { blocker: BlockerKind::BypassWarning, .. }
        ));

        // 3. Real idle screen with suggestion & cursor on first char (must NOT leak into input_text!)
        let sugg = load_testdata("suggestion-cursor.txt", 120, 40);
        match a.classify(&sugg) {
            AgentState::Idle { input_text, mode, .. } => {
                assert_eq!(input_text, "", "DIM suggestion under INVERSE cursor must be stripped");
                assert_eq!(mode.as_deref(), Some("auto"));
            }
            other => panic!("expected Idle for suggestion-cursor.txt, got {other:?}"),
        }

        // 4. Real narrow-screen busy with multi-line `⎿ Tip:` and NO "esc to interrupt"
        let busy_tip = load_testdata("busy-tip.txt", 45, 32);
        assert!(
            matches!(a.classify(&busy_tip), AgentState::Working { .. }),
            "busy-tip.txt must be classified as Working, got {:?}",
            a.classify(&busy_tip)
        );

        // 5. Real rate-limit options menu
        let limit = load_testdata("limit-menu.txt", 120, 40);
        match a.classify(&limit) {
            AgentState::Dialog(d) => {
                assert_eq!(d.kind, DialogKind::RateLimit);
                assert_eq!(d.options.len(), 3);
                assert_eq!(d.selected, Some(0));
            }
            other => panic!("expected RateLimit Dialog, got {other:?}"),
        }

        // 6. Real plan approval dialog (must NOT mix plan body steps 1/2 into bottom options!)
        let plan = load_testdata("plan.txt", 120, 42);
        match a.classify(&plan) {
            AgentState::Dialog(d) => {
                assert_eq!(d.kind, DialogKind::Plan);
                assert_eq!(d.options.len(), 3, "only the 3 bottom choices, not plan body steps: {d:?}");
                assert!(d.options[0].label.contains("Yes, and use auto mode"));
            }
            other => panic!("expected Plan Dialog, got {other:?}"),
        }

        // 7. Real Chinese AskUserQuestion dialog
        let ask = load_testdata("ask-question.txt", 60, 36);
        match a.classify(&ask) {
            AgentState::Dialog(d) => {
                assert_eq!(d.kind, DialogKind::Question);
                assert_eq!(d.options.len(), 4);
                assert_eq!(d.selected, Some(0));
            }
            other => panic!("expected Question Dialog, got {other:?}"),
        }

        // 8. Real model picker
        let model = load_testdata("model.txt", 120, 40);
        assert!(matches!(
            a.classify(&model),
            AgentState::Dialog(DialogModel { kind: DialogKind::Picker, .. })
        ));
    }

    #[test]
    fn codex_real_testdata_matrix() {
        let a = CodexAdapter;

        let idle = load_testdata("codex-0.159.3-screen-idle.txt", 140, 40);
        match a.classify(&idle) {
            AgentState::Idle { input_text, .. } => assert_eq!(input_text, ""),
            other => panic!("expected Idle, got {other:?}"),
        }

        let typed = load_testdata("codex-0.159.3-screen-typed.txt", 140, 40);
        match a.classify(&typed) {
            AgentState::Idle { input_text, .. } => {
                assert!(input_text.contains("Run one shell command"), "got {input_text:?}");
            }
            other => panic!("expected Idle with typed text, got {other:?}"),
        }

        let busy = load_testdata("codex-0.159.3-screen-busy2.txt", 140, 40);
        assert!(matches!(a.classify(&busy), AgentState::Working { .. }));

        let trust = load_testdata("codex-0.159.3-screen-trust.txt", 140, 40);
        assert!(matches!(
            a.classify(&trust),
            AgentState::Blocker { blocker: BlockerKind::TrustFolder, .. }
        ));

        let approval = load_testdata("codex-0.159.3-screen-approval.txt", 140, 40);
        match a.classify(&approval) {
            AgentState::Dialog(d) => {
                assert_eq!(d.kind, DialogKind::Permission);
                assert_eq!(d.options.len(), 3);
                assert!(d.options[0].label.starts_with("Yes, proceed"));
            }
            other => panic!("expected Permission Dialog, got {other:?}"),
        }

        // History containing `› 1. ...` must NOT trigger Dialog when bottom prompt is active.
        let hist = GridView::from_plain_lines(
            "› 1. fix login\n  2. run tests\n\n• Working (3s • esc to interrupt)\n\n› \n\n  GPT-6-Astra medium · ~/proj",
        );
        assert!(matches!(a.classify(&hist), AgentState::Working { .. }));
    }

    #[test]
    fn agy_and_startup_onboarding_edge_cases() {
        let agy = AgyAdapter;

        // Dual-column status bar with queued hint on left and model on right
        let queued_status = GridView::from_plain_lines(
            "──────────────────────────────\n\
             > \n\
             ──────────────────────────────\n\
             Press up to edit queued messages                                     Gemini 4 Neon · high",
        );
        assert_eq!(
            agy.classify(&queued_status),
            AgentState::Idle {
                input_text: "".into(),
                model: Some("Gemini 4 Neon".into()),
                mode: None,
            }
        );

        // Agy /model picker must filter out the `Effort ◂ ●━━... ▸` slider row
        let picker = GridView::from_plain_lines(concat!(
            "Switch Model\n",
            "  Search:\n",
            "> Gemini 4 Neon     (current)\n",
            "  Gemini 4 Carbon\n",
            "  Claude Opus 5.5\n",
            "  Effort  ◂      ●━━━━━━━━━━●━━━━━━━━━━◉──────────○      ▸\n",
            "Keyboard: ↑/↓ Navigate  ←/→ Effort  enter Select  esc Go Back",
        ));
        match agy.classify(&picker) {
            AgentState::Dialog(d) => {
                assert_eq!(d.kind, DialogKind::Picker);
                assert_eq!(d.options.len(), 3, "slider row must be excluded: {d:?}");
            }
            other => panic!("expected Picker Dialog, got {other:?}"),
        }

        // Onboarding theme selector blocker
        let claude = ClaudeAdapter;
        let onboarding = GridView::from_plain_lines(
            "Choose the text style that looks best with your terminal:\n\
             ❯ 1. Dark mode\n\
               2. Light mode\n\
             Enter to confirm",
        );
        assert!(matches!(
            claude.classify(&onboarding),
            AgentState::Blocker { blocker: BlockerKind::Onboarding, .. }
        ));

        // Rate-limited auto-continue status bar
        let rate_wait = GridView::from_plain_lines(
            "──────────────────────────────\n\
             ❯ \n\
             ──────────────────────────────\n\
               Continuing automatically at 3pm · esc to cancel",
        );
        assert_eq!(
            claude.classify(&rate_wait),
            AgentState::RateLimited {
                reset_hint: "at 3pm".into(),
                can_cancel: true,
            }
        );
    }
}

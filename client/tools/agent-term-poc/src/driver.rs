//! Unified AgentDriver: turns high-level structured operations into PTY key/paste actions
//! and observes results through `TerminalSession` + `AgentAdapter`.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use serde_json::json;

use crate::native::adapter::{AgentAdapter, AgyAdapter, ClaudeAdapter, CodexAdapter, ModeSwitchStrategy};
use crate::model::{
    ActionResult, AgentKind, AgentState, ApprovalDecision, BlockerKind, DialogModel, TerminalEvent,
};
use crate::term::TerminalSession;

const DEFAULT_COLS: u16 = 160;
const DEFAULT_ROWS: u16 = 48;

pub struct AgentDriver {
    pub kind: AgentKind,
    adapter: Box<dyn AgentAdapter>,
    term: TerminalSession,
}

impl AgentDriver {
    pub fn spawn(kind: AgentKind, bin: Option<String>, extra_args: Vec<String>, cwd: &Path) -> Result<Self> {
        let cmd = bin.unwrap_or_else(|| kind.default_bin().to_string());
        let id = format!("poc-{}", kind.as_str());
        let term = TerminalSession::spawn(&id, cmd, extra_args, cwd, vec![], DEFAULT_COLS, DEFAULT_ROWS)?;
        Ok(Self {
            kind,
            adapter: adapter_for(kind),
            term,
        })
    }

    /// Refresh terminal output and classify the current screen into `AgentState`.
    pub async fn inspect(&mut self, pump_for: Duration) -> AgentState {
        if !pump_for.is_zero() {
            self.term.pump(pump_for).await;
        }
        if self.term.closed {
            return AgentState::Exited {
                exit_code: self.term.exit_code,
            };
        }
        let grid = self.term.grid();
        self.adapter.classify(&grid)
    }

    pub fn take_events(&mut self) -> Vec<TerminalEvent> {
        self.term.take_events()
    }

    pub fn plain_screen(&mut self) -> String {
        self.term.grid().plain_text()
    }

    /// Wait until the agent reaches `Idle`, optionally auto-handling startup TUI blockers
    /// (workspace trust, bypass permissions warning, first-run onboarding, update prompt).
    pub async fn wait_ready(&mut self, timeout: Duration, auto_trust: bool) -> Result<ActionResult> {
        let deadline = Instant::now() + timeout;
        let mut handled_blockers = 0usize;
        let mut idle_since: Option<Instant> = None;

        while Instant::now() < deadline {
            let st = self.inspect(Duration::from_millis(200)).await;
            match &st {
                AgentState::Idle { model, .. } => {
                    // Agy draws its empty prompt before its background language server connects
                    // and populates the model indicator; wait briefly so the first command isn't queued/dropped.
                    if self.kind == AgentKind::Agy && model.is_none() {
                        let first_seen = *idle_since.get_or_insert_with(Instant::now);
                        if first_seen.elapsed() < Duration::from_secs(5) {
                            continue;
                        }
                    }
                    // Let late startup banners, delayed trust/update prompts, and input handlers settle.
                    self.term.wait_settle(Duration::from_millis(800), Duration::from_secs(3)).await;
                    let settled = self.inspect(Duration::ZERO).await;
                    if matches!(settled, AgentState::Idle { .. }) {
                        return Ok(ActionResult::ok("wait_ready", "agent is idle and ready", settled));
                    }
                }
                AgentState::Blocker { blocker, summary } => {
                    idle_since = None;
                    if !auto_trust || handled_blockers >= 6 {
                        return Ok(ActionResult::err("wait_ready", summary.clone(), st));
                    }
                    match blocker {
                        BlockerKind::LoggedOut => {
                            return Ok(ActionResult::err("wait_ready", summary.clone(), st));
                        }
                        BlockerKind::TrustFolder => {
                            handled_blockers += 1;
                            self.accept_blocker_option(&[
                                "yes, i trust",
                                "trust and continue",
                                "yes, proceed",
                                "yes",
                            ])
                            .await?;
                        }
                        BlockerKind::BypassWarning => {
                            handled_blockers += 1;
                            self.accept_blocker_option(&["yes, i accept", "yes, proceed", "yes"])
                                .await?;
                        }
                        BlockerKind::Onboarding => {
                            handled_blockers += 1;
                            self.term.send_keys(&["Enter"])?;
                            self.term.wait_settle(Duration::from_millis(300), Duration::from_secs(3)).await;
                        }
                        BlockerKind::UpdatePrompt => {
                            handled_blockers += 1;
                            self.term.send_keys(&["Escape"])?;
                            self.term.wait_settle(Duration::from_millis(250), Duration::from_secs(2)).await;
                        }
                    }
                }
                AgentState::Exited { .. } => {
                    return Ok(ActionResult::err("wait_ready", "agent process exited during startup", st));
                }
                _ => {
                    idle_since = None;
                }
            }
        }
        let st = self.inspect(Duration::ZERO).await;
        Ok(ActionResult::err("wait_ready", "timed out waiting for idle prompt", st))
    }

    /// Navigate a startup blocker menu so the matching positive option is selected before pressing Enter.
    async fn accept_blocker_option(&mut self, positive_needles: &[&str]) -> Result<()> {
        for _ in 0..5 {
            let grid = self.term.grid();
            let bottom = grid.non_empty_tail(24);

            let is_cursor = |line: &crate::native::grid::GridLine| {
                let t = line.plain.trim_start();
                t.starts_with('❯') || t.starts_with('›') || t.starts_with("> ") || line.has_inverse
            };
            let is_target = |line: &crate::native::grid::GridLine| {
                let low = line.plain.to_lowercase();
                positive_needles.iter().any(|needle| low.contains(needle))
            };

            let sel_idx = bottom.iter().position(is_cursor);
            let target_idx = bottom.iter().position(is_target);

            match (sel_idx, target_idx) {
                (Some(sel), Some(target)) if sel == target => {
                    self.term.send_keys(&["Enter"])?;
                    self.term.wait_settle(Duration::from_millis(300), Duration::from_secs(3)).await;
                    return Ok(());
                }
                (Some(sel), Some(target)) => {
                    let key = if target > sel { "Down" } else { "Up" };
                    self.term.send_keys(&[key])?;
                    self.term.pump(Duration::from_millis(160)).await;
                }
                _ => break,
            }
        }
        bail!("startup selection not confirmed")
    }

    /// Send a prompt message (or steer/queue while working), with optional attachment file paths.
    pub async fn send_message(&mut self, text: &str, attachments: &[String]) -> Result<ActionResult> {
        let before = self.inspect(Duration::from_millis(50)).await;
        let was_working = matches!(before, AgentState::Working { .. });
        if !matches!(&before, AgentState::Idle { input_text, .. } | AgentState::Working { input_text, .. } if input_text.is_empty()) {
            return Ok(ActionResult::err(
                "send_message",
                "expected an empty, ready prompt",
                before,
            ));
        }

        self.term.paste(text)?;
        for path in attachments {
            self.term.paste(&format!(" {path}"))?;
        }
        // Ink / Ratatui TUI frameworks need a short frame gap between paste and Enter.
        tokio::time::sleep(Duration::from_millis(70)).await;
        self.term.send_keys(&["Enter"])?;

        // Verify Enter wasn't swallowed (retry once if prefix still sits in input box).
        tokio::time::sleep(Duration::from_millis(350)).await;
        let after = self.inspect(Duration::from_millis(100)).await;
        let first_line: String = text.lines().next().unwrap_or("").trim().chars().take(20).collect();
        if let AgentState::Idle { ref input_text, .. } = after {
            if !first_line.is_empty() && input_text.contains(&first_line) {
                self.term.send_keys(&["Enter"])?;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }

        let final_state = self.inspect(Duration::from_millis(120)).await;
        let detail = if was_working {
            "submitted while working (queued/steered)"
        } else {
            "prompt submitted"
        };
        Ok(ActionResult::ok("send_message", detail, final_state))
    }

    /// Wait until a running turn completes (returns to `Idle`) or hits a `Dialog`.
    pub async fn wait_turn_done(&mut self, timeout: Duration) -> Result<ActionResult> {
        let deadline = Instant::now() + timeout;
        let mut saw_working = false;
        while Instant::now() < deadline {
            let st = self.inspect(Duration::from_millis(200)).await;
            match &st {
                AgentState::Working { .. } => saw_working = true,
                AgentState::Dialog(_) => {
                    return Ok(ActionResult::ok("wait_turn_done", "paused at interactive dialog", st));
                }
                AgentState::Idle { .. } if saw_working => {
                    self.term.wait_settle(Duration::from_millis(300), Duration::from_secs(2)).await;
                    let settled = self.inspect(Duration::ZERO).await;
                    if matches!(settled, AgentState::Idle { .. }) {
                        return Ok(ActionResult::ok("wait_turn_done", "turn finished", settled));
                    }
                }
                AgentState::RateLimited { .. } | AgentState::Blocker { .. } => {
                    return Ok(ActionResult::err("wait_turn_done", "turn blocked", st));
                }
                AgentState::Exited { .. } => {
                    return Ok(ActionResult::err("wait_turn_done", "agent exited", st));
                }
                _ => {}
            }
        }
        let st = self.inspect(Duration::ZERO).await;
        Ok(ActionResult::err("wait_turn_done", "timed out waiting for turn completion", st))
    }

    /// Interrupt an active turn (`Escape`, with `Ctrl+C` fallback if still working).
    pub async fn interrupt(&mut self) -> Result<ActionResult> {
        let st = self.inspect(Duration::from_millis(50)).await;
        if matches!(st, AgentState::Idle { .. }) {
            return Ok(ActionResult::ok("interrupt", "already idle", st));
        }
        let cancellable = |s: &AgentState| matches!(s, AgentState::Working { can_interrupt: true, .. }
            | AgentState::RateLimited { can_cancel: true, .. });
        if !cancellable(&st) {
            return Ok(ActionResult::err("interrupt", "no interruptible turn", st));
        }
        self.term.send_keys(&["Escape"])?;
        for attempt in 0..2 {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                let cur = self.inspect(Duration::from_millis(150)).await;
                if matches!(cur, AgentState::Idle { .. }) {
                    let settled = self.inspect(Duration::from_millis(200)).await;
                    if matches!(settled, AgentState::Idle { .. }) {
                        return Ok(ActionResult::ok("interrupt", "idle confirmed", settled));
                    }
                } else if !cancellable(&cur) && !matches!(cur, AgentState::Booting) {
                    return Ok(ActionResult::err("interrupt", "turn changed", cur));
                }
            }
            let cur = self.inspect(Duration::ZERO).await;
            if attempt == 1 || !matches!(cur, AgentState::Working { can_interrupt: true, .. }) {
                return Ok(ActionResult::err("interrupt", "idle not confirmed", cur));
            }
            self.term.send_keys(&["C-c"])?;
        }
        unreachable!()
    }

    /// Select option `target_idx` (0-based) in the active dialog via Up/Down + Enter (or number key).
    pub async fn choose_option(&mut self, target_idx: usize) -> Result<ActionResult> {
        let st = self.inspect(Duration::from_millis(80)).await;
        let AgentState::Dialog(dialog) = st else {
            return Ok(ActionResult::err("choose_option", "no active dialog", st));
        };
        self.choose_in(dialog, target_idx).await
    }

    async fn choose_in(&mut self, dialog: DialogModel, target_idx: usize) -> Result<ActionResult> {
        if target_idx >= dialog.options.len() {
            return Ok(ActionResult::err(
                "choose_option",
                format!("option index {target_idx} out of range ({})", dialog.options.len()),
                AgentState::Dialog(dialog),
            ));
        }

        // Navigate using Up/Down with live feedback from `DialogModel.selected`.
        let Some(mut cur_sel) = dialog.selected else {
            return Ok(ActionResult::err("choose_option", "unknown selection", AgentState::Dialog(dialog)));
        };
        let max_steps = dialog.options.len() + 2;
        for _ in 0..max_steps {
            if cur_sel == target_idx {
                break;
            }
            let key = if target_idx > cur_sel { "Down" } else { "Up" };
            self.term.send_keys(&[key])?;
            tokio::time::sleep(Duration::from_millis(90)).await;
            let next = self.inspect(Duration::from_millis(80)).await;
            if let AgentState::Dialog(ref updated) = next {
                if updated.title == dialog.title && updated.body == dialog.body
                    && updated.options.iter().map(|o| &o.label).eq(dialog.options.iter().map(|o| &o.label))
                    && updated.selected.is_some_and(|s| s != cur_sel)
                {
                    cur_sel = updated.selected.unwrap();
                    continue;
                }
            }
            return Ok(ActionResult::err("choose_option", "selection not confirmed", next));
        }
        if cur_sel != target_idx {
            return Ok(ActionResult::err("choose_option", "target not reached", AgentState::Dialog(dialog)));
        }
        self.term.send_keys(&["Enter"])?;
        self.term.wait_settle(Duration::from_millis(250), Duration::from_secs(3)).await;
        let after = self.inspect(Duration::ZERO).await;
        Ok(ActionResult::ok(
            "choose_option",
            format!("selected option #{target_idx}"),
            after,
        ))
    }

    /// Map a structured approval decision (`Allow`, `AllowSession`, `Deny`) to the active dialog.
    pub async fn respond_approval(&mut self, decision: ApprovalDecision) -> Result<ActionResult> {
        let st = self.inspect(Duration::from_millis(80)).await;
        let AgentState::Dialog(ref dialog) = st else {
            return Ok(ActionResult::err("respond_approval", "no active dialog", st));
        };
        let Some(target) = approval_target(dialog, &decision) else {
            return Ok(ActionResult::err("respond_approval", "no unique matching approval", st));
        };
        let mut res = self.choose_in(dialog.clone(), target).await?;
        if !res.ok { return Ok(res); }
        if let ApprovalDecision::Deny { reason: Some(r) } = decision {
            if !r.trim().is_empty() && matches!(&res.state, AgentState::Dialog(d) if d.options.iter().any(|o| o.selected && o.label.to_ascii_lowercase().starts_with("type something"))) {
                self.term.paste(r.trim())?;
                tokio::time::sleep(Duration::from_millis(60)).await;
                self.term.send_keys(&["Enter"])?;
                self.term.wait_settle(Duration::from_millis(200), Duration::from_secs(2)).await;
                res.state = self.inspect(Duration::ZERO).await;
            }
        }
        res.action = "respond_approval".into();
        Ok(res)
    }

    /// Answer an interactive question dialog by option index or freeform text.
    pub async fn answer_question(&mut self, option_index: Option<usize>, text: Option<&str>) -> Result<ActionResult> {
        if let Some(idx) = option_index {
            let mut res = self.choose_option(idx).await?;
            res.action = "answer_question".into();
            return Ok(res);
        }
        if let Some(t) = text {
            self.term.paste(t)?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            self.term.send_keys(&["Enter"])?;
            self.term.wait_settle(Duration::from_millis(250), Duration::from_secs(3)).await;
            let after = self.inspect(Duration::ZERO).await;
            return Ok(ActionResult::ok("answer_question", "submitted text answer", after));
        }
        bail!("answer_question requires either option_index or text")
    }

    /// Dismiss any open modal/overlay with `Escape`.
    pub async fn dismiss_dialog(&mut self) -> Result<ActionResult> {
        self.term.send_keys(&["Escape"])?;
        self.term.wait_settle(Duration::from_millis(200), Duration::from_secs(2)).await;
        let st = self.inspect(Duration::ZERO).await;
        Ok(ActionResult::ok("dismiss_dialog", "sent Escape", st))
    }

    /// Execute any slash command (e.g. `/compact`, `/clear`, `/status`, `/model`).
    pub async fn slash_command(&mut self, cmd: &str) -> Result<ActionResult> {
        let normalized = if cmd.starts_with('/') {
            cmd.to_string()
        } else {
            format!("/{cmd}")
        };
        let cur = self.inspect(Duration::from_millis(50)).await;
        match cur {
            AgentState::Blocker { blocker: BlockerKind::UpdatePrompt, .. } => {
                let _ = self.dismiss_dialog().await;
            }
            AgentState::Idle { ref input_text, .. } if !input_text.is_empty() => {
                self.term.send_keys(&["C-u"])?;
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            _ => {}
        }
        // Use literal typing rather than bracketed paste so TUI slash-command menus (especially Codex)
        // recognize the leading `/` and execute on Enter.
        self.term.send_literal(&normalized)?;
        // Wait briefly for the TUI to echo the slash command (or open a slash menu); retry once if dropped.
        let mut echoed = false;
        for _ in 0..6 {
            match self.inspect(Duration::from_millis(90)).await {
                AgentState::Idle { ref input_text, .. } if input_text.contains(&normalized) => {
                    echoed = true;
                    break;
                }
                AgentState::Dialog(_) => {
                    echoed = true;
                    break;
                }
                _ => {}
            }
        }
        if !echoed {
            self.term.send_literal(&normalized)?;
            tokio::time::sleep(Duration::from_millis(180)).await;
        }
        self.term.send_keys(&["Enter"])?;
        self.term.wait_settle(Duration::from_millis(350), Duration::from_secs(4)).await;
        let mut st = self.inspect(Duration::ZERO).await;
        // If autocomplete popup swallowed the first Enter, send one more Enter.
        if let AgentState::Idle { ref input_text, .. } = st {
            if input_text.starts_with(&normalized) {
                self.term.send_keys(&["Enter"])?;
                self.term.wait_settle(Duration::from_millis(350), Duration::from_secs(4)).await;
                st = self.inspect(Duration::ZERO).await;
            }
        }
        Ok(ActionResult::ok("slash_command", format!("executed {normalized}"), st))
    }

    /// Switch model via `/model` (picks matching option in picker or passes directly).
    pub async fn set_model(&mut self, query: &str) -> Result<ActionResult> {
        let cmd = self.adapter.model_cmd();
        let res = self.slash_command(cmd).await?;
        if let AgentState::Dialog(ref dialog) = res.state {
            if let Some(idx) = find_option(dialog, &[&query.to_lowercase()]) {
                let mut picked = self.choose_option(idx).await?;
                // Codex may open a secondary reasoning-effort picker right after model pick.
                if let AgentState::Dialog(_) = picked.state {
                    picked = self.choose_option(0).await?;
                }
                picked.action = "set_model".into();
                picked.detail = format!("selected model matching '{query}'");
                return Ok(picked);
            }
            let _ = self.dismiss_dialog().await;
            let st = self.inspect(Duration::ZERO).await;
            return Ok(ActionResult::err(
                "set_model",
                format!("no model option matching '{query}'"),
                st,
            ));
        }
        Ok(ActionResult::ok("set_model", format!("invoked {cmd} for '{query}'"), res.state))
    }

    /// Set reasoning effort level (`low` / `medium` / `high` / `max`).
    pub async fn set_effort(&mut self, level: &str) -> Result<ActionResult> {
        if let Some(cmd) = self.adapter.effort_cmd() {
            let mut res = self.slash_command(&format!("{cmd} {level}")).await?;
            if let AgentState::Dialog(ref dialog) = res.state {
                if let Some(idx) = find_option(dialog, &[&level.to_lowercase()]) {
                    res = self.choose_option(idx).await?;
                }
            }
            res.action = "set_effort".into();
            return Ok(res);
        }
        // Codex folds effort inside `/model` sub-picker.
        let st = self.inspect(Duration::ZERO).await;
        Ok(ActionResult::err(
            "set_effort",
            "codex sets reasoning effort inside /model picker",
            st,
        ))
    }

    /// Switch permission mode (`default`, `accept_edits`, `plan`, `auto`, `read_only`, `full_access`).
    pub async fn set_permission_mode(&mut self, target_mode: &str) -> Result<ActionResult> {
        let target = target_mode.to_lowercase();
        match self.adapter.mode_strategy() {
            ModeSwitchStrategy::CycleShiftTab => {
                for step in 0..5 {
                    let st = self.inspect(Duration::from_millis(80)).await;
                    if let AgentState::Idle { mode: Some(ref cur), .. } = st {
                        if cur.to_lowercase().contains(&target) {
                            return Ok(ActionResult::ok(
                                "set_permission_mode",
                                format!("mode is '{cur}' after {step} Shift+Tab(s)"),
                                st,
                            ));
                        }
                    }
                    self.term.send_keys(&["BTab"])?;
                    tokio::time::sleep(Duration::from_millis(180)).await;
                }
                let st = self.inspect(Duration::from_millis(80)).await;
                Ok(ActionResult::err(
                    "set_permission_mode",
                    format!("did not reach mode '{target_mode}' within 5 Shift+Tab cycles"),
                    st,
                ))
            }
            ModeSwitchStrategy::SlashPicker(cmd) => {
                let res = self.slash_command(cmd).await?;
                if let AgentState::Dialog(ref dialog) = res.state {
                    if let Some(idx) = find_option(dialog, &[&target]) {
                        let mut picked = self.choose_option(idx).await?;
                        picked.action = "set_permission_mode".into();
                        return Ok(picked);
                    }
                    let _ = self.dismiss_dialog().await;
                }
                let st = self.inspect(Duration::ZERO).await;
                Ok(ActionResult::err(
                    "set_permission_mode",
                    format!("mode '{target_mode}' not found in {cmd} picker"),
                    st,
                ))
            }
        }
    }

    /// Toggle fast mode (`/fast`) where supported.
    pub async fn toggle_fast(&mut self) -> Result<ActionResult> {
        let Some(cmd) = self.adapter.fast_cmd() else {
            let st = self.inspect(Duration::ZERO).await;
            return Ok(ActionResult::err(
                "toggle_fast",
                format!("{} does not support /fast", self.kind.as_str()),
                st,
            ));
        };
        let mut res = self.slash_command(cmd).await?;
        res.action = "toggle_fast".into();
        Ok(res)
    }

    /// Compact context (`/compact`).
    pub async fn compact(&mut self) -> Result<ActionResult> {
        let cmd = self.adapter.compact_cmd();
        let mut res = self.slash_command(cmd).await?;
        res.action = "compact".into();
        Ok(res)
    }

    /// Clear / start new conversation (`/clear` or `/new`).
    pub async fn clear(&mut self) -> Result<ActionResult> {
        let cmd = self.adapter.clear_cmd();
        let mut res = self.slash_command(cmd).await?;
        res.action = "clear".into();
        Ok(res)
    }

    /// Rewind conversation via `/rewind` picker (optional target prefix).
    pub async fn rewind(&mut self, target_prefix: Option<&str>) -> Result<ActionResult> {
        let cmd = self.adapter.rewind_cmd();
        let res = self.slash_command(cmd).await?;
        if let AgentState::Dialog(ref dialog) = res.state {
            let idx = match target_prefix {
                Some(prefix) if !prefix.trim().is_empty() => {
                    find_option(dialog, &[&prefix.to_lowercase()]).unwrap_or(0)
                }
                _ => 0,
            };
            let mut picked = self.choose_option(idx).await?;
            picked.action = "rewind".into();
            return Ok(picked);
        }
        Ok(ActionResult::ok("rewind", format!("invoked {cmd}"), res.state))
    }

    /// Open usage/status overlay, capture its plain text, and dismiss it with Escape.
    pub async fn usage(&mut self) -> Result<ActionResult> {
        let cmd = self.adapter.usage_cmd();
        let _ = self.slash_command(cmd).await?;
        self.term.wait_settle(Duration::from_millis(450), Duration::from_secs(3)).await;
        let captured = self.plain_screen();
        let _ = self.dismiss_dialog().await;
        // Wait until the overlay finishes closing and returns to Idle.
        for _ in 0..10 {
            let st = self.inspect(Duration::from_millis(120)).await;
            if matches!(st, AgentState::Idle { .. }) {
                return Ok(ActionResult::ok("usage", format!("captured {cmd} output"), st)
                    .with_payload(json!({ "command": cmd, "text": captured })));
            }
        }
        let st = self.inspect(Duration::ZERO).await;
        Ok(ActionResult::ok("usage", format!("captured {cmd} output"), st)
            .with_payload(json!({ "command": cmd, "text": captured })))
    }

    /// Gracefully exit the CLI agent (`/exit`, then double `Ctrl+C`, then terminate PTY).
    pub async fn exit(&mut self) -> Result<ActionResult> {
        if !self.term.closed {
            let _ = self.term.send_keys(&["Escape"]);
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = self.term.send_keys(&["C-c"]);
            tokio::time::sleep(Duration::from_millis(120)).await;
            let _ = self.term.send_keys(&["C-c"]);
            self.term.pump(Duration::from_millis(500)).await;
            if !self.term.closed {
                self.term.terminate();
            }
        }
        let st = AgentState::Exited {
            exit_code: self.term.exit_code,
        };
        Ok(ActionResult::ok("exit", "agent terminated cleanly", st))
    }
}

fn approval_target(dialog: &DialogModel, decision: &ApprovalDecision) -> Option<usize> {
    use crate::native::model::DialogKind;
    if !matches!(dialog.kind, DialogKind::Permission | DialogKind::Plan | DialogKind::Confirm) {
        return None;
    }
    let mut choices = dialog.options.iter().filter(|opt| {
        let label = opt.label.trim().to_ascii_lowercase();
        let first = label.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
        let label = label.strip_suffix(" (y)").unwrap_or(&label);
        match decision {
            ApprovalDecision::Allow => matches!(label, "yes" | "allow" | "approve" | "accept" | "proceed"
                | "allow once" | "yes, allow once" | "yes, proceed" | "yes, allow"),
            ApprovalDecision::AllowSession => matches!(label, "allow for this session" | "yes, allow for this session"
                | "allow this session" | "yes, for this session"),
            ApprovalDecision::Deny { .. } => matches!(first, "no" | "deny" | "decline" | "reject" | "cancel"),
        }
    });
    let index = choices.next()?.index;
    choices.next().is_none().then_some(index)
}

fn find_option(dialog: &DialogModel, needles: &[&str]) -> Option<usize> {
    for needle in needles {
        if let Some(opt) = dialog
            .options
            .iter()
            .find(|o| o.label.to_lowercase().contains(needle))
        {
            return Some(opt.index);
        }
    }
    None
}

fn adapter_for(kind: AgentKind) -> Box<dyn AgentAdapter> {
    match kind {
        AgentKind::Claude => Box::new(ClaudeAdapter),
        AgentKind::Codex => Box::new(CodexAdapter),
        AgentKind::Agy => Box::new(AgyAdapter),
    }
}

#[test]
fn approval_never_guesses_an_option() {
    use crate::native::grid::GridView;
    let AgentState::Dialog(mut dialog) = CodexAdapter.classify(&GridView::from_plain_lines(
        "Allow run command?\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again\n  3. No, cancel\nEnter to confirm"
    )) else { panic!("expected menu") };
    assert_eq!(approval_target(&dialog, &ApprovalDecision::Allow), Some(0));
    assert_eq!(approval_target(&dialog, &ApprovalDecision::AllowSession), None);
    assert_eq!(approval_target(&dialog, &ApprovalDecision::Deny { reason: None }), Some(2));
    dialog.options[0].label = "Allow all".into();
    assert_eq!(approval_target(&dialog, &ApprovalDecision::Allow), None);
    dialog.options[0].label = "Allow".into();
    dialog.options[1].label = "Yes, allow once".into();
    assert_eq!(approval_target(&dialog, &ApprovalDecision::Allow), None);
}

#[cfg(unix)]
#[tokio::test]
async fn replay_keys_through_a_real_pty() -> Result<()> {
    // A shell stands in for the program. Fail on unexpected input bytes,
    // including extra Enter, missing paste boundaries or an accidental ^C.
    let script = r#"
        set -eu
        stty -echo -icanon -icrnl min 1 time 0
        draw() { printf '\033[2J\033[H%s' "$1"; }
        expect() {
            data=$(dd bs=1 count="$1" 2>/dev/null | od -An -tx1 | tr -d ' \n')
            [ "$data" = "$2" ] || exit 88
        }
        printf '\033[?2004h'
        draw "$1"
        expect 14 1b5b3230307e781b5b3230317e0d
        draw "$2"
        expect 1 0d
        draw "$3"
        expect 1 1b
        draw "$4"
        expect 1 04
        exit 17
    "#;
    for (kind, fixture) in [
        (AgentKind::Codex, include_str!("../../../src/chat/testdata/codex-driver.json")),
        (AgentKind::Claude, include_str!("../../../src/chat/testdata/claude-driver.json")),
        (AgentKind::Agy, include_str!("../../../src/chat/testdata/agy-driver.json")),
    ] {
        let steps: Vec<(String, String)> = serde_json::from_str(fixture)?;
        let mut args = vec!["-c".into(), script.into(), "fixture".into()];
        args.extend([0, 2, 1, 3].map(|i| steps[i].1.clone()));
        let mut driver = AgentDriver::spawn(kind, Some("/bin/sh".into()), args, Path::new("/"))?;
        let ready = driver.inspect(Duration::from_millis(250)).await;
        assert!(matches!(ready, AgentState::Idle { .. }), "{kind:?}: {ready:?}");
        let sent = driver.send_message("x", &[]).await?;
        assert!(matches!(sent.state, AgentState::Dialog(_)), "{kind:?}: {sent:?}");
        let approved = driver.respond_approval(ApprovalDecision::Allow).await?;
        assert!(approved.ok && matches!(approved.state, AgentState::Working { .. }), "{kind:?}: {approved:?}");
        let interrupted = driver.interrupt().await?;
        assert!(interrupted.ok && matches!(interrupted.state, AgentState::Idle { .. }), "{kind:?}: {interrupted:?}");
        driver.term.send_keys(&["C-d"])?;
        assert_eq!(driver.inspect(Duration::from_secs(2)).await, AgentState::Exited { exit_code: Some(17) });
    }
    Ok(())
}

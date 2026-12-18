//! Pull-based native observations. Cursors name immutable baselines so two
//! viewers can independently diff the same session without consuming events.
use super::native::{
    grid::GridView,
    model::{AgentState, DialogKind, DialogModel},
};
use looklook_protocol::agent::DriverEvent;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

type Event = DriverEvent<AgentState, DialogModel>;

#[derive(PartialEq)]
pub struct Frame {
    pid: u32,
    cols: u16,
    alt: bool,
    lines: Vec<String>,
    pub state: AgentState,
}

impl Frame {
    pub fn classify(
        agent: &dyn super::agent::Agent,
        pid: u32,
        grid: GridView,
        exit: Option<Option<i32>>,
    ) -> Self {
        let mut state = match exit {
            Some(exit_code) => AgentState::Exited { exit_code },
            None => agent.native().classify(&grid),
        };
        // Only consider an explicit warning immediately above an empty prompt.
        // Reuse provider parsers, never rotate an account from viewport text.
        if matches!(&state, AgentState::Idle { input_text, .. } if input_text.is_empty()) {
            let lines = grid.non_empty_tail(16);
            let prompt = lines
                .iter()
                .rposition(|l| l.plain.trim_start().starts_with(['›', '>', '❯']));
            let warning = prompt.and_then(|i| {
                lines[..i]
                    .iter()
                    .rev()
                    .map(|l| l.plain.trim())
                    .find(|s| !s.is_empty() && !s.starts_with('─'))
            });
            if let Some(line) = warning {
                let hint = match agent.launch() {
                    "agy" => crate::agy_profiles::quota_reply(line),
                    "codex"
                        if line.starts_with(['⚠', '■'])
                            && super::codex_chat::exhausted(
                                &serde_json::json!({"message": line}),
                            ) =>
                    {
                        Some(line)
                    }
                    _ => None,
                };
                if let Some(hint) = hint {
                    state = AgentState::RateLimited {
                        reset_hint: hint.to_owned(),
                        can_cancel: false,
                    };
                }
            }
        }
        Self::new(pid, grid, state)
    }

    fn new(pid: u32, grid: GridView, state: AgentState) -> Self {
        Self {
            pid,
            cols: grid.cols,
            alt: grid.alt_screen,
            lines: grid.lines.into_iter().map(|l| l.plain).collect(),
            state,
        }
    }

    fn diff(&self, prev: Option<&Self>) -> Vec<Event> {
        let prev = prev.filter(|p| {
            p.pid == self.pid
                && p.alt == self.alt
                && p.cols == self.cols
                && p.lines.len() == self.lines.len()
        });
        let mut events = vec![];
        let rows: Vec<_> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(i, line)| prev.is_none_or(|p| p.lines[*i] != **line))
            .map(|(i, line)| (i, line.clone()))
            .collect();
        if prev.is_none() || !rows.is_empty() {
            events.push(Event::Output {
                reset: prev.is_none(),
                alt_screen: self.alt,
                cols: self.cols,
                rows,
            });
        }
        if prev.is_some_and(|p| p.state == self.state) {
            return events;
        }
        events.push(Event::StateChanged {
            state: self.state.clone(),
        });
        match &self.state {
            AgentState::Dialog(d)
                if matches!(
                    d.kind,
                    DialogKind::Permission
                        | DialogKind::Plan
                        | DialogKind::Question
                        | DialogKind::Confirm
                ) =>
            {
                events.push(Event::ApprovalRequested { dialog: d.clone() })
            }
            AgentState::Dialog(d) if d.kind == DialogKind::RateLimit => {
                events.push(Event::RateLimited {
                    reset_hint: None,
                    can_cancel: false,
                })
            }
            AgentState::RateLimited {
                reset_hint,
                can_cancel,
            } => events.push(Event::RateLimited {
                reset_hint: Some(reset_hint.clone()),
                can_cancel: *can_cancel,
            }),
            AgentState::Exited { exit_code } => events.push(Event::Exited {
                exit_code: *exit_code,
            }),
            _ => {}
        }
        events
    }
}

struct Baseline {
    id: String,
    cursor: String,
    at: Instant,
    frame: Frame,
}

#[derive(Default)]
pub struct Observations(VecDeque<Baseline>);

impl Observations {
    pub fn observe(&mut self, id: &str, since: &str, frame: Frame) -> (String, Vec<Event>) {
        self.0.retain(|b| b.at.elapsed() < Duration::from_secs(60));
        let previous = self.0.iter().find(|b| b.id == id && b.cursor == since);
        let events = frame.diff(previous.map(|b| &b.frame));
        if let Some(b) = self
            .0
            .iter_mut()
            .rev()
            .find(|b| b.id == id && b.frame == frame)
        {
            b.at = Instant::now();
            return (b.cursor.clone(), events);
        }
        if self.0.len() >= 64 {
            self.0.pop_front();
        }
        let cursor = crate::util::random_id(24);
        self.0.push_back(Baseline {
            id: id.into(),
            cursor: cursor.clone(),
            at: Instant::now(),
            frame,
        });
        (cursor, events)
    }

    pub fn forget(&mut self, id: &str) {
        self.0.retain(|b| b.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::agent::{for_launch, native_actions};
    use term_core::{AlacrittyCore, CoreConfig, TerminalCore};

    #[test]
    fn replay_native_sessions() {
        for (name, fixture) in [
            ("codex", include_str!("testdata/codex-driver.json")),
            ("claude", include_str!("testdata/claude-driver.json")),
            ("agy", include_str!("testdata/agy-driver.json")),
        ] {
            let agent = for_launch(name).unwrap();
            let mut core = AlacrittyCore::new(CoreConfig {
                cols: 96,
                rows: 16,
                ..Default::default()
            })
            .unwrap();
            let mut cache = Observations::default();
            let mut cursor = String::new();
            let steps: Vec<(String, String)> = serde_json::from_str(fixture).unwrap();
            for (step, text) in steps {
                let wire = format!(
                    "\x1b[?2026h\x1b[2J\x1b[H\x1b]0;demo\x07{}\x1b[?2026l",
                    text.replace('\n', "\r\n")
                );
                for part in wire.as_bytes().chunks(2) {
                    core.feed_bytes(part);
                }
                let sample = || {
                    Frame::classify(
                        agent,
                        42,
                        GridView::from_snapshot(&core.snapshot()),
                        (step == "exit").then_some(Some(17)),
                    )
                };
                let frame = sample();
                let actions = native_actions(agent, &frame.state);
                let state = frame.state.clone();
                let (next, events) = cache.observe(name, &cursor, frame);
                assert!(
                    matches!(events.first(), Some(Event::Output { .. })),
                    "{name}/{step}: {events:?}"
                );
                match step.as_str() {
                    "idle" | "cancelled" => assert!(
                        matches!(state, AgentState::Idle { .. }),
                        "{name}: {state:?}"
                    ),
                    "working" => assert_eq!(actions["interrupt"], "Escape", "{name}: {state:?}"),
                    "approval" => {
                        assert!(
                            matches!(events.last(), Some(Event::ApprovalRequested { .. })),
                            "{name}: {state:?}"
                        );
                        assert_eq!(actions["confirm"], "Enter");
                        assert_eq!(actions["dismiss"], "Escape");
                    }
                    "limited" => assert!(
                        matches!(events.last(), Some(Event::RateLimited { .. })),
                        "{name}: {state:?}"
                    ),
                    "exit" => assert!(matches!(
                        events.last(),
                        Some(Event::Exited {
                            exit_code: Some(17)
                        })
                    )),
                    _ => panic!(),
                }
                assert!(cache.observe(name, &next, sample()).1.is_empty());
                assert_eq!(cache.observe(name, &cursor, sample()).1, events);
                assert!(matches!(
                    cache.observe("other", &next, sample()).1.first(),
                    Some(Event::Output { reset: true, .. })
                ));
                cursor = next;
            }
        }
    }

    #[test]
    fn erase_and_buffer_switch() {
        let mut core = AlacrittyCore::new(CoreConfig::default()).unwrap();
        let frame = |core: &AlacrittyCore| {
            Frame::new(
                1,
                GridView::from_snapshot(&core.snapshot()),
                AgentState::Booting,
            )
        };
        core.feed_bytes(b"old");
        let first = frame(&core);
        core.feed_bytes(b"\r\x1b[K");
        let cleared = frame(&core);
        assert_eq!(
            cleared.diff(Some(&first)),
            vec![Event::Output {
                reset: false,
                alt_screen: false,
                cols: first.cols,
                rows: vec![(0, String::new())],
            }]
        );
        core.feed_bytes(b"\x1b[?1049h");
        assert!(matches!(
            frame(&core).diff(Some(&cleared)).first(),
            Some(Event::Output {
                reset: true,
                alt_screen: true,
                ..
            })
        ));
    }
}

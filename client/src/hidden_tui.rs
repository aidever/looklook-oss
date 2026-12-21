//! 看不见的后台终端：termd 的 PTY + 终端内核（不经 tmux，Windows 也一样），替用户在 AI 工具的终端界面里敲键、读屏幕。
//! 用在只有终端界面才有的操作上：Claude Code 的 `/limit-reset`（claude_resets.rs）、agy 的回退（chat/agy_rewind.rs）。

use std::path::Path;
use std::time::{Duration, Instant};

use term_core::{AlacrittyCore, CoreConfig, TerminalCore};
use term_proto::types::CoreEvent;
use termd::pty::{PlatformPty, PtyEvent};
use tokio::sync::mpsc::UnboundedReceiver;

pub struct Tui {
    pub pty: PlatformPty,
    core: AlacrittyCore,
    rx: UnboundedReceiver<PtyEvent>,
    pub closed: bool,
}

impl Tui {
    pub fn spawn(id: &str, cmd: String, args: Vec<String>, cwd: &Path, env: Vec<(String, String)>, cols: u16, rows: u16) -> anyhow::Result<Self> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let req = term_proto::CreateSessionReq {
            id: id.into(),
            cmd,
            args,
            cwd: cwd.display().to_string(),
            env,
            env_remove: vec!["TMUX".into(), "TMUX_PANE".into(), "CLAUDECODE".into(), "CLAUDE_CODE_ENTRYPOINT".into()],
            cols,
            rows,
        };
        #[cfg(windows)]
        let pty = PlatformPty::spawn_hidden(&req, tx)?;
        #[cfg(not(windows))]
        let pty = PlatformPty::spawn(&req, tx)?;
        let core = AlacrittyCore::new(CoreConfig { cols, rows, ..CoreConfig::default() }).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Self { pty, core, rx, closed: false })
    }

    pub fn send(&self, s: &str) {
        let _ = self.pty.write_all(s.as_bytes());
    }

    /// 收输出喂给终端内核（终端查询的回答写回去），最多等 `dur`
    pub async fn pump(&mut self, dur: Duration) {
        let end = tokio::time::Instant::now() + dur;
        loop {
            match tokio::time::timeout_at(end, self.rx.recv()).await {
                Ok(Some(PtyEvent::Output(b))) => {
                    self.core.feed_bytes(&b);
                    for ev in self.core.take_events() {
                        if let CoreEvent::PtyWrite(reply) = ev {
                            let _ = self.pty.write_all(&reply);
                        }
                    }
                }
                Ok(Some(PtyEvent::Closed { .. })) | Ok(None) => {
                    self.closed = true;
                    return;
                }
                Err(_) => return,
            }
        }
    }

    pub fn screen(&mut self) -> String {
        self.core.flush_sync();
        term_core::ansi::render_plain_text(&[], &self.core.snapshot())
    }

    /// 等屏幕满足条件（每 200 毫秒看一次），超时返回 None
    pub async fn wait_for(&mut self, timeout: Duration, mut pred: impl FnMut(&str) -> bool) -> Option<String> {
        let start = Instant::now();
        loop {
            self.pump(Duration::from_millis(200)).await;
            let s = self.screen();
            if pred(&s) {
                return Some(s);
            }
            if self.closed || start.elapsed() > timeout {
                tracing::debug!(screen = %s, "后台终端没等到");
                return None;
            }
        }
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        self.pty.terminate();
    }
}

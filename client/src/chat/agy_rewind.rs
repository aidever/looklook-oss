//! agy 对话的编辑重发：回到某条用户消息之前（丢掉它和之后的对话），见 [`super::Chat::edit`]。
//!
//! agy 的 ACP（`agy acp`）没有回退、分叉会话的方法；它的会话文件（`conversations/<会话>.db`）是 agy 自己的内部格式，
//! 回退时除了删掉后面的步骤还要改别的表、换轨迹号，看看不自己改。所以和用户在终端里做的一样：在后台开一个看不见的
//! `agy --conversation <会话>`，敲 `/rewind`，在“Rewind Conversation”选择框里选中那条消息回车（只回退对话，
//! 不动工作区文件），再连按两次 Ctrl-C 退出。之后看看在 `agy acp` 里重新加载这段对话。
//!
//! agy 1.5.20 的选择框（实测）：
//! ```text
//! Rewind Conversation
//!   Say A
//!     (1m ago)
//! > Say B
//!     (1m ago)
//!   (current)
//! Keyboard: ↑/↓ Navigate  enter Select  esc Cancel
//! ```
//! 每条显示消息的第一行，太长时截断成 `…...`；选中的那条前面是 `> `，一开始选中的是最下面的 `(current)`。

use std::path::PathBuf;
use std::time::Duration;

use crate::hidden_tui::Tui;

const COLS: u16 = 200;
const ROWS: u16 = 50;

/// 选择框里显示的样子：消息的第一行（空白压成一个空格）
pub fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_rule(l: &str) -> bool {
    let t = l.trim();
    t.chars().count() >= 20 && t.chars().all(|c| c == '─')
}

/// 输入框就绪：`>` 开头的输入行，上下都是横线
fn ready(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    lines.iter().enumerate().any(|(i, l)| l.starts_with('>') && i > 0 && is_rule(lines[i - 1]) && lines.get(i + 1).is_some_and(|n| is_rule(n)))
}

/// 启动时要用户处理的界面
fn blocker(screen: &str) -> Option<&'static str> {
    let low = screen.to_lowercase();
    if low.contains("do you trust the contents of this project") || low.contains("yes, i trust this folder") {
        return Some("trust");
    }
    if low.contains("log in with google") || low.contains("sign in with google") || low.contains("authentication required") {
        return Some("logged_out");
    }
    None
}

/// 选择框里的条目（从上到下，不含 `(current)`）和选中的是第几条（`None`：选中的是 `(current)`）。没有选择框时 None
fn picker(screen: &str) -> Option<(Vec<String>, Option<usize>)> {
    let lines: Vec<&str> = screen.lines().collect();
    let head = lines.iter().rposition(|l| l.trim_start().starts_with("Rewind Conversation"))?;
    let end = head + lines[head..].iter().position(|l| l.trim_start().starts_with("Keyboard:"))?;
    let mut items = vec![];
    let mut sel = None;
    let mut current = false;
    for l in &lines[head + 1..end] {
        // 条目缩进 2（选中的是 `> `），时间那行缩进 4
        let (on, rest) = match (l.strip_prefix("> "), l.strip_prefix("  ")) {
            (Some(r), _) => (true, r),
            (None, Some(r)) if !r.starts_with(' ') => (false, r),
            _ => continue,
        };
        let t = rest.trim();
        if t == "(current)" {
            current = true;
            continue;
        }
        if t.is_empty() || t.starts_with("Workspace and artifact files") {
            continue;
        }
        if on {
            sel = Some(items.len());
        }
        items.push(t.to_string());
    }
    (current || sel.is_some()).then_some((items, sel))
}

/// 选择框里显示的一条是不是这句话（第一行，可能截断成 `...`）
fn shows(display: &str, line: &str) -> bool {
    let d = display.split_whitespace().collect::<Vec<_>>().join(" ");
    match d.strip_suffix("...").or_else(|| d.strip_suffix('…')) {
        Some(head) => {
            let head = head.trim_end();
            !head.is_empty() && line.starts_with(head)
        }
        None => !d.is_empty() && d == line,
    }
}

/// 在后台的 agy 里回退
pub struct Job {
    pub cmd: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// 要回到的那条消息的原话
    pub target: String,
    /// 它后面还有几条显示得一样的（从下往上数时要跳过）
    pub later_same: usize,
}

/// `Err`：`logged_out`（这个账号没登录）/ `not_found`（选择框里找不到这条，比如太早的消息被 agy 清掉了）/ `failed`
pub async fn run(job: Job) -> Result<(), &'static str> {
    let line = first_line(&job.target);
    if line.is_empty() {
        return Err("not_found");
    }
    let mut tui = Tui::spawn("agy-rewind", job.cmd, job.args, &job.cwd, job.env, COLS, ROWS).map_err(|e| {
        tracing::warn!(error = %e, "后台启动 agy 失败");
        "failed"
    })?;
    let screen = tui.wait_for(Duration::from_secs(60), |s| ready(s) || blocker(s).is_some()).await.ok_or("failed")?;
    match blocker(&screen) {
        Some("logged_out") => return Err("logged_out"),
        Some(_) => {
            // 信任这个目录（默认选中“是”）：会话本来就在这个目录里跑
            tui.send("\r");
            tui.wait_for(Duration::from_secs(30), ready).await.ok_or("failed")?;
        }
        None => {}
    }
    // 刚出来时还在重放历史，等一下再敲
    tui.pump(Duration::from_millis(800)).await;
    tui.send("/rewind");
    tui.wait_for(Duration::from_secs(5), |s| s.lines().any(|l| l.starts_with("> /rewind"))).await.ok_or("failed")?;
    tui.send("\r");
    let mut screen = match tui.wait_for(Duration::from_secs(10), |s| picker(s).is_some()).await {
        Some(s) => s,
        // 命令补全框把回车吃掉了：再按一次
        None => {
            tui.send("\r");
            tui.wait_for(Duration::from_secs(10), |s| picker(s).is_some()).await.ok_or("failed")?
        }
    };
    // 从 (current) 往上一条条移，数到这一条
    let mut hits = 0;
    let mut last = picker(&screen).and_then(|p| p.1);
    let found = loop {
        tui.send("\x1b[A");
        let moved = tui.wait_for(Duration::from_secs(3), |s| picker(s).is_some_and(|p| p.1.is_some() && p.1 != last)).await;
        let Some(s) = moved else { break false };
        screen = s;
        let Some((items, Some(at))) = picker(&screen) else { break false };
        last = Some(at);
        if shows(&items[at], &line) {
            if hits == job.later_same {
                break true;
            }
            hits += 1;
        }
    };
    if !found {
        tracing::info!(screen = %screen, "agy 的回退选择框里没找到要改的那条");
        tui.send("\x1b");
        tui.pump(Duration::from_millis(300)).await;
        return Err("not_found");
    }
    tui.send("\r");
    tui.wait_for(Duration::from_secs(15), |s| picker(s).is_none()).await.ok_or("failed")?;
    // 回退在选中时就写进去了；那句话放回了输入框，连按两次 Ctrl-C 退出（第一次清空输入框）
    tui.pump(Duration::from_millis(500)).await;
    for _ in 0..3 {
        tui.send("\x03");
        tui.pump(Duration::from_millis(400)).await;
        if tui.closed {
            break;
        }
    }
    if !tui.closed {
        tui.pump(Duration::from_secs(3)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = "────────────────────────────────────────────────────────────";

    #[test]
    fn reads_the_picker() {
        let s = format!(
            "> Say A\n{RULE}\n> Auto mode: edits\n{RULE}\nRewind Conversation\n  first line of a long prompt with many words so that it is quite long and prob...\n    (just now)\n  Say B\n    (just now)\n> Say B\n    (just now)\n  Say C\n    (just now)\n  (current)\nKeyboard: ↑/↓ Navigate  enter Select  esc Cancel\n"
        );
        let (items, sel) = picker(&s).unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(sel, Some(2));
        assert!(shows(&items[0], &first_line("first line of a long prompt with many words so that it is quite long and probably gets truncated\nsecond")));
        assert!(!shows(&items[0], "first line of a"));
        assert!(shows(&items[1], "Say B") && !shows(&items[3], "Say B"));

        let s = "Rewind Conversation (chat only)\nWorkspace and artifact files are left untouched.\n  Say A\n    (1m ago)\n> (current)\nKeyboard: ↑/↓ Navigate  enter Select  esc Cancel\n";
        assert_eq!(picker(s), Some((vec!["Say A".to_string()], None)));
        assert_eq!(picker(&format!("{RULE}\n> Say C\n{RULE}\n")), None, "回退之后：选择框没了，那句话在输入框里");
    }

    #[test]
    fn input_box_and_blockers() {
        assert!(ready(&format!("hello\n{RULE}\n> Auto mode: edits & safe commands auto-approved\n{RULE}\n? for shortcuts\n")));
        assert!(!ready("Antigravity CLI 1.5.20\n"));
        assert_eq!(blocker("Do you trust the contents of this project?\n> Yes, I trust this folder\n  No, exit"), Some("trust"));
        assert_eq!(blocker(&format!("{RULE}\n> hi\n{RULE}")), None);
    }

    #[test]
    fn first_line_is_what_the_picker_shows() {
        assert_eq!(first_line("\n  fix   the\tbug \nmore"), "fix the bug");
        assert_eq!(first_line(""), "");
    }

    /// 真的 agy：`AGY_REWIND_SESSION=<会话> AGY_REWIND_CWD=<目录> AGY_REWIND_TARGET=<那条消息> cargo test real_agy_rewind -- --ignored`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn real_agy_rewind() {
        let var = |k: &str| std::env::var(k).unwrap();
        let job = Job {
            cmd: "agy".into(),
            args: vec!["--conversation".into(), var("AGY_REWIND_SESSION")],
            cwd: var("AGY_REWIND_CWD").into(),
            env: vec![],
            target: var("AGY_REWIND_TARGET"),
            later_same: std::env::var("AGY_REWIND_LATER").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
        };
        assert_eq!(run(job).await, Ok(()));
    }
}

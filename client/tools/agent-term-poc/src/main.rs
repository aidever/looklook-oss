//! Unified terminal-driven AI Agent PoC CLI.
//!
//! Usage:
//!   agent-term-poc run   --agent <claude|codex|agy> [--cwd <dir>]
//!   agent-term-poc smoke --agent <claude|codex|agy|all> [--cwd <dir>] [--with-prompt]
//!   agent-term-poc dump  --agent <claude|codex|agy> [--cwd <dir>]

// Only the CLI, local PTY and automation experiments live here.
#[path = "../../../src/chat/native/mod.rs"]
mod native;
mod driver;
mod model;
mod term;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::driver::AgentDriver;
use crate::model::{AgentKind, AgentState, ApprovalDecision};

#[derive(Parser)]
#[command(name = "agent-term-poc", about = "Unified terminal-driven AI Agent PoC (Claude / Codex / Agy)")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum TargetAgent {
    Claude,
    Codex,
    Agy,
    All,
}

#[derive(Subcommand)]
enum Command {
    /// Interactive structured control REPL (read commands from stdin, output JSON results).
    Run {
        #[arg(long, value_enum)]
        agent: AgentKind,
        #[arg(long)]
        bin: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, default_value_t = true)]
        auto_trust: bool,
    },
    /// Automated smoke test covering lifecycle, state, usage, model/mode picker, and optional prompt turn.
    Smoke {
        #[arg(long, value_enum, default_value_t = TargetAgent::All)]
        agent: TargetAgent,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Also send a real prompt ("Reply with only OK") and test turn completion + clear.
        #[arg(long, default_value_t = false)]
        with_prompt: bool,
    },
    /// Boot an agent, wait for ready/blocker, and dump both plain screen + classified JSON state.
    Dump {
        #[arg(long, value_enum)]
        agent: AgentKind,
        #[arg(long)]
        bin: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Run { agent, bin, cwd, auto_trust } => run_repl(agent, bin, cwd, auto_trust).await,
        Command::Smoke { agent, cwd, with_prompt } => run_smoke(agent, cwd, with_prompt).await,
        Command::Dump { agent, bin, cwd } => run_dump(agent, bin, cwd).await,
    }
}

fn resolve_cwd(cwd: Option<PathBuf>) -> PathBuf {
    cwd.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

async fn run_dump(agent: AgentKind, bin: Option<String>, cwd: Option<PathBuf>) -> Result<()> {
    let dir = resolve_cwd(cwd);
    let mut drv = AgentDriver::spawn(agent, bin, vec![], &dir)?;
    let ready = drv.wait_ready(Duration::from_secs(20), true).await?;
    let events = drv.take_events();
    println!("=== PLAIN SCREEN ({}) ===", agent.as_str());
    println!("{}", drv.plain_screen());
    println!("=== CLASSIFIED STATE ===");
    println!("{}", serde_json::to_string_pretty(&ready)?);
    println!("=== INTERCEPTED EVENTS ===");
    println!("{}", serde_json::to_string_pretty(&events)?);
    let _ = drv.exit().await;
    Ok(())
}

async fn run_smoke(target: TargetAgent, cwd: Option<PathBuf>, with_prompt: bool) -> Result<()> {
    let dir = resolve_cwd(cwd);
    let agents: Vec<AgentKind> = match target {
        TargetAgent::Claude => vec![AgentKind::Claude],
        TargetAgent::Codex => vec![AgentKind::Codex],
        TargetAgent::Agy => vec![AgentKind::Agy],
        TargetAgent::All => vec![AgentKind::Claude, AgentKind::Codex, AgentKind::Agy],
    };

    for kind in agents {
        println!("\n================ SMOKE: {} ================", kind.as_str());
        let mut drv = match AgentDriver::spawn(kind, None, vec![], &dir) {
            Ok(d) => d,
            Err(e) => {
                println!("[FAIL] spawn: {e}");
                continue;
            }
        };

        let ready = drv.wait_ready(Duration::from_secs(25), true).await?;
        println!("[{}] wait_ready -> {} ({:?})", if ready.ok { "PASS" } else { "WARN" }, ready.detail, ready.state);
        if !ready.ok {
            println!("--- screen snapshot ---\n{}", drv.plain_screen());
            let _ = drv.exit().await;
            continue;
        }

        let usage = drv.usage().await?;
        println!("[{}] usage -> {}", if usage.ok { "PASS" } else { "FAIL" }, usage.detail);

        // Open /model picker and dismiss to verify modal round-trip without mutating config.
        let model_open = drv.slash_command("/model").await?;
        println!(
            "[{}] /model open -> state={:?}",
            if matches!(model_open.state, AgentState::Dialog(_)) { "PASS" } else { "INFO" },
            model_open.state
        );
        let _ = drv.dismiss_dialog().await;

        if with_prompt {
            let sent = drv.send_message("Reply with only: OK", &[]).await?;
            println!("[{}] send_message -> {}", if sent.ok { "PASS" } else { "FAIL" }, sent.detail);
            let done = drv.wait_turn_done(Duration::from_secs(45)).await?;
            println!("[{}] wait_turn_done -> {}", if done.ok { "PASS" } else { "FAIL" }, done.detail);
            let cleared = drv.clear().await?;
            println!("[{}] clear -> {}", if cleared.ok { "PASS" } else { "FAIL" }, cleared.detail);
        }

        let events = drv.take_events();
        println!("[INFO] intercepted {} terminal event(s)", events.len());
        let exited = drv.exit().await?;
        println!("[{}] exit -> {}", if exited.ok { "PASS" } else { "FAIL" }, exited.detail);
    }
    Ok(())
}

async fn run_repl(agent: AgentKind, bin: Option<String>, cwd: Option<PathBuf>, auto_trust: bool) -> Result<()> {
    let dir = resolve_cwd(cwd);
    let mut drv = AgentDriver::spawn(agent, bin, vec![], &dir)?;
    let ready = drv.wait_ready(Duration::from_secs(30), auto_trust).await?;
    println!("{}", serde_json::to_string(&ready)?);
    eprintln!(
        "Commands: state | events | screen | send <msg> | wait | interrupt | approve | allow-session | deny [reason] | choose <idx> | answer <text> | dismiss | model <name> | effort <lvl> | mode <name> | fast | compact | clear | rewind [prefix] | usage | slash </cmd> | quit"
    );

    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (verb, arg) = match trimmed.split_once(' ') {
            Some((v, a)) => (v, a.trim()),
            None => (trimmed, ""),
        };
        let res = match verb {
            "state" => {
                let st = drv.inspect(Duration::from_millis(100)).await;
                println!("{}", serde_json::to_string(&st)?);
                continue;
            }
            "events" => {
                let _ = drv.inspect(Duration::from_millis(50)).await;
                println!("{}", serde_json::to_string(&drv.take_events())?);
                continue;
            }
            "screen" => {
                let _ = drv.inspect(Duration::from_millis(50)).await;
                println!("{}", drv.plain_screen());
                continue;
            }
            "send" => drv.send_message(arg, &[]).await?,
            "wait" => drv.wait_turn_done(Duration::from_secs(120)).await?,
            "interrupt" => drv.interrupt().await?,
            "approve" => drv.respond_approval(ApprovalDecision::Allow).await?,
            "allow-session" => drv.respond_approval(ApprovalDecision::AllowSession).await?,
            "deny" => drv
                .respond_approval(ApprovalDecision::Deny {
                    reason: (!arg.is_empty()).then(|| arg.to_string()),
                })
                .await?,
            "choose" => {
                let idx: usize = arg.parse().unwrap_or(0);
                drv.choose_option(idx).await?
            }
            "answer" => drv.answer_question(None, Some(arg)).await?,
            "dismiss" => drv.dismiss_dialog().await?,
            "model" => drv.set_model(arg).await?,
            "effort" => drv.set_effort(arg).await?,
            "mode" => drv.set_permission_mode(arg).await?,
            "fast" => drv.toggle_fast().await?,
            "compact" => drv.compact().await?,
            "clear" => drv.clear().await?,
            "rewind" => drv.rewind((!arg.is_empty()).then_some(arg)).await?,
            "usage" => drv.usage().await?,
            "slash" => drv.slash_command(arg).await?,
            "quit" | "exit" => {
                let out = drv.exit().await?;
                println!("{}", serde_json::to_string(&out)?);
                break;
            }
            other => {
                eprintln!("Unknown command: {other}");
                continue;
            }
        };
        println!("{}", serde_json::to_string(&res)?);
    }
    Ok(())
}

//! Shell adapters and a line-oriented fallback for minimal POSIX shells.
use anyhow::{ensure, Result};
use clap::{CommandFactory, ValueEnum};
use std::io::{self, Write};

#[derive(Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    /// 列出候选，例如 completion sh access la / Print matching words, e.g. completion sh access la
    Sh,
}

pub fn print(shell: Shell, words: &[String]) -> Result<()> {
    static CLI: std::sync::OnceLock<clap::Command> = std::sync::OnceLock::new();
    let mut cmd = public_commands(CLI.get_or_init(super::Cli::command));
    let generator = match shell {
        Shell::Bash => clap_complete::Shell::Bash,
        Shell::Fish => clap_complete::Shell::Fish,
        Shell::Zsh => clap_complete::Shell::Zsh,
        Shell::Sh => {
            cmd.build();
            let mut output = Vec::new();
            for word in candidates(&cmd, words) {
                writeln!(output, "{word}")?;
            }
            return emit(&output);
        }
    };
    ensure!(
        words.is_empty(),
        "只有 sh 模式需要输入前缀 / Prefixes are only supported with sh"
    );
    let mut output = Vec::new();
    clap_complete::generate(generator, &mut cmd, "looklook", &mut output);
    emit(&output)
}

fn emit(output: &[u8]) -> Result<()> {
    // Consumers such as grep -q can exit as soon as they find a match.
    match io::stdout().lock().write_all(output) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

// clap_complete includes hidden installer commands and flags by default.
fn public_commands(src: &'static clap::Command) -> clap::Command {
    let mut cmd = clap::Command::new(src.get_name())
        .visible_aliases(src.get_visible_aliases())
        .args(src.get_arguments().filter(|a| !a.is_hide_set()).cloned())
        .subcommands(
            src.get_subcommands()
                .filter(|s| !s.is_hide_set())
                .map(public_commands),
        );
    if let Some(about) = src.get_about() {
        cmd = cmd.about(about.clone());
    }
    if let Some(version) = src.get_version() {
        cmd = cmd.version(version);
    }
    cmd
}

fn candidates(mut cmd: &clap::Command, words: &[String]) -> Vec<String> {
    let mut prefix = "";
    for (index, word) in words.iter().enumerate() {
        if let Some(child) = cmd.find_subcommand(word).filter(|c| !c.is_hide_set()) {
            cmd = child;
        } else if index + 1 == words.len() {
            prefix = word;
        } else {
            return vec![];
        }
    }
    let mut out = vec![];
    for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
        out.push(sub.get_name().to_owned());
        out.extend(sub.get_visible_aliases().map(str::to_owned));
    }
    for arg in cmd.get_arguments().filter(|a| !a.is_hide_set()) {
        if let Some(long) = arg.get_long() {
            out.push(format!("--{long}"));
        } else if arg.is_positional() {
            out.extend(
                arg.get_possible_values()
                    .iter()
                    .filter(|v| !v.is_hide_set())
                    .map(|v| v.get_name().to_owned()),
            );
        }
    }
    out.retain(|s| s.starts_with(prefix));
    out
}

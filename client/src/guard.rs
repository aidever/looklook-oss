//! 命令规则（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §11）：管理员配的硬红线。AI 要运行的命令命中规则就直接拒绝，
//! 把原因告诉 AI 让它换个做法；从来不叫人来批（核心思想：人给任务、AI 自主执行，不逐条审批）。
//!
//! - 规则存在同步集合 `guard`（所有电脑一份）：内置的几条建议拒绝规则（默认都关，用户自己开），加上用户自己的规则
//!   （命令里包含的片段，`*` 代表任意字符，不分大小写）；
//! - 旧版有“要确认”的规则和内置的“危险命令要确认”：读取时直接丢掉要确认的规则，只留拒绝的（见 [`RawGuard`]）；
//! - Claude Code 用注入的 PreToolUse hook（全权模式下也生效）；Codex、agy 在命令执行前的审批请求里判，全权（不发审批）时
//!   看看替它们先过一遍（见 codex_chat.rs、agy_chat.rs）。只看命令，不管文件读写（交给检查点）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::LocalError;
use crate::gateway::App;
use crate::settings_sync;
use crate::store::Store;

const COLLECTION: &str = "guard";
const ITEM: &str = "config";
const MAX_RULES: usize = 50;
const MAX_PATTERN: usize = 200;

/// 一条拒绝规则：命令里含这些片段（`*` 隔开，按顺序出现）就拒绝
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawGuard")]
pub struct Guard {
    /// 打开了的内置建议规则（[`BUILTIN`] 的 id）；默认一条都不开
    pub builtin_on: Vec<String>,
    pub rules: Vec<Rule>,
    /// 每轮开始拍检查点（checkpoint.rs）。和命令规则一起放在“安全网”里
    pub checkpoints: bool,
}

impl Default for Guard {
    fn default() -> Self {
        Self { builtin_on: vec![], rules: vec![], checkpoints: true }
    }
}

/// 存下来的样子（含旧版字段）。旧版规则带 `action`：`confirm` 的丢掉（不再有“要确认”），别的当拒绝；旧版的 `builtin`、
/// `builtin_off`（内置的要确认）不再认，内置规则一律从关着开始
#[derive(Deserialize)]
#[serde(default)]
struct RawGuard {
    builtin_on: Vec<String>,
    rules: Vec<RawRule>,
    checkpoints: bool,
}

#[derive(Deserialize)]
struct RawRule {
    pattern: String,
    #[serde(default)]
    action: Option<String>,
}

impl Default for RawGuard {
    fn default() -> Self {
        Self { builtin_on: vec![], rules: vec![], checkpoints: true }
    }
}

impl From<RawGuard> for Guard {
    fn from(r: RawGuard) -> Self {
        let rules = r.rules.into_iter().filter(|x| x.action.as_deref() != Some("confirm")).map(|x| Rule { pattern: x.pattern }).collect();
        Guard { builtin_on: r.builtin_on, rules, checkpoints: r.checkpoints }
    }
}

/// 内置的建议拒绝规则：id（存在 `builtin_on` 里，界面按它找说明）和命令的样子（给人看的规则名）。只收做了就很难挽回的
pub const BUILTIN: &[(&str, &str)] = &[
    ("rm_wide", "rm -rf ~ / . *"),
    ("mkfs", "mkfs"),
    ("dd_dev", "dd of=/dev/…"),
    ("shred", "shred / wipefs"),
    ("git_push_force", "git push --force"),
    ("sql_drop", "DROP TABLE / DATABASE"),
];

/// 内置规则的名字
fn builtin_name(id: &str) -> &'static str {
    BUILTIN.iter().find(|(k, _)| *k == id).map(|(_, n)| *n).unwrap_or("")
}

/// 命中的规则：给人看的规则名（内置规则是命令的样子，例如 `git push --force`；用户规则是原文）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub rule: String,
    /// 内置规则的 id（[`BUILTIN`]）；用户自己加的规则是 None
    pub builtin: Option<&'static str>,
}

impl Hit {
    /// 拒绝时告诉 AI 的话：别重试、别绕，换个做法
    pub fn deny_message(&self) -> String {
        format!(
            "A Looklook safety rule blocks this command ({}). Do not retry it or work around it; find another way to reach the goal. Nobody will be asked to approve it.",
            self.rule
        )
    }
}

pub fn load(store: &Store) -> Guard {
    settings_sync::values(store, COLLECTION).ok().and_then(|mut m| m.remove(ITEM)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

pub fn save(app: &App, g: &Guard) -> Result<(), LocalError> {
    let v: Value = serde_json::to_value(g).unwrap_or_default();
    if settings_sync::write_local(&app.store, app.account.clock.now_ms(), COLLECTION, &[(ITEM, Some(v))])? {
        app.sync.poke();
    }
    Ok(())
}

/// 整理、检查界面提交的规则：去掉首尾空白，片段不能是空的或者只有 `*`，重复的只留第一条
pub fn validate(mut g: Guard) -> Result<Guard, LocalError> {
    if g.rules.len() > MAX_RULES {
        return Err(LocalError::invalid("rules", "too_many"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut rules = Vec::with_capacity(g.rules.len());
    for mut r in g.rules {
        r.pattern = r.pattern.trim().to_string();
        if r.pattern.chars().count() > MAX_PATTERN || r.pattern.chars().all(|c| c == '*' || c.is_whitespace()) {
            return Err(LocalError::invalid("pattern", "invalid"));
        }
        if seen.insert(normalize(&r.pattern)) {
            rules.push(r);
        }
    }
    g.rules = rules;
    // 只留认得的内置规则 id，按名单顺序、不重复
    g.builtin_on = BUILTIN.iter().filter(|(k, _)| g.builtin_on.iter().any(|o| o == k)).map(|(k, _)| k.to_string()).collect();
    Ok(g)
}

/// 这条命令命中哪条拒绝规则：先看用户自己的，再看打开了的内置建议规则
pub fn check(g: &Guard, cmd: &str) -> Option<Hit> {
    let text = normalize(cmd);
    g.rules.iter().find(|r| matches(&normalize(&r.pattern), &text)).map(|r| Hit { rule: r.pattern.clone(), builtin: None }).or_else(|| {
        let id = severe_where(cmd, |id| g.builtin_on.iter().any(|o| o == id))?;
        Some(Hit { rule: builtin_name(id).to_string(), builtin: Some(id) })
    })
}

/// 小写，连续的空白当一个空格
fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 片段按顺序都在命令里（`*` 隔开的几段）
fn matches(pattern: &str, text: &str) -> bool {
    let mut rest = text;
    for piece in pattern.split('*').filter(|p| !p.is_empty()) {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    true
}

/// 去掉命令词外层的引号与前导反斜杠（如 `\rm`、`'rm'`）
fn clean_word(w: &str) -> String {
    w.trim_matches(['\'', '"']).trim_start_matches('\\').to_string()
}

/// 规范化 `rm` 的路径参数，消除重复 `/` 和末尾 `/.`，识别广域删除目标
fn is_wide_rm_target(raw: &str) -> bool {
    let mut s = raw.trim_matches(['\'', '"']).to_string();
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    loop {
        if let Some(stripped) = s.strip_suffix("/.") {
            s = if stripped.is_empty() { "/".to_string() } else { stripped.to_string() };
        } else if s.len() > 1 && s.ends_with('/') {
            s.pop();
        } else {
            break;
        }
    }
    let a = s.as_str();
    matches!(a, "/" | "" | "~" | "$home" | "${home}" | "*" | "." | ".." | "./*" | "~/*" | "/*" | "$home/*" | "${home}/*")
        || a.starts_with("../")
}

/// 跳过 `sudo`/`env`/`bash -e -c`/`command`/`busybox`/环境变量赋值等前缀，定位实际被执行的程序与参数
fn unwrap_command(tokens: &[String]) -> Option<(String, &[String])> {
    fn base(x: &str) -> &str {
        x.rsplit('/').next().unwrap_or(x).trim_start_matches('\\')
    }
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        // 前导环境变量赋值（如 `FOO=1 rm -rf /`）
        if let Some((k, _)) = tok.split_once('=') {
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                i += 1;
                continue;
            }
        }
        let prog = base(tok);
        match prog {
            "sudo" | "doas" => {
                i += 1;
                while i < tokens.len() {
                    let a = tokens[i].as_str();
                    if a == "--" {
                        i += 1;
                        break;
                    }
                    if matches!(a, "-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-T" | "-U") {
                        i += 2;
                        continue;
                    }
                    if a.starts_with('-') || a.contains('=') {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            "env" => {
                i += 1;
                while i < tokens.len() {
                    let a = tokens[i].as_str();
                    if a == "--" {
                        i += 1;
                        break;
                    }
                    if matches!(a, "-u" | "-C" | "-S" | "--unset" | "--chdir") {
                        i += 2;
                        continue;
                    }
                    if a.starts_with('-') || a.contains('=') {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            "command" | "builtin" | "nohup" | "time" | "exec" | "busybox" | "eval" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let stop = tokens[i] == "--";
                    i += 1;
                    if stop {
                        break;
                    }
                }
            }
            "nice" | "timeout" => {
                let is_timeout = prog == "timeout";
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let a = tokens[i].as_str();
                    if a == "--" {
                        i += 1;
                        break;
                    }
                    if matches!(a, "-n" | "-s" | "-k") {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                // `timeout <duration> <cmd>` 跳过时长参数
                if is_timeout && i < tokens.len() {
                    i += 1;
                }
            }
            "bash" | "sh" | "zsh" | "dash" | "ash" | "ksh" | "fish" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let a = tokens[i].as_str();
                    if a == "--" {
                        i += 1;
                        break;
                    }
                    if matches!(a, "-o" | "+o") {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            _ => return Some((prog.to_string(), &tokens[i + 1..])),
        }
    }
    None
}

/// 跳过 `git` 全局选项（如 `-C dir`、`-c k=v`、`--git-dir=...`），返回子命令及其参数
fn git_subcommand(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--config-env") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return Some((a, &args[i + 1..]));
    }
    args.get(i).map(|s| (s.as_str(), &args[i + 1..]))
}

/// 内置建议规则的检测：只认 `on` 放行（打开了）的那几条，没打开的命中了也接着看命令里别的部分。返回 [`BUILTIN`] 里的 id
fn severe_where(cmd: &str, on: impl Fn(&str) -> bool) -> Option<&'static str> {
    let lower = cmd.to_lowercase();
    // Codex 的命令带着 `bash -lc '…'` 外壳：词两边的引号和前导反斜杠去掉；同时拆分反引号和子 shell
    let parts: Vec<Vec<String>> = lower
        .split([';', '&', '|', '\n', '(', ')', '`'])
        .map(|p| p.split_whitespace().map(clean_word).filter(|w| !w.is_empty()).collect())
        .collect();
    for w in &parts {
        let Some((prog, args)) = unwrap_command(w) else { continue };
        let mut opts_done = false;
        let mut flags: Vec<&str> = Vec::new();
        let mut positionals: Vec<&str> = Vec::new();
        for a in args {
            if !opts_done && a == "--" {
                opts_done = true;
                continue;
            }
            if !opts_done && a.starts_with('-') {
                flags.push(a.as_str());
            } else {
                positionals.push(a.as_str());
            }
        }
        let has_flag = |f: &str| flags.iter().any(|x| *x == f);
        let short = |c: char| flags.iter().any(|x| x.starts_with('-') && !x.starts_with("--") && x.contains(c));
        let hit = match prog.as_str() {
            "rm" if short('r') || has_flag("--recursive") => {
                (has_flag("--no-preserve-root") || positionals.iter().any(|a| is_wide_rm_target(a))).then_some("rm_wide")
            }
            "git" => match git_subcommand(args) {
                Some(("push", sub_args)) if sub_args.iter().any(|a| a.starts_with("--force") || a == "-f" || (a.starts_with('+') && a.len() > 1)) => Some("git_push_force"),
                _ => None,
            },
            "dd" if args.iter().any(|a| a.starts_with("of=/dev/")) => Some("dd_dev"),
            "shred" | "wipefs" => Some("shred"),
            p if p.starts_with("mkfs") => Some("mkfs"),
            _ => None,
        };
        if let Some(h) = hit.filter(|h| on(h)) {
            return Some(h);
        }
    }
    let words = normalize(&lower);
    if on("sql_drop") && (words.contains("drop table") || words.contains("drop database") || words.contains("drop schema")) {
        return Some("sql_drop");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_on() -> Guard {
        Guard { builtin_on: BUILTIN.iter().map(|(k, _)| k.to_string()).collect(), ..Default::default() }
    }

    fn rule(g: &Guard, c: &str) -> Option<&'static str> {
        check(g, c).and_then(|h| h.builtin)
    }

    #[test]
    fn severe_commands() {
        let g = all_on();
        for (c, id) in [
            ("rm -rf ~", "rm_wide"),
            ("cd /x && rm -rf ./*", "rm_wide"),
            ("sudo rm -fr /", "rm_wide"),
            ("rm -r --no-preserve-root /", "rm_wide"),
            ("rm -rf $HOME/", "rm_wide"),
            ("rm -rf ../other", "rm_wide"),
            ("git push --force origin main", "git_push_force"),
            ("git push -f", "git_push_force"),
            ("git push origin +main", "git_push_force"),
            ("git push --force-with-lease", "git_push_force"),
            ("psql -c 'DROP  TABLE users'", "sql_drop"),
            ("/bin/bash -lc 'rm -rf ~'", "rm_wide"),
            ("dd if=a.img of=/dev/sdb", "dd_dev"),
            ("mkfs.ext4 /dev/sdb1", "mkfs"),
            ("wipefs -a /dev/sdb", "shred"),
        ] {
            assert_eq!(rule(&g, c), Some(id), "{c}");
        }
    }

    #[test]
    fn everyday_commands_pass() {
        let g = all_on();
        for c in [
            "rm -rf build dist",
            "rm -rf node_modules",
            "rm -rf /tmp/x",
            "rm a.txt",
            "git push origin feat/x",
            "git reset --hard HEAD~3",
            "git status",
            "cargo clean",
            "docker rm -f web",
            "kubectl delete ns prod",
            "npm test",
            "echo 'drop it' > a",
            "chmod -R 755 .",
        ] {
            assert_eq!(check(&g, c), None, "{c}");
        }
    }

    #[test]
    fn builtin_off_by_default_and_per_rule() {
        // 一条都没开：什么都不拦
        assert_eq!(check(&Guard::default(), "rm -rf ~"), None);
        // 只开一条：别的建议规则不管，组合命令里开着的那条照样拦
        let one = Guard { builtin_on: vec!["git_push_force".into()], ..Default::default() };
        assert_eq!(check(&one, "rm -rf ~"), None);
        assert_eq!(check(&one, "rm -rf ~ && git push -f").map(|h| h.rule), Some("git push --force".into()));
    }

    #[test]
    fn user_rules() {
        let g = Guard { rules: vec![Rule { pattern: "npm publish".into() }, Rule { pattern: "git push --force".into() }], ..all_on() };
        assert_eq!(check(&g, "cd pkg && NPM  publish --tag next"), Some(Hit { rule: "npm publish".into(), builtin: None }));
        assert_eq!(check(&g, "npm test"), None);
        // 用户自己的规则优先于内置的
        assert_eq!(check(&g, "git push --force"), Some(Hit { rule: "git push --force".into(), builtin: None }));
        let msg = check(&g, "npm publish").unwrap().deny_message();
        assert!(msg.contains("npm publish") && msg.contains("another way"), "{msg}");
    }

    #[test]
    fn validation() {
        let g = |p: &str| Guard { rules: vec![Rule { pattern: p.into() }], ..Default::default() };
        assert!(validate(g("  * ")).is_err());
        assert!(validate(g("")).is_err());
        assert_eq!(validate(g("  npm publish ")).unwrap().rules[0].pattern, "npm publish");
        let dup = Guard { rules: vec![Rule { pattern: "a b".into() }, Rule { pattern: "A  B".into() }], ..Default::default() };
        assert_eq!(validate(dup).unwrap().rules.len(), 1);
        let on = Guard { builtin_on: vec!["mkfs".into(), "nope".into(), "mkfs".into()], ..Default::default() };
        assert_eq!(validate(on).unwrap().builtin_on, vec!["mkfs".to_string()]);
        // 没存过：内置规则都关着，检查点开着
        let empty = serde_json::from_str::<Guard>("{}").unwrap();
        assert!(empty.builtin_on.is_empty() && empty.checkpoints && empty.rules.is_empty());
    }

    #[test]
    fn old_confirm_rules_are_dropped() {
        // 旧版存的：要确认的规则丢掉，拒绝的保留；旧的“危险命令要确认”总开关不再认
        let old = serde_json::json!({
            "builtin": true,
            "builtin_off": ["git_clean"],
            "checkpoints": false,
            "rules": [{ "pattern": "npm publish", "action": "deny" }, { "pattern": "psql*prod", "action": "confirm" }],
        });
        let g: Guard = serde_json::from_value(old).unwrap();
        assert_eq!(g.rules, vec![Rule { pattern: "npm publish".into() }]);
        assert!(g.builtin_on.is_empty() && !g.checkpoints);
        assert_eq!(check(&g, "git reset --hard"), None);
    }

    #[test]
    fn severe_wrapper_and_flag_bypasses_blocked() {
        let g = all_on();
        for (c, id) in [
            ("sudo -u root rm -rf /", "rm_wide"),
            ("sudo -- rm -rf ~", "rm_wide"),
            ("env FOO=1 BAR=2 rm -rf /", "rm_wide"),
            ("FOO=1 rm -rf /", "rm_wide"),
            ("bash -e -c 'rm -rf /'", "rm_wide"),
            ("sh -eu -c \"rm -rf ~\"", "rm_wide"),
            ("command rm -rf /", "rm_wide"),
            ("busybox rm -rf /", "rm_wide"),
            ("\\rm -rf /", "rm_wide"),
            ("rm -rf -- /", "rm_wide"),
            ("rm -rf /./", "rm_wide"),
            ("rm -rf //", "rm_wide"),
            ("rm -rf $HOME/.", "rm_wide"),
            ("echo `rm -rf /`", "rm_wide"),
            ("timeout 10 rm -rf /", "rm_wide"),
            ("git -C /repo push --force origin main", "git_push_force"),
            ("git -c core.sshCommand=x push -f", "git_push_force"),
            ("git --git-dir=.git push origin +main", "git_push_force"),
        ] {
            assert_eq!(rule(&g, c), Some(id), "expected {id} for: {c}");
        }
        // Safe variants with global git flags or normal rm targets still pass
        for c in [
            "git -C /repo push origin feat/ok",
            "env FOO=1 rm -rf build",
            "sudo -u app rm -rf /tmp/cache",
        ] {
            assert_eq!(check(&g, c), None, "should allow: {c}");
        }
    }
}

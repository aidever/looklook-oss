//! 终端用量查询：通过 `hidden_tui`（真实 PTY + VT 内核）向官方 CLI 交互式发送 `/status` 或 `/usage`，
//! 替代无头 `-p /usage --output-format ...` 与 `codex app-server` 的 `account/rateLimits/read`。
//!
//! 仅在对应引擎开启原生 TUI 预览开关（`Settings::native_launch`）时启用；未开启时沿用原有通路。
//! 防风控与安全边界：
//! - 全局单并发队列（同一时间只运行 1 个后台查询 PTY，避免多账号并发打接口）。
//! - 缓存 10 分钟、单账号最小冷却 60 秒（手动刷新跳过 TTL，但仍受全局串行队列保护）。
//! - 解析不全时绝不编造数值、绝不触发自动换号，保留原始终端文本供降级排查。
//! - Codex TUI 模式下 `reset_credits` / `reset_cards` 置空，隐藏一键用重置卡按钮。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::hidden_tui::Tui;

const COLS: u16 = 160;
const ROWS: u16 = 50;

/// TUI 用量缓存有效期（10 分钟），替代旧版 2 分钟高频刷新
pub const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
pub const CACHE_TTL_MS: i64 = 10 * 60 * 1000;
/// 同一账号自动触发刷新的最小冷却间隔（60 秒）
const MIN_COOLDOWN: Duration = Duration::from_secs(60);

/// 全局单并发锁：同一时间最多跑一个后台查询 PTY
fn global_gate() -> &'static tokio::sync::Mutex<()> {
    static M: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    M.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[derive(Clone)]
struct CacheEntry {
    at: Instant,
    value: Value,
}

fn codex_cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static C: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn cooldowns() -> &'static Mutex<HashMap<String, Instant>> {
    static C: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn check_and_mark_cooldown(key: &str, force: bool) -> bool {
    let mut map = cooldowns().lock().unwrap_or_else(|e| e.into_inner());
    if !force && map.get(key).is_some_and(|t| t.elapsed() < MIN_COOLDOWN) {
        return false;
    }
    map.insert(key.to_string(), Instant::now());
    true
}

/// 跨平台包装命令行（Windows `.cmd`/`.bat` 走 `cmd.exe /d /c`，Unix 走登录 shell `exec`）
fn wrap_cli(shell: &str, cli: &str, cli_args: Vec<String>) -> (String, Vec<String>) {
    if cfg!(windows) {
        let p = Path::new(cli);
        let resolved = match p.with_extension("cmd") {
            c if p.extension().is_none() && c.is_file() => c,
            _ => p.to_path_buf(),
        };
        if resolved
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        {
            let mut a = vec!["/d".to_string(), "/c".into(), resolved.display().to_string()];
            a.extend(cli_args);
            ("cmd.exe".to_string(), a)
        } else {
            (resolved.display().to_string(), cli_args)
        }
    } else {
        let mut a = vec!["-lc".to_string(), "exec \"$0\" \"$@\"".into(), cli.to_string()];
        a.extend(cli_args);
        (shell.to_string(), a)
    }
}

fn local_now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    #[cfg(unix)]
    {
        let secs = now.unix_timestamp() as libc::time_t;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        // SAFETY: localtime_r writes into our valid stack buffer `tm`.
        let ok = unsafe { !libc::localtime_r(&secs, tm.as_mut_ptr()).is_null() };
        if ok {
            let tm = unsafe { tm.assume_init() };
            if let Ok(offset) = UtcOffset::from_whole_seconds(tm.tm_gmtoff as i32) {
                return now.to_offset(offset);
            }
        }
    }
    now
}

fn pct_round(v: f64) -> f64 {
    (v.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

// ============================================================================
// 时间与百分比解析辅助
// ============================================================================

/// 从文本中提取 `XX% left` 或 `XX% used`，统一折算为「已用百分比」(0..=100)。
fn extract_used_percent(line: &str) -> Option<f64> {
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'%' {
            continue;
        }
        // 向前找数字（支持小数）
        let mut start = idx;
        while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
            start -= 1;
        }
        if start == idx {
            continue;
        }
        let Ok(num) = line[start..idx].parse::<f64>() else {
            continue;
        };
        if !num.is_finite() || !(0.0..=100.0).contains(&num) {
            continue;
        }
        let after = line[idx + 1..].trim_start().to_ascii_lowercase();
        let before = line[..start].to_ascii_lowercase();
        if after.starts_with("left")
            || after.starts_with("remaining")
            || before.ends_with("remaining ")
            || before.ends_with("left ")
        {
            return Some(pct_round(100.0 - num));
        }
        if after.starts_with("used") || after.is_empty() || after.starts_with(')') || after.starts_with('(') {
            return Some(pct_round(num));
        }
        // 兜底：若整行明确写了 left/remaining 则按剩余折算，否则按已用
        let low = line.to_ascii_lowercase();
        if low.contains("left") || low.contains("remaining") {
            return Some(pct_round(100.0 - num));
        }
        return Some(pct_round(num));
    }
    None
}

fn parse_month_name(s: &str) -> Option<Month> {
    match s.trim().trim_end_matches([',', '.']).to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(Month::January),
        "feb" | "february" => Some(Month::February),
        "mar" | "march" => Some(Month::March),
        "apr" | "april" => Some(Month::April),
        "may" => Some(Month::May),
        "jun" | "june" => Some(Month::June),
        "jul" | "july" => Some(Month::July),
        "aug" | "august" => Some(Month::August),
        "sep" | "sept" | "september" => Some(Month::September),
        "oct" | "october" => Some(Month::October),
        "nov" | "november" => Some(Month::November),
        "dec" | "december" => Some(Month::December),
        _ => None,
    }
}

/// 解析 `12:33 PM`、`3pm`、`15:00`、`11:47 AM` 为 `Time`。
fn parse_clock_token(tokens: &[&str]) -> Option<Time> {
    for i in 0..tokens.len() {
        let raw = tokens[i].trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | ';'));
        if raw.is_empty() {
            continue;
        }
        let low = raw.to_ascii_lowercase();
        let (core, inline_ampm) = if let Some(s) = low.strip_suffix("am") {
            (s, Some(false))
        } else if let Some(s) = low.strip_suffix("pm") {
            (s, Some(true))
        } else {
            (low.as_str(), None)
        };

        let next_ampm = tokens.get(i + 1).and_then(|n| {
            let nl = n
                .trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | ';'))
                .to_ascii_lowercase();
            match nl.as_str() {
                "am" => Some(false),
                "pm" => Some(true),
                _ => None,
            }
        });
        let ampm = inline_ampm.or(next_ampm);

        let (h_str, m_str) = if let Some((h, m)) = core.split_once(':') {
            (h, m)
        } else if ampm.is_some() && !core.is_empty() && core.chars().all(|c| c.is_ascii_digit()) {
            (core, "0")
        } else {
            continue;
        };

        let Ok(mut hour) = h_str.parse::<u8>() else {
            continue;
        };
        let Ok(min) = m_str.parse::<u8>() else {
            continue;
        };
        if min >= 60 {
            continue;
        }
        if let Some(is_pm) = ampm {
            if hour == 0 || hour > 12 {
                continue;
            }
            if is_pm && hour < 12 {
                hour += 12;
            } else if !is_pm && hour == 12 {
                hour = 0;
            }
        } else if hour >= 24 {
            continue;
        }
        if let Ok(t) = Time::from_hms(hour, min, 0) {
            return Some(t);
        }
    }
    None
}

/// 从 `resets ...` 片段中解析出相对持续时间（如 `in 2h 15m` / `in 58m39s`）或日期时间（如 `12:33 PM` / `11:47 PM on 24 Dec` / `Dec 24 at 3pm`），
/// 返回 RFC 3339 字符串。解析不出时返回 None（绝不猜测）。
pub(crate) fn parse_resets_at(text: &str, now: OffsetDateTime) -> Option<String> {
    let low = text.to_ascii_lowercase();
    let idx = low.find("resets").or_else(|| low.find("reset"))?;
    let mut rest = text[idx..].trim();
    if let Some(s) = rest.strip_prefix("resets").or_else(|| rest.strip_prefix("Resets")) {
        rest = s;
    } else if let Some(s) = rest.strip_prefix("reset").or_else(|| rest.strip_prefix("Reset")) {
        rest = s;
    }
    // 截断到右括号（如果有的话）
    if let Some(p) = rest.find(')') {
        rest = &rest[..p];
    }
    // 去掉尾部的括号时区如 `(Asia/Shanghai)`
    if let Some(p) = rest.find('(') {
        rest = &rest[..p];
    }
    let rest = rest.trim().trim_start_matches([':', '·', '-']).trim();
    if rest.is_empty() {
        return None;
    }

    // 1. 相对倒计时：如 `in 58m39s` / `in 2h 15m` / `in 3d 4h`
    if let Some(rel) = rest
        .strip_prefix("in ")
        .or_else(|| rest.strip_prefix("In "))
    {
        if let Some(secs) = parse_relative_duration_secs(rel) {
            let target = now + time::Duration::seconds(secs);
            return target
                .to_offset(UtcOffset::UTC)
                .format(&time::format_description::well_known::Rfc3339)
                .ok();
        }
    }

    // 2. 拆 token 解析日期（`24 Dec` / `Dec 24`）+ 时刻（`12:33 PM` / `3pm` / `15:00`）
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let clock = parse_clock_token(&tokens);
    let mut parsed_md: Option<(Month, u8)> = None;
    for i in 0..tokens.len() {
        if let Some(m) = parse_month_name(tokens[i]) {
            if let Some(prev) = i.checked_sub(1).and_then(|j| tokens.get(j)) {
                if let Ok(d) = prev.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u8>() {
                    if (1..=31).contains(&d) {
                        parsed_md = Some((m, d));
                        break;
                    }
                }
            }
            if let Some(next) = tokens.get(i + 1) {
                if let Ok(d) = next.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u8>() {
                    if (1..=31).contains(&d) {
                        parsed_md = Some((m, d));
                        break;
                    }
                }
            }
        }
    }

    let dt = match (parsed_md, clock) {
        (Some((month, day)), Some(t)) => {
            let mut year = now.year();
            let mut date = Date::from_calendar_date(year, month, day).ok()?;
            let mut candidate = PrimitiveDateTime::new(date, t).assume_offset(now.offset());
            // 若解析出的日期比现在早超过 1 天，说明跨年了
            if candidate < now - time::Duration::days(1) {
                year += 1;
                date = Date::from_calendar_date(year, month, day).ok()?;
                candidate = PrimitiveDateTime::new(date, t).assume_offset(now.offset());
            }
            candidate
        }
        (Some((month, day)), None) => {
            let mut year = now.year();
            let mut date = Date::from_calendar_date(year, month, day).ok()?;
            let mut candidate = PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_offset(now.offset());
            if candidate < now - time::Duration::days(1) {
                year += 1;
                date = Date::from_calendar_date(year, month, day).ok()?;
                candidate = PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_offset(now.offset());
            }
            candidate
        }
        (None, Some(t)) => {
            let mut candidate = PrimitiveDateTime::new(now.date(), t).assume_offset(now.offset());
            // 若今天该时刻已过（超过 1 分钟），则视为明天
            if candidate < now - time::Duration::minutes(1) {
                let next_day = now.date().next_day()?;
                candidate = PrimitiveDateTime::new(next_day, t).assume_offset(now.offset());
            }
            candidate
        }
        (None, None) => return None,
    };

    dt.to_offset(UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .ok()
}

fn parse_relative_duration_secs(s: &str) -> Option<i64> {
    let mut total: i64 = 0;
    let mut num: i64 = 0;
    let mut has_num = false;
    let mut matched = false;
    for ch in s.chars() {
        if let Some(d) = ch.to_digit(10) {
            num = num.saturating_mul(10).saturating_add(d as i64);
            has_num = true;
        } else if has_num {
            let mult = match ch.to_ascii_lowercase() {
                'd' => 86400,
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => {
                    if ch.is_whitespace() {
                        continue;
                    }
                    break;
                }
            };
            total = total.saturating_add(num.saturating_mul(mult));
            num = 0;
            has_num = false;
            matched = true;
        }
    }
    (matched && total > 0).then_some(total)
}

// ============================================================================
// 1. Codex 终端查询（`/status`）
// ============================================================================

#[derive(Debug, Clone)]
pub struct CodexTuiParsed {
    pub five_hour: Option<(f64, Option<String>)>,
    pub seven_day: Option<(f64, Option<String>)>,
    pub credits: Option<Value>,
}

/// 解析 Codex TUI `/status` 面板（基于 Codex 0.177.3 实测抓屏）：
/// ```text
///   5h limit:            [░░░░░░░░░░░░░░░░░░░░] 0% left (resets 12:33 PM)
///   Weekly limit:        [███████████████░░░░░] 73% left (resets 11:47 PM on 24 Dec)
/// ```
pub(crate) fn parse_codex_status_screen(screen: &str, now: OffsetDateTime) -> Option<CodexTuiParsed> {
    let mut five_hour = None;
    let mut seven_day = None;
    let mut credits = None;

    for raw_line in screen.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.starts_with("5h limit") || low.starts_with("5-hour limit") || low.starts_with("5 hour limit") {
            if let Some(used) = extract_used_percent(line) {
                five_hour = Some((used, parse_resets_at(line, now)));
            }
        } else if low.starts_with("weekly limit") || low.starts_with("7d limit") || low.starts_with("7-day limit") {
            if let Some(used) = extract_used_percent(line) {
                seven_day = Some((used, parse_resets_at(line, now)));
            }
        } else if low.starts_with("credits:") {
            let val = line.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
            let vlow = val.to_ascii_lowercase();
            if vlow.contains("unlimited") {
                credits = Some(json!({ "has": true, "unlimited": true, "balance": null }));
            } else if let Some(num) = val
                .split_whitespace()
                .find_map(|tok| tok.trim_matches(|c: char| c == '$' || c == ',').parse::<f64>().ok())
            {
                credits = Some(json!({ "has": true, "unlimited": false, "balance": num }));
            }
        }
    }

    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    Some(CodexTuiParsed { five_hour, seven_day, credits })
}

fn codex_ready(screen: &str) -> bool {
    screen.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with('›') && !t.starts_with("› 1.") && !t.starts_with("› 2.")
    })
}

fn codex_blocker(screen: &str) -> Option<&'static str> {
    let low = screen.to_ascii_lowercase();
    if low.contains("sign in with chatgpt")
        || low.contains("provide your own api key")
        || low.contains("not logged in")
    {
        return Some("logged_out");
    }
    if low.contains("update available") && low.contains("update now") {
        return Some("update");
    }
    if low.contains("trust this directory") || low.contains("do you trust") {
        return Some("trust");
    }
    None
}

fn codex_status_loaded(screen: &str) -> bool {
    let low = screen.to_ascii_lowercase();
    (low.contains("5h limit") || low.contains("weekly limit")) && low.contains('%')
}

/// 从本地 `auth.json` 读取账号信息（不联网）
fn codex_local_account(home: &Path, profile: &crate::codex_profiles::Profile) -> (bool, Value) {
    let auth_path = profile.home(home).join("auth.json");
    let Ok(bytes) = std::fs::read(&auth_path) else {
        return (false, Value::Null);
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return (false, Value::Null);
    };
    let mode = v["auth_mode"].as_str().unwrap_or("");
    if mode == "apikey" || v["OPENAI_API_KEY"].as_str().is_some_and(|s| !s.is_empty()) {
        return (true, json!({ "type": "apiKey", "plan": null, "email": null }));
    }
    let id_token = v["tokens"]["id_token"].as_str();
    let has_tokens = id_token.is_some() || v["tokens"]["access_token"].is_string();
    if !has_tokens {
        return (false, Value::Null);
    }
    let email = crate::codex_profiles::email_for_profile(home, profile);
    (true, json!({ "type": "chatgpt", "plan": Value::Null, "email": email }))
}

/// 把 `CodexTuiParsed` 转成 `codex_chat::limits_view` 同结构（注意：`reset_credits`/`reset_cards` 置空，隐藏一键用重置卡按钮）。
fn codex_limits_json(parsed: &CodexTuiParsed, account: Value, raw_screen: Option<&str>) -> Value {
    let win = |w: &Option<(f64, Option<String>)>, mins: i64| match w {
        Some((used, resets_at)) => json!({ "used": used, "resets_at": resets_at, "minutes": mins }),
        None => Value::Null,
    };
    let mut out = json!({
        "five_hour": win(&parsed.five_hour, 300),
        "seven_day": win(&parsed.seven_day, 10080),
        "plan": account["plan"],
        "credits": parsed.credits,
        "reset_credits": Value::Null,
        "reset_cards": Value::Null,
        "reached": Value::Null,
        "account": account,
        "source": "tui",
        "fetched_at": crate::util::system_ms(),
    });
    if let Some(raw) = raw_screen {
        out["raw_screen"] = json!(raw);
    }
    out
}

/// 把 `CodexTuiParsed` 转成设置页 `codex_official_profile_usage` 同结构。
fn codex_profile_usage_json(parsed: &CodexTuiParsed) -> Value {
    let mut windows = Vec::new();
    if let Some((used, resets_at)) = &parsed.five_hour {
        windows.push(json!({
            "id": "codex:primary",
            "bucket": "",
            "role": "primary",
            "used": used,
            "minutes": 300,
            "resets_at": resets_at,
        }));
    }
    if let Some((used, resets_at)) = &parsed.seven_day {
        windows.push(json!({
            "id": "codex:secondary",
            "bucket": "",
            "role": "secondary",
            "used": used,
            "minutes": 10080,
            "resets_at": resets_at,
        }));
    }
    if windows.is_empty() {
        return json!({ "state": "no_limits" });
    }
    json!({
        "state": "ok",
        "limits": {
            "windows": windows,
            "credits": parsed.credits,
            "source": "tui",
            "fetched_at": crate::util::system_ms(),
        }
    })
}

async fn run_codex_status_tui(shell: &str, home: &Path, profile: &crate::codex_profiles::Profile) -> Result<String, &'static str> {
    let Some(cli) = crate::tools::detect(shell).await.codex else {
        return Err("not_installed");
    };
    let cwd = home.join("run").join("usage-codex");
    let _ = std::fs::create_dir_all(&cwd);
    let args = vec![
        "-c".to_string(),
        "check_for_update_on_startup=false".into(),
        "--no-alt-screen".into(),
    ];
    let (cmd, wrapped_args) = wrap_cli(shell, &cli, args);
    let mut env = vec![("TERM".to_string(), "xterm-256color".to_string())];
    if profile.id != crate::codex_profiles::OFFICIAL {
        env.push(("CODEX_HOME".into(), profile.home(home).display().to_string()));
    }
    let mut tui = Tui::spawn("usage-codex", cmd, wrapped_args, &cwd, env, COLS, ROWS).map_err(|e| {
        tracing::warn!(error = %e, "后台启动 Codex TUI 查用量失败");
        "failed"
    })?;

    let screen = tui
        .wait_for(Duration::from_secs(25), |sc| codex_ready(sc) || codex_blocker(sc).is_some())
        .await
        .ok_or("failed")?;

    match codex_blocker(&screen) {
        Some("logged_out") => return Err("logged_out"),
        Some("update") => {
            tui.send("\x1b");
            tui.wait_for(Duration::from_secs(15), codex_ready).await.ok_or("failed")?;
        }
        Some("trust") => {
            tui.send("\r");
            tui.wait_for(Duration::from_secs(15), codex_ready).await.ok_or("failed")?;
        }
        _ => {}
    }

    // 分步输入 `/status` 再回车，避免与斜杠命令补全弹窗竞态
    tui.send("/status");
    tui.pump(Duration::from_millis(450)).await;
    tui.send("\r");

    let status_screen = tui
        .wait_for(Duration::from_secs(20), |sc| {
            codex_status_loaded(sc) || codex_blocker(sc) == Some("logged_out")
        })
        .await;

    // 正常关闭弹窗并退出
    tui.send("\x1b");
    tui.pump(Duration::from_millis(200)).await;
    tui.send("\x03\x03");
    tui.pump(Duration::from_millis(200)).await;

    let sc = status_screen.ok_or("failed")?;
    if codex_blocker(&sc) == Some("logged_out") {
        return Err("logged_out");
    }
    Ok(sc)
}

/// 对话页用量（Codex 官方账号，TUI 模式）：10 分钟缓存 + 全局单并发串行查
pub async fn codex_limits(shell: &str, home: &Path, profile: &crate::codex_profiles::Profile, force: bool) -> Value {
    let (logged_in, account) = codex_local_account(home, profile);
    if !logged_in {
        return Value::Null;
    }
    if account["type"] == "apiKey" {
        return json!({ "five_hour": null, "seven_day": null, "account": account, "reset_credits": null, "reset_cards": null, "source": "tui" });
    }
    let key = format!("codex:{}", crate::codex_profiles::signature(home, profile));
    if !force {
        if let Some(entry) = codex_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .filter(|e| e.at.elapsed() < CACHE_TTL)
            .cloned()
        {
            return entry.value;
        }
        if !check_and_mark_cooldown(&key, false) {
            return codex_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .map(|e| e.value.clone())
                .unwrap_or(Value::Null);
        }
    } else {
        check_and_mark_cooldown(&key, true);
    }

    let _gate = global_gate().lock().await;
    match run_codex_status_tui(shell, home, profile).await {
        Ok(screen) => match parse_codex_status_screen(&screen, local_now()) {
            Some(parsed) => {
                let v = codex_limits_json(&parsed, account, None);
                codex_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, CacheEntry { at: Instant::now(), value: v.clone() });
                v
            }
            None => {
                tracing::warn!("Codex TUI /status 屏幕未能解析出限额，降级返回原屏文本");
                json!({
                    "five_hour": null,
                    "seven_day": null,
                    "reset_credits": null,
                    "reset_cards": null,
                    "account": account,
                    "source": "tui",
                    "parse_failed": true,
                    "raw_screen": screen,
                    "fetched_at": crate::util::system_ms(),
                })
            }
        },
        Err(_) => codex_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map(|e| e.value.clone())
            .unwrap_or(Value::Null),
    }
}

/// 设置页查 Codex 官方账号用量（TUI 模式）
pub async fn codex_profile_usage(shell: &str, home: &Path, profile: &crate::codex_profiles::Profile) -> Value {
    let (logged_in, account) = codex_local_account(home, profile);
    if !logged_in {
        return json!({ "state": "logged_out" });
    }
    if account["type"] == "apiKey" {
        return json!({ "state": "api_key" });
    }
    let key = format!("codex:{}", crate::codex_profiles::signature(home, profile));
    check_and_mark_cooldown(&key, true);

    let _gate = global_gate().lock().await;
    match run_codex_status_tui(shell, home, profile).await {
        Ok(screen) => match parse_codex_status_screen(&screen, local_now()) {
            Some(parsed) => {
                let limits_v = codex_limits_json(&parsed, account, None);
                codex_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, CacheEntry { at: Instant::now(), value: limits_v });
                codex_profile_usage_json(&parsed)
            }
            None => json!({ "state": "failed", "raw_screen": screen }),
        },
        Err("logged_out") => json!({ "state": "logged_out" }),
        Err(_) => json!({ "state": "failed" }),
    }
}

// ============================================================================
// 2. Claude Code 终端查询（`/usage`）
// ============================================================================

#[derive(Debug, Clone)]
pub struct ClaudeTuiParsed {
    pub five_hour: (Value, Value),
    pub seven_day: (Value, Value),
    pub extra: Value,
}

fn claude_is_rule(l: &str) -> bool {
    let t = l.trim();
    t.chars().count() >= 20 && t.chars().all(|c| c == '─')
}

fn claude_ready(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    lines.iter().enumerate().any(|(i, l)| {
        l.trim_start().starts_with('❯')
            && i > 0
            && claude_is_rule(lines[i - 1])
            && lines.get(i + 1).is_some_and(|n| claude_is_rule(n))
    })
}

fn claude_blocker(screen: &str) -> Option<&'static str> {
    let low = screen.to_ascii_lowercase();
    if low.contains("select login method") || (low.contains("/login") && low.contains("not logged in")) {
        return Some("logged_out");
    }
    if low.contains("trust this folder") || low.contains("i trust this folder") {
        return Some("trust");
    }
    None
}

fn claude_usage_loaded(screen: &str) -> bool {
    let low = screen.to_ascii_lowercase();
    (low.contains("current session") || low.contains("current week") || low.contains("extra usage"))
        && (low.contains('%') || low.contains("not enabled") || low.contains("failed to load"))
}

/// 解析 Claude Code 交互式 TUI `/usage` 面板（作为 `.claude.json` 无法回写时的兜底解析器）
pub(crate) fn parse_claude_usage_screen(screen: &str, now: OffsetDateTime) -> Option<ClaudeTuiParsed> {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let mut five_hour = (Value::Null, Value::Null);
    let mut seven_day = (Value::Null, Value::Null);
    let mut extra = Value::Null;

    let mut section = "";
    for line in &lines {
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.starts_with("current session") {
            section = "five";
            if let Some(u) = extract_used_percent(line) {
                five_hour.0 = json!(u);
            }
            if let Some(r) = parse_resets_at(line, now) {
                five_hour.1 = json!(r);
            }
            continue;
        }
        if low.starts_with("current week") && !low.contains("sonnet") && !low.contains("opus") {
            section = "seven";
            if let Some(u) = extract_used_percent(line) {
                seven_day.0 = json!(u);
            }
            if let Some(r) = parse_resets_at(line, now) {
                seven_day.1 = json!(r);
            }
            continue;
        }
        if low.starts_with("current week") {
            // 模型专属周限额（如 Current week (Sonnet only)），不覆盖总周限额
            section = "other";
            continue;
        }
        if low.starts_with("extra usage") {
            section = "extra";
            if low.contains("not enabled") {
                extra = json!({ "is_enabled": false });
            }
            continue;
        }
        match section {
            "five" => {
                if five_hour.0.is_null() {
                    if let Some(u) = extract_used_percent(line) {
                        five_hour.0 = json!(u);
                    }
                }
                if five_hour.1.is_null() {
                    if let Some(r) = parse_resets_at(line, now) {
                        five_hour.1 = json!(r);
                    }
                }
            }
            "seven" => {
                if seven_day.0.is_null() {
                    if let Some(u) = extract_used_percent(line) {
                        seven_day.0 = json!(u);
                    }
                }
                if seven_day.1.is_null() {
                    if let Some(r) = parse_resets_at(line, now) {
                        seven_day.1 = json!(r);
                    }
                }
            }
            "extra" => {
                if extra.is_null() && low.contains("not enabled") {
                    extra = json!({ "is_enabled": false });
                } else if let Some(u) = extract_used_percent(line) {
                    if extra.is_null() {
                        extra = json!({ "is_enabled": true, "utilization": u });
                    }
                }
            }
            _ => {}
        }
    }

    (five_hour.0.is_number() || seven_day.0.is_number()).then_some(ClaudeTuiParsed {
        five_hour,
        seven_day,
        extra,
    })
}

fn read_claude_cached_fetched_at(state_file: &Path) -> i64 {
    std::fs::read(state_file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["cachedUsageUtilization"]["fetchedAtMs"].as_i64())
        .unwrap_or(0)
}

/// 在后台真实 PTY 中启动 Claude Code 并敲 `/usage`。
/// 优先采信 `.claude.json` 刚被 Claude Code 自己刷新的精确 JSON；若 `.claude.json` 未更新则以屏幕解析结果兜底。
pub async fn refresh_claude_limits(
    shell: &str,
    home: &Path,
    profile: &crate::claude_profiles::Profile,
    force: bool,
) -> Result<bool, &'static str> {
    let (config_dir, state_file) = crate::claude_profiles::config_paths(home, profile);
    let key = format!("claude:{}", config_dir.display());
    if !check_and_mark_cooldown(&key, force) {
        return Ok(true);
    }

    let _gate = global_gate().lock().await;
    let Some(cli) = crate::agents::claude_cli(shell).await else {
        return Err("not_installed");
    };
    let cwd = home.join("run").join("usage-claude");
    let _ = std::fs::create_dir_all(&cwd);
    let _ = crate::claude_profiles::skip_first_run(home, profile, &cwd);

    let before_ms = read_claude_cached_fetched_at(&state_file);
    let session_id = crate::chat::claude_sdk::uuid_v4();
    let claude_args = vec!["--strict-mcp-config".to_string(), "--session-id".into(), session_id.clone()];
    let (cmd, args) = wrap_cli(shell, &cli, claude_args);

    let mut env = vec![("DISABLE_AUTOUPDATER".to_string(), "1".to_string())];
    if profile.id != crate::claude_profiles::OFFICIAL {
        env.push((
            "CLAUDE_CONFIG_DIR".into(),
            crate::claude_profiles::account_dir(home, &profile.id).display().to_string(),
        ));
    }

    let mut tui = Tui::spawn("usage-claude", cmd, args, &cwd, env, COLS, ROWS).map_err(|e| {
        tracing::warn!(error = %e, "后台启动 Claude Code TUI 查用量失败");
        "failed"
    })?;

    let ready_screen = tui
        .wait_for(Duration::from_secs(35), |sc| claude_ready(sc) || claude_blocker(sc).is_some())
        .await;

    let res = match ready_screen {
        None => Err("failed"),
        Some(sc) => match claude_blocker(&sc) {
            Some("logged_out") => Err("logged_out"),
            Some("trust") => {
                tui.send("\x1b[B\r");
                if tui.wait_for(Duration::from_secs(20), claude_ready).await.is_none() {
                    Err("failed")
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        },
    };

    let usage_screen = if res.is_ok() {
        tui.send("/usage");
        tui.pump(Duration::from_millis(400)).await;
        tui.send("\r");
        let got = tui
            .wait_for(Duration::from_secs(25), |sc| {
                claude_usage_loaded(sc) || claude_blocker(sc) == Some("logged_out")
            })
            .await;
        tui.send("\x1b");
        tui.pump(Duration::from_millis(200)).await;
        got
    } else {
        None
    };

    // 先终止 PTY，再清理空会话 transcript
    tui.pty.terminate();
    if let Some(p) = crate::chat::claude_sdk::find_transcript(std::slice::from_ref(&config_dir), &session_id) {
        let _ = std::fs::remove_file(p);
    }

    if let Err(e) = res {
        return Err(e);
    }
    let Some(screen) = usage_screen else {
        return Err("failed");
    };
    if claude_blocker(&screen) == Some("logged_out") {
        return Err("logged_out");
    }

    // 优先检查 Claude Code 是否已回写 `.claude.json`（含精确 RFC3339 时间戳与完整 extra_usage）
    if read_claude_cached_fetched_at(&state_file) > before_ms {
        return Ok(true);
    }

    // 兜底：从屏幕解析并写入 models::REPORTED 缓存
    if let Some(parsed) = parse_claude_usage_screen(&screen, local_now()) {
        crate::chat::models::record_reported_limits(&config_dir, parsed.five_hour, parsed.seven_day, parsed.extra);
        return Ok(true);
    }

    Ok(false)
}

/// 设置页查 Claude 官方账号用量（TUI 模式）
pub async fn claude_profile_usage(shell: &str, home: &Path, p: &crate::claude_profiles::Profile) -> Value {
    let (config_dir, state_file) = crate::claude_profiles::config_paths(home, p);
    let cwd = home.join("run").join("usage-claude");
    let got = refresh_claude_limits(shell, home, p, true).await;
    let st = crate::claude_profiles::status(shell, home, p).await;
    let state = if st["logged_in"] == false || got == Err("logged_out") {
        "logged_out"
    } else {
        match got {
            Ok(true) => "ok",
            Ok(false) => "no_limits",
            Err(_) => "failed",
        }
    };
    let limits = if state == "ok" {
        let ctx = crate::chat::models::Ctx { config_dir, state_file, workdir: &cwd, env: Default::default() };
        tokio::task::block_in_place(|| crate::chat::models::limits(&ctx))
    } else {
        Value::Null
    };
    json!({ "state": state, "limits": limits, "status": st, "source": "tui" })
}

// ============================================================================
// 3. AGY 终端查询（`/usage`）
// ============================================================================

fn agy_is_rule(l: &str) -> bool {
    let t = l.trim();
    t.chars().count() >= 20 && t.chars().all(|c| c == '─')
}

fn agy_ready(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    lines.iter().enumerate().any(|(i, l)| {
        l.starts_with('>')
            && i > 0
            && agy_is_rule(lines[i - 1])
            && lines.get(i + 1).is_some_and(|n| agy_is_rule(n))
    })
}

fn agy_blocker(screen: &str) -> Option<&'static str> {
    let low = screen.to_ascii_lowercase();
    if low.contains("do you trust the contents of this project") || low.contains("yes, i trust this folder") {
        return Some("trust");
    }
    if low.contains("log in with google")
        || low.contains("sign in with google")
        || low.contains("authentication required")
    {
        return Some("logged_out");
    }
    None
}

fn agy_usage_loaded(screen: &str) -> bool {
    let low = screen.to_ascii_lowercase();
    (low.contains("gemini") || low.contains("claude and gpt"))
        && (low.contains('%') && (low.contains("weekly") || low.contains("5h") || low.contains("5-hour")))
}

/// 解析 AGY 交互式 TUI `/usage` 面板的分组额度，归一化为 `agy_profiles::parse_usage_command` 同结构。
pub(crate) fn parse_agy_usage_screen(screen: &str, now: OffsetDateTime) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    let mut current_group = String::new();

    for raw in screen.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.starts_with("gemini") && !low.contains('%') {
            current_group = "Gemini".into();
            continue;
        }
        if low.starts_with("claude and gpt") && !low.contains('%') {
            current_group = "Claude and GPT".into();
            continue;
        }
        if current_group.is_empty() {
            continue;
        }
        let window = if low.contains("weekly") || low.contains("7-day") || low.contains("7d") {
            "weekly"
        } else if low.contains("5h") || low.contains("5-hour") || low.contains("5 hour") {
            "5h"
        } else {
            continue;
        };
        let Some(used) = extract_used_percent(line) else {
            continue;
        };
        let remaining = pct_round(100.0 - used);
        let resets_at = parse_resets_at(line, now);
        let label = if window == "weekly" { "Weekly" } else { "5h" };
        out.push(json!({
            "id": format!("{}:{window}", current_group.to_ascii_lowercase().replace(' ', "_")),
            "group": current_group,
            "window": window,
            "name": format!("{current_group} · {label}"),
            "used": used,
            "remaining": remaining,
            "resets_at": resets_at,
        }));
    }

    (!out.is_empty()).then_some(out)
}

/// 在后台真实 PTY 中启动 AGY 并敲 `/usage`
pub(crate) async fn fetch_agy_quota(home: &Path, shell: &str, id: &str, force: bool) -> crate::agy_profiles::QuotaFetch {
    use crate::agy_profiles::{agy_cli, is_logged_in, prepare_fake_home, QuotaFetch, OFFICIAL};

    if !is_logged_in(home, id) {
        return QuotaFetch::LoggedOut;
    }
    let key = format!("agy:{id}");
    if !check_and_mark_cooldown(&key, force) {
        return QuotaFetch::Failed("cooldown".into());
    }

    let _gate = global_gate().lock().await;
    let Some(cli) = agy_cli(shell).await else {
        return QuotaFetch::Failed("not_installed".into());
    };
    let cwd = home.join("run").join("usage-agy");
    let _ = std::fs::create_dir_all(&cwd);
    let (cmd, args) = wrap_cli(shell, &cli, vec![]);
    let mut env = vec![("TERM".to_string(), "xterm-256color".to_string())];
    if id != OFFICIAL {
        match prepare_fake_home(home, id) {
            Ok(fh) => {
                env.push(("HOME".into(), fh.display().to_string()));
                env.push(("USERPROFILE".into(), fh.display().to_string()));
            }
            Err(e) => return QuotaFetch::Failed(format!("home: {e}")),
        }
    }

    let mut tui = match Tui::spawn("usage-agy", cmd, args, &cwd, env, COLS, ROWS) {
        Ok(t) => t,
        Err(e) => return QuotaFetch::Failed(e.to_string()),
    };

    let Some(screen) = tui
        .wait_for(Duration::from_secs(30), |sc| agy_ready(sc) || agy_blocker(sc).is_some())
        .await
    else {
        return QuotaFetch::Failed("timeout".into());
    };

    match agy_blocker(&screen) {
        Some("logged_out") => return QuotaFetch::LoggedOut,
        Some("trust") => {
            tui.send("\r");
            if tui.wait_for(Duration::from_secs(15), agy_ready).await.is_none() {
                return QuotaFetch::Failed("trust_timeout".into());
            }
        }
        _ => {}
    }

    tui.send("/usage");
    tui.pump(Duration::from_millis(400)).await;
    tui.send("\r");

    let got = tui
        .wait_for(Duration::from_secs(25), |sc| {
            agy_usage_loaded(sc) || agy_blocker(sc) == Some("logged_out")
        })
        .await;

    tui.send("\x1b");
    tui.pump(Duration::from_millis(200)).await;
    tui.send("\x03\x03");
    tui.pump(Duration::from_millis(200)).await;

    let Some(usage_screen) = got else {
        return QuotaFetch::Failed("usage_timeout".into());
    };
    if agy_blocker(&usage_screen) == Some("logged_out") {
        return QuotaFetch::LoggedOut;
    }

    match parse_agy_usage_screen(&usage_screen, local_now()) {
        Some(buckets) => QuotaFetch::Ok(buckets),
        None => QuotaFetch::Failed("parse_failed".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn parses_real_codex_0177_status_screen() {
        // 实测 Codex 0.177.3 `/status` 抓屏
        let screen = r#"
   >_ Session status                                                  v0.177.3
   Overview   Configuration   Session
   Model:               GPT-6.1-Sol (reasoning medium, summaries auto)
   5h limit:            [░░░░░░░░░░░░░░░░░░░░] 0% left (resets 12:33 PM)
   Weekly limit:        [███████████████░░░░░] 73% left (resets 11:47 PM on 24 Dec)
   ←/→ tabs · ↑/↓/j/k select · c copy all · u usage settings · esc close
"#;
        let now = datetime!(2026-12-19 01:15:00 +08:00);
        let parsed = parse_codex_status_screen(screen, now).expect("parsed");
        let (five_used, five_reset) = parsed.five_hour.as_ref().expect("5h");
        assert_eq!(*five_used, 100.0);
        assert_eq!(five_reset.as_deref(), Some("2026-12-19T04:33:00Z"));

        let (week_used, week_reset) = parsed.seven_day.as_ref().expect("weekly");
        assert_eq!(*week_used, 27.0);
        assert_eq!(week_reset.as_deref(), Some("2026-12-24T15:47:00Z"));

        let v = codex_limits_json(&parsed, json!({ "type": "chatgpt", "email": "a@b.c" }), None);
        assert_eq!(v["five_hour"]["used"], 100.0);
        assert_eq!(v["seven_day"]["used"], 27.0);
        assert!(v["reset_credits"].is_null(), "TUI 模式下隐藏重置卡");
        assert!(v["reset_cards"].is_null());
    }

    #[test]
    fn parses_claude_usage_screen_fallback() {
        let screen = r#"
  Settings:  Status   Config   Usage (tab to cycle)

  Current session
  ████████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  16% used
  Resets 3pm (Asia/Shanghai)

  Current week (all models)
  ████████████████████████████░░░░░░░░░░░░░░░░░░░░░░  56% used
  Resets Dec 24 at 10am (Asia/Shanghai)

  Current week (Sonnet only)
  ████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  8% used

  Extra usage
  Extra usage not enabled • /extra-usage to enable
"#;
        let now = datetime!(2026-12-19 01:15:00 +08:00);
        let parsed = parse_claude_usage_screen(screen, now).expect("parsed");
        assert_eq!(parsed.five_hour.0, json!(16.0));
        assert_eq!(parsed.five_hour.1, json!("2026-12-19T07:00:00Z"));
        assert_eq!(parsed.seven_day.0, json!(56.0));
        assert_eq!(parsed.seven_day.1, json!("2026-12-24T02:00:00Z"));
        assert_eq!(parsed.extra["is_enabled"], json!(false));
    }

    #[test]
    fn parses_agy_usage_screen_groups() {
        let screen = r#"
  Usage

  Gemini Models
    5h      [██████████████░░░░░░] 70% remaining (resets in 2h 30m)
    Weekly  [██████████████████░░] 90% remaining (resets Dec 25 at 00:00)

  Claude and GPT models
    5h      [████░░░░░░░░░░░░░░░░] 20% left (resets in 45m)
    Weekly  [██████████░░░░░░░░░░] 50% left
"#;
        let now = datetime!(2026-12-19 01:00:00 +00:00);
        let buckets = parse_agy_usage_screen(screen, now).expect("buckets");
        assert_eq!(buckets.len(), 4);
        assert_eq!(buckets[0]["group"], "Gemini");
        assert_eq!(buckets[0]["window"], "5h");
        assert_eq!(buckets[0]["used"], 30.0);
        assert_eq!(buckets[0]["remaining"], 70.0);
        assert_eq!(buckets[0]["resets_at"], "2026-12-19T03:30:00Z");
        assert_eq!(buckets[2]["group"], "Claude and GPT");
        assert_eq!(buckets[2]["used"], 80.0);
    }

    #[test]
    fn unparseable_screen_returns_none_without_fabricating() {
        let now = datetime!(2026-12-19 01:15:00 +08:00);
        assert!(parse_codex_status_screen("Session status\nLoading...", now).is_none());
        assert!(parse_claude_usage_screen("Loading usage...", now).is_none());
        assert!(parse_agy_usage_screen("Usage\nLoading...", now).is_none());
    }
}

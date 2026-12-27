//! 用量统计：定时扫 Claude Code、Codex 和 Antigravity（agy）的会话记录，按小时、助手、模型累计 token，按 models.dev 的
//! API 价格（[`crate::pricing`]）估算费用。订阅用户看到的是“按 API 价格折算”的数，界面上写明。
//!
//! - **Claude Code**：`<配置目录>/projects/**/*.jsonl`（另外登录的官方账号的 `projects/` 链到同一处），
//!   `assistant` 记录的 `message.usage`。同一条回复会写好几行（每个内容块一行），按 `message.id` + `requestId` 只算一次。
//! - **Codex**：`$CODEX_HOME/sessions/**/rollout-*.jsonl` 和 `archived_sessions/`（旧的会被 Codex 压成 `.jsonl.zst`，也读）。`token_count` 事件的 `last_token_usage`
//!   是一次请求的用量；`total_token_usage` 没变的是重复发的，不算。模型取前面最近的 `turn_context`，
//!   走的哪家取开头 `session_meta` 的 `model_provider`（看看的第三方接口是 `looklook-<配置 ID>`，见 codex_profiles.rs）。
//! - **agy**：`~/.gemini/antigravity-cli/brain/<对话>/.system_generated/logs/transcript.jsonl`，每次请求一行
//!   `PLANNER_RESPONSE`，带 `model`、`input_tokens`（不含缓存）、`cache_read_tokens`、`output_tokens`。模型名后面带着思考强度
//!   （`gemini-4-neon-high`），去掉后按 models.dev 里 Google 的价格算。标题、目录、子代理属于哪个对话从 `conversation_summaries.db` 查。
//! - 接着以前的对话、分叉出来的对话会把以前的记录抄进新文件：每条用量记一个指纹，别的文件算过的不再算。
//! - 只重新读变过（长度或修改时间变了）的文件。删掉的会话记录（Claude Code 默认 30 天清理）统计照样留着。
//! - 每个文件另外记下工作目录（`cwd`）和标题（Claude Code 的 `custom-title` > `ai-title`；Codex 的在 `session_index.jsonl`），
//!   用来按项目、按会话统计。
//! - 结果存在 `<数据目录>/usage/stats.json`，只在本机，不上传。

mod changes;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SCAN_EVERY: Duration = Duration::from_secs(10 * 60);
const VERSION: u32 = 1;
/// 每个文件解析的版本：旧版本解析的文件还在时重读一遍；删掉的就留着旧的。
/// 2：记工作目录、标题；3：长提示词、快速模式、联网搜索、顾问（advisor）的用量分开记
/// 4：按请求发生时的账号分组，不将切换前的用量归给最后的账号。
/// 5：Codex 输入不重复计入缓存写；6：所有助手保留 UTC 小时内的分钟。
// 7：一次重读合并新版时间桶、Claude 计时、AGY 去重和 Codex 状态过滤。
// 8：保留有计时的完整回合数。
// 9：Codex 计时回合扣除工具执行耗时并记录请求数。
// 10：为合并报表保留每次计量的匿名标识和分项，旧缓存无法重扫时仍按原桶保留。
const PARSE_V: u32 = 10;


/// 长提示词按提示词大小分几档（千 token）：价格表里长提示词那一档的门槛（Haiku 5.5 是 10 万，models.dev 多是 20 万、GPT 是 27.2 万）
const PROMPT_TIERS: [u32; 3] = [100, 200, 272];
/// 会话表最多列多少个
const TOP_SESSIONS: usize = 50;

/// 一个小时里一个模型的用量
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Row {
    // 只保留计量字段。分叉、同步、部分重叠的分钟桶必须能逐请求消重。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    events: Vec<MeterEvent>,
    /// 只统计有计时的完整回合。分子和分母分别累加，避免短回合放大均速。
    #[serde(default, skip_serializing_if = "is_zero64")]
    timed_output: u64,
    #[serde(default, skip_serializing_if = "is_zero64")]
    elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero64")]
    timed_turns: u64,
    /// 可可靠扣除工具执行耗时的回合子集：产出、去工具耗时、工具耗时、回合数、请求数。
    #[serde(default, skip_serializing_if = "is_zero64")]
    model_output: u64,
    #[serde(default, skip_serializing_if = "is_zero64")]
    model_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero64")]
    tool_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero64")]
    model_turns: u64,
    #[serde(default, skip_serializing_if = "is_zero64")]
    model_requests: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// 第几个小时（Unix 秒 / 3600，UTC）
    h: i64,
    /// None means an old, whole UTC hour. Never invent a minute for deleted logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    minute: Option<u8>,
    m: String,
    /// 不含缓存的输入
    #[serde(default)]
    i: u64,
    #[serde(default)]
    o: u64,
    /// 读缓存
    #[serde(default)]
    cr: u64,
    /// 写缓存（5 分钟）
    #[serde(default)]
    cw: u64,
    /// 写缓存（1 小时，价格是输入的两倍）
    #[serde(default)]
    c1: u64,
    /// 请求数
    #[serde(default)]
    n: u64,
    /// 这些请求的提示词（输入 + 读写缓存）至少多少千 token（[`PROMPT_TIERS`] 里的一档，0 是不到最小那档）：长提示词另算价钱
    #[serde(default, skip_serializing_if = "is_zero")]
    x: u32,
    /// 快速模式（Claude Code `usage.speed == "fast"`）：价钱是平时的几倍（[`fast_rate`]）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    f: bool,
    /// 联网搜索次数（按次收费）
    #[serde(default, skip_serializing_if = "is_zero64")]
    w: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct MeterEvent(String, u64, u64, u64, u64, u64, u64);

/// 与本机缓存键不同，跨设备标识不依赖机器字长和 Rust 默认哈希实现。
fn meter_id(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for part in parts {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    format!("{:x}", h.finalize())[..32].to_string()
}

impl Row {
    fn utc_minute(&self) -> i64 {
        self.h * 60 + i64::from(self.minute.unwrap_or(0))
    }

    /// First and last possible *local* hour, using the offset at the time of the record.
    /// Old records span the UTC hour; their historical attribution stays at the start.
    fn local_hours(&self, offset: i64) -> (i64, i64) {
        let minute = self.utc_minute() + offset;
        let first = minute.div_euclid(60);
        (first, if self.minute.is_some() { first } else { (minute + 59).div_euclid(60) })
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_zero64(n: &u64) -> bool {
    *n == 0
}

/// 提示词 token 数 → 档（[`Row::x`]）
fn prompt_tier(prompt: u64) -> u32 {
    PROMPT_TIERS.iter().rev().copied().find(|&t| prompt >= u64::from(t) * 1000).unwrap_or(0)
}

/// 快速模式是平时价钱的几倍：同 Claude Code（2.1.321）自己算钱的表——Opus 4.6 / 4.7 是 6 倍，
/// 之后的 Opus 4.8、5、5.5 和 Fable / Mythos 5.2 是 2 倍；别的模型没有快速模式的价，按平时算
fn fast_rate(model: &str) -> f64 {
    let m = model.trim().to_ascii_lowercase();
    let m = m.split('[').next().unwrap_or(&m);
    match m {
        _ if m.starts_with("claude-opus-4-6") || m.starts_with("claude-opus-4-7") => 6.0,
        _ if ["claude-opus-4-8", "claude-opus-5", "claude-fable-5-2", "claude-mythos-5-2"].iter().any(|p| m.starts_with(p)) => 2.0,
        _ => 1.0,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FileState {
    len: u64,
    mtime: i64,
    #[serde(default)]
    timed_until: i64,
    agent: String,
    /// Codex 的 `model_provider`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    rows: Vec<Row>,
    /// 这个文件算过的用量的指纹
    ids: Vec<u64>,
    /// 解析的版本（[`PARSE_V`]）
    #[serde(default)]
    v: u32,
    /// 工作目录
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    /// 会话标题（Claude Code 写在记录里的）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    /// Codex 的会话号（`session_meta` 的 `id`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sid: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    version: u32,
    #[serde(default)]
    scanned_at: String,
    files: BTreeMap<String, FileState>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// 同时只扫一遍
static SCANNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn state_file(home: &Path) -> PathBuf {
    home.join("usage").join("stats.json")
}

fn fingerprint(parts: &[&str]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

fn minute_of(ts: &str) -> Option<i64> {
    time::OffsetDateTime::parse(ts, &time::format_description::well_known::Rfc3339).ok().map(|t| t.unix_timestamp().div_euclid(60))
}

type Bucket = (i64, String, u32, bool, Option<String>);

#[derive(Default)]
struct Parsed {
    provider: Option<String>,
    cwd: Option<String>,
    title: Option<String>,
    sid: Option<String>,
    rows: HashMap<Bucket, Row>,
    ids: Vec<u64>,
}

impl Parsed {
    fn add(&mut self, minute: i64, model: &str, r: Row, event: String) -> Bucket {
        let x = prompt_tier(r.i + r.cr + r.cw + r.c1);
        let key = (minute, model.to_string(), x, r.f, r.account.clone());
        let e = self.rows.entry(key.clone()).or_insert_with(|| Row { account: r.account, h: minute.div_euclid(60), minute: Some(minute.rem_euclid(60) as u8), m: model.to_string(), x, f: r.f, ..Default::default() });
        e.events.push(MeterEvent(event, r.i, r.o, r.cr, r.cw, r.c1, r.w));
        e.i += r.i;
        e.o += r.o;
        e.cr += r.cr;
        e.cw += r.cw;
        e.c1 += r.c1;
        e.w += r.w;
        e.n += 1;
        key
    }

    // 多次工具调用仍是一轮。跨模型、跨账号、跨小时而无法拆分耗时的回合只计用量。
    fn time_turn(&mut self, requests: &[(Bucket, u64)], ms: u64) {
        self.time_turn_detailed(requests, ms, None);
    }

    /// `tool_ms` 为 `Some(t)` 时表示这一轮的工具区间已可靠配对并合并，可另记去工具速度。
    fn time_turn_detailed(&mut self, requests: &[(Bucket, u64)], ms: u64, tool_ms: Option<u64>) {
        // A completed turn is one timing sample, assigned to its last usage minute.
        // Crossing minutes does not make a previously measurable UTC-hour turn untimed.
        let Some((key, _)) = requests.iter().max_by_key(|(k, _)| k.0) else { return };
        if ms == 0 || requests.iter().any(|(k, _)| k.0.div_euclid(60) != key.0.div_euclid(60) || k.1 != key.1 || k.4 != key.4) {
            return;
        }
        let output = requests.iter().map(|(_, n)| n).sum::<u64>();
        if output > 0 {
            let row = self.rows.get_mut(key).unwrap();
            row.timed_output += output;
            row.elapsed_ms += ms;
            row.timed_turns += 1;
            if let Some(tool) = tool_ms {
                if let Some(model_ms) = ms.checked_sub(tool).filter(|&m| m > 0) {
                    row.model_output += output;
                    row.model_ms += model_ms;
                    row.tool_ms += tool;
                    row.model_turns += 1;
                    row.model_requests += requests.len() as u64;
                }
            }
        }
    }
}

fn n(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or(0)
}

/// 原生回合结束记录必须提供结束时间；无时间的记录不能把前面所有回复
/// 当成同一个回合。用消息行位置进一步约束，避免混入前一个用户请求。
#[derive(Clone, Copy)]
struct ClaudeTurn {
    start: i64,
    end: i64,
    first_line: usize,
    end_line: usize,
}

fn claude_user_boundary(v: &Value) -> bool {
    if v["type"] != "user" || v["isMeta"] == true || v["isSidechain"] == true || v["isCompactSummary"] == true {
        return false;
    }
    let content = &v["message"]["content"];
    if let Some(s) = content.as_str() {
        return !s.trim().is_empty();
    }
    content.as_array().is_some_and(|items| {
        items.iter().any(|item| matches!(item["type"].as_str(), Some("text" | "image" | "document")))
            && !items.iter().any(|item| item["type"] == "tool_result")
    })
}

/// 只保留无歧义的区间。重叠组内没有可靠的划分方式，整组不计时；
// 记录原生覆盖（包括不计时的重叠组），防止备用计时重复覆盖原生区间。
fn claude_non_overlapping(mut turns: Vec<ClaudeTurn>) -> (Vec<ClaudeTurn>, Vec<(i64, i64)>) {
    turns.sort_unstable_by_key(|t| (t.start, t.end, t.end_line, t.first_line));
    // 重复的完成通知等同一次；用第一条结束行限制能匹配的回复。
    turns.dedup_by_key(|t| (t.start, t.end));
    let (mut unambiguous, mut coverage) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < turns.len() {
        let first = turns[i];
        let mut end = first.end;
        let mut j = i + 1;
        while j < turns.len() && turns[j].start < end {
            end = end.max(turns[j].end);
            j += 1;
        }
        coverage.push((first.start, end));
        if j == i + 1 {
            unambiguous.push(first);
        }
        i = j;
    }
    (unambiguous, coverage)
}

struct ClaudeReply {
    event: String,
    at: i64,
    model: String,
    usage: Value,
    line: usize,
    boundary: usize,
    crossed_boundary: bool,
}

/// Claude Code 的会话记录。`seen` 是别的文件算过的指纹
fn parse_claude(text: &str, seen: &HashSet<u64>, owners: &Owners, conv: &str, primary_log: bool) -> Parsed {
    // 同一条回复的几行：留输出最多的那行（流式写入时前面的行可能还不全）
    let mut best: HashMap<u64, ClaudeReply> = HashMap::new();
    let mut native = Vec::new();
    let mut boundary = 0;
    let (mut cwd, mut custom, mut ai) = (None, None, None);
    for (i, line) in text.lines().enumerate() {
        // 0 表示未见到人类请求边界。
        let line_no = i + 1;
        if line.contains("\"turn_duration\"") || line.contains("\"user\"") {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if v["type"] == "system" && v["subtype"] == "turn_duration" {
                    if let Some((end, duration)) = v["timestamp"].as_str().and_then(crate::util::parse_time_ms)
                        .zip(v["durationMs"].as_i64().filter(|&ms| ms > 0))
                    {
                        if let Some(start) = end.checked_sub(duration).filter(|&start| start > 0) {
                            native.push(ClaudeTurn { start, end, first_line: boundary, end_line: line_no });
                        }
                    }
                    continue;
                }
                if claude_user_boundary(&v) {
                    boundary = line_no;
                    continue;
                }
            }
        }
        // 标题：`/rename` 起的优先，同一种以最后一行为准
        if line.contains("\"custom-title\"") || line.contains("\"ai-title\"") {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                match v["type"].as_str() {
                    Some("custom-title") => custom = v["customTitle"].as_str().map(String::from).or(custom),
                    Some("ai-title") => ai = v["aiTitle"].as_str().map(String::from).or(ai),
                    _ => {}
                }
            }
            continue;
        }
        if !(line.contains("\"usage\"") && line.contains("\"assistant\"")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if cwd.is_none() {
            cwd = v["cwd"].as_str().filter(|s| !s.is_empty()).map(String::from);
        }
        if v["type"] != "assistant" {
            continue;
        }
        let m = &v["message"];
        let (Some(model), Some(at)) = (m["model"].as_str(), v["timestamp"].as_str().and_then(crate::util::parse_time_ms)) else { continue };
        if model.starts_with('<') || !m["usage"].is_object() {
            continue;
        }
        let id = match m["id"].as_str() {
            Some(id) => fingerprint(&[id, v["requestId"].as_str().unwrap_or("")]),
            None => fingerprint(&[line]),
        };
        if seen.contains(&id) {
            continue;
        }
        let u = &m["usage"];
        let event = match m["id"].as_str().filter(|id| !id.is_empty()) {
            Some(message) => meter_id(&["claude", message, v["requestId"].as_str().unwrap_or("")]),
            None => meter_id(&["claude-line", line]),
        };
        let entry = ClaudeReply { event, at, model: model.to_string(), usage: u.clone(), line: line_no, boundary, crossed_boundary: false };
        if let Some(old) = best.get_mut(&id) {
            // 迟到的流式更新可以补足 token，但不能借下一轮的时间计算速度。
            old.crossed_boundary |= old.boundary != boundary;
            if n(u, "output_tokens") >= n(&old.usage, "output_tokens") {
                *old = ClaudeReply { crossed_boundary: old.crossed_boundary, ..entry };
            }
        } else {
            best.insert(id, entry);
        }
    }
    let (mut turns, native_coverage) = claude_non_overlapping(native);
    // 备用时间只填补没有原生证据的回合，不能和原生窗口共用一段时间。
    let fallback = owners.turns.get(&format!("claude:{conv}")).filter(|_| primary_log).into_iter().flatten().filter_map(|&(start, end)| {
        let idx = native_coverage.partition_point(|&(_, native_end)| native_end <= start);
        let overlaps = native_coverage.get(idx).is_some_and(|&(native_start, _)| native_start < end);
        (start > 0 && start < end && !overlaps).then_some(ClaudeTurn { start, end, first_line: 0, end_line: usize::MAX })
    }).collect();
    turns.extend(claude_non_overlapping(fallback).0);
    turns.sort_unstable_by_key(|t| t.end);
    let mut out = Parsed { cwd, title: custom.or(ai).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()), ..Default::default() };
    let row = |u: &Value| {
        let c1 = n(&u["cache_creation"], "ephemeral_1h_input_tokens");
        let cw = n(u, "cache_creation_input_tokens").saturating_sub(c1);
        Row { i: n(u, "input_tokens"), o: n(u, "output_tokens"), cr: n(u, "cache_read_input_tokens"), cw, c1, ..Default::default() }
    };
    let mut timed = HashMap::<usize, (usize, bool, Vec<(Bucket, u64)>)>::new();
    for (id, ClaudeReply { event, at, model, usage: u, line, boundary: user_boundary, crossed_boundary }) in best {
        let minute = at.div_euclid(60_000);
        let account = Some(owners.account("claude", conv, at).to_owned());
        let fast = u["speed"] == "fast";
        let key = out.add(minute, &model, Row { account: account.clone(), f: fast, w: n(&u["server_tool_use"], "web_search_requests"), ..row(&u) }, event.clone());
        // 左开右闭，两个连续回合的共同时间点只属于其中一个。
        let turn = turns.partition_point(|t| t.end < at);
        if !crossed_boundary && turns.get(turn).is_some_and(|t| t.start < at && line > t.first_line && line < t.end_line) {
            let (boundary, ambiguous, rows) = timed.entry(turn).or_insert_with(|| (user_boundary, false, Vec::new()));
            *ambiguous |= *boundary != user_boundary;
            rows.push((key, n(&u, "output_tokens")));
        }
        // 顾问（advisor 工具）：用的是另一个模型，用量单独记在 iterations 里，不含在上面的数里（Claude Code 也是另算钱）
        for (idx, it) in u["iterations"].as_array().into_iter().flatten().enumerate().filter(|(_, it)| it["type"] == "advisor_message") {
            if let Some(m) = it["model"].as_str().filter(|m| !m.is_empty()) {
                out.add(minute, m, Row { account: account.clone(), ..row(it) }, meter_id(&["advisor", &event, &idx.to_string()]));
            }
        }
        out.ids.push(id);
    }
    for (turn, (_, ambiguous, rows)) in timed {
        if !ambiguous {
            out.time_turn(&rows, (turns[turn].end - turns[turn].start) as u64);
        }
    }
    out
}

/// Codex 上下文溢出时发送的是状态通知：总量等于上下文窗口，
/// 两组用量明细全为零。不要把正常的零输出请求排除在外。
fn codex_full_context_marker(info: &Value, total: u64) -> bool {
    let empty = |usage: &Value| {
        ["input_tokens", "cached_input_tokens", "output_tokens", "reasoning_output_tokens"]
            .iter().all(|&k| usage[k].as_u64() == Some(0))
            && usage.get("cache_write_input_tokens").is_none_or(|v| v.as_u64() == Some(0))
    };
    total > 0 && info["model_context_window"].as_u64() == Some(total)
        && info.get("last_usage_includes_reasoning").is_none()
        && info["last_token_usage"]["total_tokens"].as_u64().is_some_and(|delta| delta <= total)
        && empty(&info["total_token_usage"]) && empty(&info["last_token_usage"])
}

/// 把 `[start, end]` 内的工具调用区间取并集，避免并行调用重复扣减。
fn merged_tool_ms(intervals: &[(i64, i64)], start: i64, end: i64) -> u64 {
    let mut clamped: Vec<(i64, i64)> = intervals
        .iter()
        .filter_map(|&(a, b)| {
            let s = a.max(start);
            let e = b.min(end);
            (e > s).then_some((s, e))
        })
        .collect();
    if clamped.is_empty() {
        return 0;
    }
    clamped.sort_unstable();
    let (mut cur_s, mut cur_e) = clamped[0];
    let mut total = 0u64;
    for (s, e) in clamped.into_iter().skip(1) {
        if s <= cur_e {
            cur_e = cur_e.max(e);
        } else {
            total = total.saturating_add((cur_e - cur_s) as u64);
            cur_s = s;
            cur_e = e;
        }
    }
    total.saturating_add((cur_e - cur_s) as u64)
}

/// Codex 的会话记录
fn parse_codex(text: &str, seen: &HashSet<u64>) -> Parsed {
    let mut out = Parsed::default();
    let mut model = String::from("unknown");
    let mut last_total = None;
    let mut turn_id = String::new();
    let mut requests = Vec::new();
    let mut turn_start_ms: Option<i64> = None;
    let mut pending_calls: HashMap<String, i64> = HashMap::new();
    let mut tool_intervals: Vec<(i64, i64)> = Vec::new();
    let mut missing_tool_ts = false;
    let mut saw_seen_request = false;
    let clear_turn = |requests: &mut Vec<_>, turn_start_ms: &mut Option<i64>, pending_calls: &mut HashMap<String, i64>, tool_intervals: &mut Vec<(i64, i64)>, missing_tool_ts: &mut bool, saw_seen_request: &mut bool| {
        requests.clear();
        *turn_start_ms = None;
        pending_calls.clear();
        tool_intervals.clear();
        *missing_tool_ts = false;
        *saw_seen_request = false;
    };
    for line in text.lines() {
        let kind = if line.contains("\"task_started\"") || line.contains("\"task_complete\"") || line.contains("\"turn_aborted\"") {
            "boundary"
        } else if line.contains("\"token_count\"") {
            "token_count"
        } else if line.contains("\"response_item\"") && (line.contains("\"function_call") || line.contains("\"custom_tool_call")) {
            "tool"
        } else if line.contains("\"turn_context\"") {
            "turn_context"
        } else if line.contains("\"session_meta\"") {
            "session_meta"
        } else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let p = &v["payload"];
        match kind {
            "boundary" if v["type"] == "event_msg" => {
                match p["type"].as_str() {
                    Some("task_started") => {
                        clear_turn(&mut requests, &mut turn_start_ms, &mut pending_calls, &mut tool_intervals, &mut missing_tool_ts, &mut saw_seen_request);
                        turn_id = p["turn_id"].as_str().unwrap_or_default().to_owned();
                        turn_start_ms = v["timestamp"].as_str().and_then(crate::util::parse_time_ms);
                    }
                    Some("task_complete") => {
                        let ms = n(p, "duration_ms");
                        let tool_ms = if missing_tool_ts || saw_seen_request || !pending_calls.is_empty() {
                            None
                        } else if tool_intervals.is_empty() {
                            Some(0)
                        } else {
                            v["timestamp"].as_str().and_then(crate::util::parse_time_ms).and_then(|end_ms| {
                                let start_ms = turn_start_ms.or_else(|| end_ms.checked_sub(i64::try_from(ms).ok()?))?;
                                (start_ms < end_ms).then(|| merged_tool_ms(&tool_intervals, start_ms, end_ms))
                            })
                        };
                        out.time_turn_detailed(&requests, ms, tool_ms);
                        clear_turn(&mut requests, &mut turn_start_ms, &mut pending_calls, &mut tool_intervals, &mut missing_tool_ts, &mut saw_seen_request);
                    }
                    _ => {
                        clear_turn(&mut requests, &mut turn_start_ms, &mut pending_calls, &mut tool_intervals, &mut missing_tool_ts, &mut saw_seen_request);
                    }
                }
            }
            "tool" if v["type"] == "response_item" => {
                let Some(call_id) = p["call_id"].as_str().filter(|s| !s.is_empty()) else { continue };
                match p["type"].as_str() {
                    Some("function_call" | "custom_tool_call") => {
                        match v["timestamp"].as_str().and_then(crate::util::parse_time_ms) {
                            Some(at) => {
                                pending_calls.entry(call_id.to_string()).or_insert(at);
                            }
                            None => missing_tool_ts = true,
                        }
                    }
                    Some("function_call_output" | "custom_tool_call_output") => {
                        if let Some(start) = pending_calls.remove(call_id) {
                            match v["timestamp"].as_str().and_then(crate::util::parse_time_ms) {
                                Some(end) if end > start => tool_intervals.push((start, end)),
                                Some(_) => {}
                                None => missing_tool_ts = true,
                            }
                        }
                    }
                    _ => {}
                }
            }
            "session_meta" if v["type"] == "session_meta" => {
                if out.provider.is_none() {
                    out.provider = p["model_provider"].as_str().map(String::from);
                    out.cwd = p["cwd"].as_str().filter(|s| !s.is_empty()).map(String::from);
                    out.sid = p["id"].as_str().map(String::from);
                }
            }
            "turn_context" if v["type"] == "turn_context" => {
                if let Some(turn) = p["turn_id"].as_str() { turn_id = turn.to_owned(); }
                if let Some(m) = p["model"].as_str() {
                    model = m.to_string();
                }
            }
            "token_count" if p["type"] == "token_count" => {
                let info = &p["info"];
                let Some(total) = info["total_token_usage"]["total_tokens"].as_u64() else { continue };
                if last_total == Some(total) || codex_full_context_marker(info, total) {
                    continue;
                }
                last_total = Some(total);
                let (Some(minute), Some(ts)) = (v["timestamp"].as_str().and_then(minute_of), v["timestamp"].as_str()) else { continue };
                let id = fingerprint(&[ts, &total.to_string()]);
                if seen.contains(&id) {
                    saw_seen_request = true;
                    continue;
                }
                let u = &info["last_token_usage"];
                // Codex 的 input_tokens 已包含缓存读写。以它为上限，防止异常日志重复计数。
                let input = n(u, "input_tokens");
                let read = n(u, "cached_input_tokens").min(input);
                let uncached = input - read;
                let write = n(u, "cache_write_input_tokens").min(uncached);
                let key = out.add(minute, &model, Row {
                    i: uncached - write, o: n(u, "output_tokens"), cr: read, cw: write, ..Default::default()
                }, meter_id(&["codex", &turn_id, ts, &total.to_string(), &input.to_string(), &n(u, "output_tokens").to_string()]));
                requests.push((key, n(u, "output_tokens")));
                out.ids.push(id);
            }
            _ => {}
        }
    }
    out
}

/// agy 的模型名：去掉末尾的思考强度（`gemini-4-neon-high` → `gemini-4-neon`），和 models.dev 的对上
fn agy_model(m: &str) -> String {
    const LEVELS: [&str; 6] = ["-minimal", "-low", "-medium", "-high", "-xhigh", "-max"];
    LEVELS.iter().find_map(|l| m.strip_suffix(l)).unwrap_or(m).to_string()
}

/// agy 的会话记录（`conv` 是对话号，同一步只算一次）
fn parse_agy(text: &str, seen: &HashSet<u64>, conv: &str, owners: &Owners, root: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut timed = HashMap::<(i64, u64), Vec<(Bucket, u64)>>::new();
    let mut file_ids = HashSet::new();
    for line in text.lines() {
        if !line.contains("\"input_tokens\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(model) = v["model"].as_str().filter(|m| !m.is_empty()) else { continue };
        let Some(ts) = v["created_at"].as_str() else { continue };
        let Some(at) = crate::util::parse_time_ms(ts) else { continue };
        let minute = at.div_euclid(60_000);
        let account = Some(owners.account("agy", root, at).to_owned());
        // 保留旧缓存的跨文件指纹。只有本文件内缺少有效步骤号时，
        // 才退回到原行去重，避免同时间的不同记录被合并。
        let step = &v["step_index"];
        let id = fingerprint(&[conv, &step.to_string(), ts]);
        let file_id = if step.is_number() || step.is_string() { id } else { fingerprint(&[conv, line]) };
        if seen.contains(&id) || !file_ids.insert(file_id) {
            continue;
        }
        let event = if let Some(req) = v["request_id"].as_str().filter(|s| !s.is_empty()) {
            meter_id(&["agy-request", req])
        } else if step.is_number() || step.is_string() {
            meter_id(&["agy", conv, &step.to_string(), ts])
        } else {
            meter_id(&["agy-line", conv, line])
        };
        let key = out.add(minute, &agy_model(model), Row { account, i: n(&v, "input_tokens"), o: n(&v, "output_tokens"), cr: n(&v, "cache_read_tokens"), ..Default::default() }, event);
        if let Some(group) = owners.turn("agy", conv, at) {
            timed.entry(group).or_default().push((key, n(&v, "output_tokens")));
        }
        out.ids.push(id);
    }
    for ((_, ms), rows) in timed { out.time_turn(&rows, ms); }
    out
}

/// agy 记录所在的对话号：`brain/<对话>/.system_generated/logs/transcript.jsonl`
fn agy_conv_of(path: &Path) -> Option<String> {
    path.ancestors().nth(3)?.file_name().map(|n| n.to_string_lossy().into_owned())
}

fn walk(dir: &Path, want: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>, depth: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        // 软链接的目录（另外的账号目录里的 projects/）不跟进去：同一处只扫一遍
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() && depth < 8 {
            walk(&p, want, out, depth + 1);
        } else if ft.is_file() && want(&p) {
            out.push(p);
        }
    }
}

fn sources(home: &Path) -> Vec<(PathBuf, &'static str)> {
    let jsonl = |p: &Path| p.extension().is_some_and(|e| e == "jsonl");
    let mut out = vec![];
    let mut files = vec![];
    walk(&crate::chat::models::config_dir().join("projects"), &jsonl, &mut files, 0);
    out.extend(files.drain(..).map(|p| (p, "claude")));
    let mut homes = vec![crate::agents::codex_home()];
    if let Ok(entries) = std::fs::read_dir(home.join("codex-accounts")) {
        homes.extend(entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()));
    }
    for d in ["sessions", "archived_sessions"] {
        // 新版 Codex 会把旧的会话记录压成 `rollout-*.jsonl.zst`（原来的 `.jsonl` 删掉）
        let rollout = |p: &Path| p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with("rollout-") && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
        });
        for codex in &homes {
            walk(&codex.join(d), &rollout, &mut files, 0);
        }
    }
    out.extend(files.drain(..).map(|p| (p, "codex")));
    // agy：每个对话一个目录，记录在固定的位置
    if let Ok(rd) = std::fs::read_dir(crate::agents::agy_data_dir().join("brain")) {
        for e in rd.flatten() {
            let p = e.path().join(".system_generated").join("logs").join("transcript.jsonl");
            if p.is_file() {
                out.push((p, "agy"));
            }
        }
    }
    out
}

fn mtime_of(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn load(home: &Path) -> State {
    std::fs::read(state_file(home)).ok().and_then(|b| serde_json::from_slice::<State>(&b).ok()).filter(|s| s.version == VERSION).unwrap_or(State { version: VERSION, ..Default::default() })
}

/// 扫一遍（阻塞，放在 `spawn_blocking` 里跑）
fn scan_blocking(home: &Path, store: &crate::store::Store) {
    let owners = Owners::load(store);
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_else(|| load(home));
    let changed = refresh_files(&mut st, sources(home), &owners);
    st.scanned_at = crate::util::now_rfc3339();
    if changed > 0 {
        let file = state_file(home);
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(b) = serde_json::to_vec(&st) {
            let _ = crate::util::write_private(&file, &b);
        }
        tracing::debug!(changed, "用量统计已更新");
    }
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
}

fn refresh_files(st: &mut State, paths: Vec<(PathBuf, &str)>, owners: &Owners) -> usize {
    let mut changed = 0;
    // agy 对话的标题、目录、上一级：有 agy 的记录要重读时才查一次
    let mut agy_meta: Option<HashMap<String, (String, Option<String>, Option<String>)>> = None;
    let mut seen: HashSet<u64> = st.files.values().flat_map(|f| f.ids.iter().copied()).collect();
    for (path, agent) in paths {
        let key = path.to_string_lossy().into_owned();
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let (len, mtime) = (meta.len(), mtime_of(&meta));
        let native = match agent {
            "claude" => claude_conv_of(&key),
            "agy" => agy_conv_of(&path),
            _ => None,
        };
        let timed_until = native.as_ref().and_then(|id| owners.turns.get(&format!("{agent}:{id}"))?.last()).map_or(0, |t| t.1);
        let v = PARSE_V;
        if st.files.get(&key).is_some_and(|f| f.timed_until == timed_until && f.len == len && f.mtime == mtime && f.v >= v) {
            continue;
        }
        // 读不了、解压失败（可能正压到一半）的这次跳过，下次再试
        let Some(bytes) = crate::history::read_log(&path) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        if let Some(old) = st.files.get(&key) {
            for id in &old.ids { seen.remove(id); }
        }
        let parsed = match agent {
            "claude" => {
                let conv = native.as_deref().unwrap_or("");
                // 子代理文件依然能使用自身的原生耗时，但不能把父对话的耗时重复算一次。
                let primary_log = path.file_stem().and_then(|s| s.to_str()) == Some(conv);
                parse_claude(&text, &seen, owners, conv, primary_log)
            }
            "agy" => {
                let conv = agy_conv_of(&path).unwrap_or_default();
                let meta = agy_meta.get_or_insert_with(crate::history::agy_meta);
                // 子代理的对话算在开它的那个对话里
                let mut root = conv.clone();
                for _ in 0..8 {
                    match meta.get(&root).and_then(|m| m.2.clone()) {
                        Some(up) => root = up,
                        None => break,
                    }
                }
                let mut p = parse_agy(&text, &seen, &conv, owners, &root);
                if let Some((title, cwd, _)) = meta.get(&root) {
                    p.title = Some(title.clone()).filter(|t| !t.is_empty());
                    p.cwd = cwd.clone();
                }
                p.sid = Some(root);
                p
            }
            _ => parse_codex(&text, &seen),
        };
        let mut rows: Vec<Row> = parsed.rows.into_values().collect();
        rows.sort_by(|a, b| (a.h, a.minute, &a.m, a.x, a.f, &a.account).cmp(&(b.h, b.minute, &b.m, b.x, b.f, &b.account)));
        let fs = FileState { len, mtime, timed_until, agent: agent.into(), provider: parsed.provider, rows, ids: parsed.ids, v, cwd: parsed.cwd, title: parsed.title, sid: parsed.sid };
        seen.extend(fs.ids.iter().copied());
        st.files.insert(key, fs);
        changed += 1;
    }
    changed
}

/// 马上扫一遍（界面上点“刷新”、定时任务）
pub async fn scan(home: PathBuf, store: std::sync::Arc<crate::store::Store>) {
    let _guard = SCANNING.lock().await;
    let _ = tokio::task::spawn_blocking(move || scan_blocking(&home, &store)).await;
}

/// 后台：启动一会儿后扫一遍，之后每 10 分钟扫一遍
pub async fn run(home: PathBuf, store: std::sync::Arc<crate::store::Store>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        scan(home.clone(), store.clone()).await;
        tokio::time::sleep(SCAN_EVERY).await;
    }
}

/// Codex 的 `model_provider` → models.dev 的服务商
fn codex_catalog(c: &crate::pricing::Catalog, store: &crate::store::Store, provider: Option<&str>) -> Option<String> {
    match provider? {
        "openai" => Some("openai".into()),
        p => match p.strip_prefix(crate::codex_profiles::PROVIDER_PREFIX) {
            Some(id) => {
                let prof = crate::codex_profiles::get(store, id)?;
                prof.preset.as_deref().and_then(crate::model_presets::get).map(|x| x.catalog.to_string()).or_else(|| crate::pricing::provider_for_url(c, prof.base_url.as_deref()?))
            }
            // 用户自己在 ~/.codex/config.toml 里定义的服务商：名字就是 models.dev 的、或者按它的 base_url 认
            None => c.providers.contains_key(p).then(|| p.to_string()).or_else(|| crate::pricing::provider_for_url(c, &codex_provider_url(p)?)),
        },
    }
}

/// `~/.codex/config.toml` 里 `[model_providers.<名字>]` 的 `base_url`
fn codex_provider_url(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(crate::agents::codex_home().join("config.toml")).ok()?;
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    doc.get("model_providers")?.get(name)?.get("base_url")?.as_str().map(String::from)
}

/// 记下的“对话 → 账号”（kv `usage_convs`，最多 [`CONVS_MAX`] 个）：读一次 store，之后在内存里改，改完写回
static CONVS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
const CONVS_KEY: &str = "usage_convs";
const CONVS_MAX: usize = 20_000;

/// 一段 Claude Code 对话用的账号：`claude:<配置 ID>`（看看里的账号、第三方接口），认不出的第三方接口是 `url:<地址>`。
/// 先看进程（配置目录、`ANTHROPIC_BASE_URL`），看不到时用会话新建时定下的
pub fn claude_account_key(store: &crate::store::Store, home: &Path, acc: Option<&crate::session_probe::Account>, inst: Option<&str>) -> String {
    use crate::claude_profiles as cp;
    let profiles = cp::list(store);
    if let Some(url) = acc.and_then(|a| a.base_url.as_deref()) {
        let url = url.trim().trim_end_matches('/');
        return match profiles.iter().find(|p| p.kind == cp::Kind::Api && p.base_url.as_deref().map(|u| u.trim_end_matches('/')) == Some(url)) {
            Some(p) => format!("claude:{}", p.id),
            None => format!("url:{url}"),
        };
    }
    if let Some(dir) = acc.and_then(|a| a.dir.as_deref()) {
        if let Some(p) = profiles.iter().find(|p| p.kind == cp::Kind::Official && p.id != cp::OFFICIAL && cp::account_dir(home, &p.id) == dir) {
            return format!("claude:{}", p.id);
        }
        return format!("claude:{}", cp::OFFICIAL);
    }
    let id = inst.map(|i| cp::for_instance(store, i).id).unwrap_or_else(|| cp::OFFICIAL.into());
    format!("claude:{id}")
}

/// 记下一段对话用的账号（变了才写）
pub fn note_conv(store: &crate::store::Store, conv: &str, key: &str) {
    let mut g = CONVS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(|| store.get(CONVS_KEY).ok().flatten().unwrap_or_default());
    if m.get(conv).map(String::as_str) == Some(key) {
        return;
    }
    if let Err(e) = remember_owner(store, conv, key, m.get(conv).map(String::as_str), crate::util::system_ms()) {
        tracing::warn!(error=%e, "未能保存用量账号变更");
        return;
    }
    // 太多了：去掉一些（记录文件早被 Claude Code 清理掉的那些对话，统计里已经算好了，只是以后不会再变）
    if m.len() >= CONVS_MAX {
        let old: Vec<String> = m.keys().take(CONVS_MAX / 10).cloned().collect();
        for k in old {
            m.remove(&k);
        }
    }
    m.insert(conv.into(), key.into());
    if let Err(e) = store.set(CONVS_KEY, &*m) {
        tracing::debug!(error = %e, "用量统计：对话的账号没记上");
    }
}

/// 只保存回合起止时间。SDK 和 ACP 的完成通知有时晚于日志的最后一行。
pub fn note_turn(store: &crate::store::Store, agent: &str, id: &str, start: i64, end: i64) {
    if start <= 0 || start >= end || !crate::history::valid_id(id) { return; }
    if let Err(e) = store.with(|db| db.execute(
        "INSERT OR REPLACE INTO usage_turns(agent,native_id,start_ms,end_ms) VALUES(?,?,?,?)", (agent,id,start,end)
    )) {
        tracing::debug!(error=%e, "无法记下用量耗时");
    }
}

/// 共享日志按请求的时间找所属账号。第一条边界之前只接受旧版有依据的归属。
#[derive(Default)]
pub(crate) struct Owners {
    changes: HashMap<String, Vec<(i64, String)>>,
    turns: HashMap<String, Vec<(i64, i64)>>,
    legacy: HashMap<String, String>,
    indexed: HashMap<String, String>,
    redirects: HashMap<String, String>,
}

impl Owners {
    pub(crate) fn load(store: &crate::store::Store) -> Self {
        let mut out = Self { legacy: store.get(CONVS_KEY).ok().flatten().unwrap_or_default(), ..Default::default() };
        let result = store.with(|db| {
            let mut stmt = db.prepare("SELECT agent,native_id,start_ms,end_ms FROM usage_turns ORDER BY agent,native_id,start_ms")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let key = format!("{}:{}", r.get::<_,String>(0)?, r.get::<_,String>(1)?);
                out.turns.entry(key).or_default().push((r.get(2)?, r.get(3)?));
            }
            let mut stmt = db.prepare("SELECT agent,native_id,since_ms,account FROM usage_owners ORDER BY agent,native_id,since_ms")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let key = format!("{}:{}", r.get::<_,String>(0)?, r.get::<_,String>(1)?);
                out.changes.entry(key).or_default().push((r.get(2)?, r.get(3)?));
            }
            let mut stmt = db.prepare("SELECT agent,native_id,profile FROM conversation_index WHERE profile IS NOT NULL")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let agent:String = r.get(0)?;
                out.indexed.insert(format!("{agent}:{}",r.get::<_,String>(1)?),format!("{agent}:{}",r.get::<_,String>(2)?));
            }
            let mut stmt = db.prepare("SELECT previous,current FROM codex_redirect
                WHERE NOT EXISTS (SELECT 1 FROM conversation_index WHERE agent='codex' AND native_id=previous AND instance_id IS NOT NULL)")?;
            out.redirects = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(())
        });
        if let Err(e) = result { tracing::warn!(error=%e, "用量账号索引读取失败"); }
        out
    }

    fn turn(&self, agent: &str, id: &str, at: i64) -> Option<(i64,u64)> {
        let turns = self.turns.get(&format!("{agent}:{id}"))?;
        let i = turns.partition_point(|(start,_)| *start <= at).checked_sub(1)?;
        let (start, end) = turns[i];
        (at <= end).then_some((start, (end - start) as u64))
    }

    pub(crate) fn account(&self, agent:&str, id:&str, at:i64) -> &str {
        let key = format!("{agent}:{id}");
        if let Some(changes) = self.changes.get(&key) {
            let i = changes.partition_point(|(start,_)| *start <= at);
            return i.checked_sub(1).map(|n|changes[n].1.as_str()).unwrap_or("unknown");
        }
        self.legacy.get(id).filter(|k| k.starts_with(&format!("{agent}:")) || (agent=="claude" && k.starts_with("url:")))
            .or_else(||self.indexed.get(&key)).map(String::as_str).unwrap_or("unknown")
    }
}

fn remember_owner(store:&crate::store::Store, id:&str, key:&str, previous:Option<&str>, at:i64) -> anyhow::Result<()> {
    let agent = if key.starts_with("agy:") {"agy"} else {"claude"};
    store.tx(|tx| {
        let insert = "INSERT OR REPLACE INTO usage_owners(agent,native_id,since_ms,account) VALUES(?,?,?,?)";
        let exists:bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM usage_owners WHERE agent=? AND native_id=?)", (agent,id), |r|r.get(0))?;
        if !exists {
            if let Some(old) = previous.filter(|old| old.starts_with(&format!("{agent}:")) || (agent=="claude" && old.starts_with("url:"))) {
                tx.execute(insert,(agent,id,0,old))?;
            }
        }
        tx.execute(insert,(agent,id,at,key))?;
        Ok(())
    })
}

fn codex_account(owners:&Owners, path:&str, file:&FileState) -> String {
    let provider = file.provider.as_deref().unwrap_or("openai");
    if provider != "openai" { return provider.into(); }
    // 同一线程可能被复制到其他目录，优先使用索引选出的主记录。归档文件仍可按目录识别。
    if let Some(key) = file.sid.as_ref().and_then(|id| owners.indexed.get(&format!("codex:{id}"))) {
        return key.clone();
    }
    let id = Path::new(path).ancestors().find(|p| p.parent().and_then(Path::file_name).is_some_and(|n|n=="codex-accounts"))
        .and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or(crate::codex_profiles::OFFICIAL);
    format!("codex:{id}")
}

/// Claude Code 记录文件 → 对话号（UUID）：`<对话号>.jsonl`，子代理的在 `<对话号>/subagents/agent-*.jsonl`
fn claude_conv_of(path: &str) -> Option<String> {
    let uuid = |s: &str| s.len() == 36 && s.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    let p = Path::new(path);
    let stem = p.file_stem()?.to_string_lossy().into_owned();
    if uuid(&stem) {
        return Some(stem);
    }
    p.ancestors().skip(1).filter_map(|a| a.file_name()).map(|n| n.to_string_lossy().into_owned()).find(|n| uuid(n))
}

// 提供同一接口的多个配置按主机名合并。不把路径、查询串或登录信息作为显示名。
fn provider_name(store: &crate::store::Store, agent: &str, key: &str) -> String {
    let host = |url: &str| reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned));
    if key == "unknown" { return String::new(); }
    if let Some(url) = key.strip_prefix("url:") { return host(url).unwrap_or_default(); }
    match agent {
        "agy" => "Google".into(),
        "codex" if key.starts_with("codex:") || key == "openai" => "OpenAI".into(),
        "codex" => match key.strip_prefix(crate::codex_profiles::PROVIDER_PREFIX) {
            Some(id) => crate::codex_profiles::get(store, id).and_then(|p| host(p.base_url.as_deref()?)).unwrap_or_default(),
            None => key.to_owned(),
        },
        _ => key.strip_prefix("claude:").and_then(|id| crate::claude_profiles::get(store,id)).map(|p| {
            p.base_url.as_deref().and_then(host).unwrap_or_else(|| "Anthropic".to_string())
        }).unwrap_or_default(),
    }
}

/// 账号的名字和价格按哪家算：(名字, 种类 official / api / unknown, models.dev 的服务商)
fn account_info(c: Option<&crate::pricing::Catalog>, store: &crate::store::Store, agent: &str, key: &str) -> (String, &'static str, Option<String>) {
    if key == "unknown" { return (String::new(), "unknown", None); }
    if let Some(id) = key.strip_prefix("codex:") {
        let name = crate::codex_profiles::get(store,id).map(|p|p.name).filter(|s| !s.is_empty())
            .unwrap_or_else(|| if id == "official" { String::new() } else { format!("Codex {id}") });
        return (name, "official", Some("openai".into()));
    }
    if agent == "codex" {
        let name = match key {
            "openai" => String::new(),
            p => p.strip_prefix(crate::codex_profiles::PROVIDER_PREFIX).and_then(|id| crate::codex_profiles::get(store, id)).map(|x| x.name).unwrap_or_else(|| p.to_string()),
        };
        let kind = if key == "openai" { "official" } else { "api" };
        return (name, kind, c.and_then(|c| codex_catalog(c, store, Some(key))));
    }
    if agent == "agy" {
        // agy 用 Google 账号登录，模型按 Google 的 API 价格折算
        let id = key.strip_prefix("agy:").unwrap_or("official");
        let name = crate::agy_profiles::get(store,id).map(|p|p.name).filter(|s| !s.is_empty())
            .unwrap_or_else(|| if id == "official" { String::new() } else { format!("Google {id}") });
        return (name, "official", Some("google".into()));
    }
    if let Some(url) = key.strip_prefix("url:") {
        return (provider_name(store, agent, key), "api", c.and_then(|c| crate::pricing::provider_for_url(c, url)));
    }
    let id = key.strip_prefix("claude:").unwrap_or(crate::claude_profiles::OFFICIAL);
    match crate::claude_profiles::get(store, id) {
        Some(p) if p.kind == crate::claude_profiles::Kind::Api => {
            let hint = p.preset.as_deref().and_then(crate::model_presets::get).map(|x| x.catalog.to_string()).or_else(|| c.and_then(|c| crate::pricing::provider_for_url(c, p.base_url.as_deref()?)));
            (p.name, "api", hint)
        }
        Some(p) => (p.name, "official", Some("anthropic".into())),
        None => (id.to_string(), "unknown", None),
    }
}

type ModelPrice = (crate::pricing::Cost, String);

// A report uses one catalog snapshot. Reuse model/provider resolution and
// missing-price results; each row still computes its own tier, speed, and searches.
#[derive(Default)]
struct ReportPrices<'a> {
    by_hint: HashMap<Option<String>, HashMap<&'a str, Option<ModelPrice>>>,
}

impl<'a> ReportPrices<'a> {
    fn lookup(
        &mut self,
        catalog: &crate::pricing::Catalog,
        hint: Option<String>,
        model: &'a str,
    ) -> Option<&ModelPrice> {
        self.by_hint.entry(hint.clone()).or_default().entry(model)
            .or_insert_with(|| crate::pricing::price(catalog, hint.as_deref(), model)
                .or_else(|| crate::pricing::guess_price(catalog, model)))
            .as_ref()
    }
}

/// 按价格算钱：长提示词那一档、快速模式的倍数、联网搜索按次（Claude 没写价时 1 美分一次）
fn cost_of(r: &Row, p: &crate::pricing::Cost) -> f64 {
    let p = p.at(u64::from(r.x) * 1000);
    let read = p.cache_read.unwrap_or(p.input);
    let write = p.cache_write.unwrap_or(p.input * 1.25);
    let write_1h = p.cache_write_1h.unwrap_or(p.input * 2.0);
    let tokens = (r.i as f64 * p.input + r.o as f64 * p.output + r.cr as f64 * read + r.cw as f64 * write + r.c1 as f64 * write_1h) / 1_000_000.0;
    let rate = if r.f { fast_rate(&r.m) } else { 1.0 };
    let search = p.web_search.or_else(|| r.m.to_ascii_lowercase().starts_with("claude-").then_some(0.01)).unwrap_or(0.0);
    tokens * rate + r.w as f64 * search
}

#[derive(Default, Clone)]
struct Sum {
    /// In an exported local hour/day this many old requests might move across its boundary.
    time_uncertain_requests: u64,
    // A missing price is not a free request. Count covered journal requests on every
    // aggregation axis, including historical comparisons, buckets and CSV inputs.
    priced_requests: u64,
    timed_output: u64,
    elapsed_ms: u64,
    model_output: u64,
    model_ms: u64,
    tool_ms: u64,
    model_requests: u64,
    tokens: [u64; 5],
    requests: u64,
    cost: f64,
}

impl Sum {
    fn add(&mut self, r: &Row, cost: Option<f64>) {
        for (s, v) in self.tokens.iter_mut().zip([r.i, r.o, r.cr, r.cw + r.c1, 0]) {
            *s += v;
        }
        self.tokens[4] += r.i + r.o + r.cr + r.cw + r.c1;
        self.timed_output += r.timed_output;
        self.elapsed_ms += r.elapsed_ms;
        self.model_output += r.model_output;
        self.model_ms += r.model_ms;
        self.tool_ms += r.tool_ms;
        self.model_requests += r.model_requests;
        self.requests += r.n;
        if let Some(cost) = cost {
            self.priced_requests += r.n;
            self.cost += cost;
        }
    }
    fn merge(&mut self, o: &Sum) {
        self.time_uncertain_requests += o.time_uncertain_requests;
        self.tokens.iter_mut().zip(o.tokens).for_each(|(x, y)| *x += y);
        self.timed_output += o.timed_output;
        self.elapsed_ms += o.elapsed_ms;
        self.model_output += o.model_output;
        self.model_ms += o.model_ms;
        self.tool_ms += o.tool_ms;
        self.model_requests += o.model_requests;
        self.requests += o.requests;
        self.priced_requests += o.priced_requests;
        self.cost += o.cost;
    }
    fn view(&self) -> Value {
        let [input, output, cache_read, cache_write, total] = self.tokens;
        let output_tps = (self.elapsed_ms > 0).then(|| self.timed_output as f64 * 1000.0 / self.elapsed_ms as f64);
        let model_tps = (self.model_ms > 0).then(|| self.model_output as f64 * 1000.0 / self.model_ms as f64);
        let model_total_ms = self.model_ms.saturating_add(self.tool_ms);
        let tool_share = (self.model_ms > 0 && model_total_ms > 0).then(|| self.tool_ms as f64 / model_total_ms as f64);
        let avg_req_ms = (self.model_ms > 0 && self.model_requests > 0).then(|| self.model_ms as f64 / self.model_requests as f64);
        json!({ "time_uncertain_requests": self.time_uncertain_requests, "priced_requests": self.priced_requests, "output_tps": output_tps, "model_tps": model_tps, "tool_share": tool_share, "avg_req_ms": avg_req_ms, "input": input, "output": output, "cache_read": cache_read, "cache_write": cache_write, "tokens": total, "requests": self.requests, "cost": self.cost })
    }
}

/// 一组（一天、一小时）里每个助手的用量 → `{合计…, agents: {助手: 用量}}`
fn bucket_view(per: Option<&BTreeMap<String, Sum>>) -> Value {
    let mut sum = Sum::default();
    let mut agents = serde_json::Map::new();
    for (a, s) in per.into_iter().flatten() {
        agents.insert(a.clone(), s.view());
        sum.merge(s);
    }
    let mut v = sum.view();
    v["agents"] = Value::Object(agents);
    v
}

fn by_cost(a: &Value, b: &Value) -> std::cmp::Ordering {
    b["cost"].as_f64().partial_cmp(&a["cost"].as_f64()).unwrap_or(std::cmp::Ordering::Equal).then(b["tokens"].as_u64().cmp(&a["tokens"].as_u64()))
}

fn session_leaders(mut rows: Vec<Value>, limit: usize) -> (Vec<Value>, Vec<Value>) {
    let tie = |a: &Value, b: &Value| ["agent", "id", "dir", "title", "last"]
        .iter().map(|k| a[*k].as_str().cmp(&b[*k].as_str()))
        .find(|o| !o.is_eq()).unwrap_or(std::cmp::Ordering::Equal);
    // Keep known estimates first, even when the estimate is exactly zero.
    // The Token shortlist is built separately and includes unpriced sessions normally.
    let estimated = |r: &Value| r["priced_requests"].as_u64().unwrap_or(0) > 0;
    rows.sort_by(|a, b| estimated(b).cmp(&estimated(a)).then_with(|| by_cost(a, b)).then_with(|| tie(a, b)));
    let by_price = rows.iter().take(limit).cloned().collect();
    rows.sort_by(|a, b| b["tokens"].as_u64().cmp(&a["tokens"].as_u64()).then_with(|| by_cost(a, b)).then_with(|| tie(a, b)));
    rows.truncate(limit);
    (by_price, rows)
}

/// 一段会话
#[derive(Default)]
struct Sess {
    sum: Sum,
    title: Option<String>,
    cwd: Option<String>,
    /// 最后一次用量的 UTC 分钟（只有旧记录时沿用整点）
    last: i64,
    /// 模型 → token（列出用得最多的）
    models: HashMap<String, u64>,
}

/// Match a single displayed group without sending paths or endpoint URLs in the query.
#[derive(Default, Deserialize)]
pub struct Drill {
    pub merge: bool,
    pub hour: Option<u8>,
    pub group: Option<u64>,
}

fn group_key(parts: &[&str]) -> String {
    fingerprint(parts).to_string()
}

/// 最近 `days` 天的统计。`tz` 是界面所在时区比 UTC 早多少分钟（东八区是 480），按当地的日期分天。
/// 另带上一个同样长的时间段的合计（`prev`，看涨了还是降了）和最后一天每小时的用量（`hours`）。
/// `on`（当地日期 YYYY-MM-DD）：只看那一天（`days` 不管），`prev` 是前一天
pub fn report(store: &crate::store::Store, days: u32, tz: i32, on: Option<&str>, zone: Option<&str>) -> Value {
    drill_report(store, days, tz, on, zone, &Drill::default())
}

pub fn drill_report(store: &crate::store::Store, days: u32, tz: i32, on: Option<&str>, zone: Option<&str>, drill: &Drill) -> Value {
    let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = guard.as_ref() else { return json!({ "ready": false }) };
    filtered_at(st, store, days, tz, on, zone, time::OffsetDateTime::now_utc().unix_timestamp(), drill)
}

#[cfg(test)]
fn report_at(st: &State, store: &crate::store::Store, days: u32, tz: i32, on: Option<&str>, zone: Option<&str>, now: i64) -> Value {
    filtered_at(st, store, days, tz, on, zone, now, &Drill::default())
}

fn filtered_at(st: &State, store: &crate::store::Store, days: u32, tz: i32, on: Option<&str>, zone: Option<&str>, now: i64, drill: &Drill) -> Value {
    let cat = crate::pricing::catalog();
    // Older browsers and unknown IANA names still supply the current UTC offset.
    let fallback = i64::from(tz.clamp(-14 * 60, 14 * 60));
    let zone = zone.and_then(|name| jiff::tz::TimeZone::get(name).ok());
    let offset_at = |secs| zone.as_ref().and_then(|z| {
        let ts = jiff::Timestamp::from_second(secs).ok()?;
        Some(i64::from(z.to_offset(ts).seconds()) / 60)
    }).unwrap_or(fallback);
    let offset = offset_at(now);
    let local_hours = |r: &Row| r.local_hours(offset_at(r.utc_minute() * 60));
    let tz_secs = offset * 60;
    let today = (now + tz_secs).div_euclid(86400);
    let picked = on.and_then(|d| time::Date::parse(d, time::macros::format_description!("[year]-[month]-[day]")).ok()).map(|d| i64::from(d.to_julian_day()) - 2_440_588).filter(|&d| d <= today);
    // 最后一天：一般是今天，点了某一天时是那一天
    let end = picked.unwrap_or(today);
    let span = if picked.is_some() { 1 } else { i64::from(days.clamp(1, 366)) };
    let first = end - span + 1;
    let comparison_offset = if picked.is_some() { offset_at(end * 86400 + 43200 - tz_secs) } else { offset };
    let compare = time::OffsetDateTime::parse(&st.scanned_at, &time::format_description::well_known::Rfc3339)
        .ok().filter(|_| !drill.merge && drill.hour.is_none() && drill.group.is_none()).map(|scan| changes::Window::new(first, span, comparison_offset * 60, scan.unix_timestamp().min(now)));
    // Logs are sparse, not continuous telemetry. Compare only the exact offsets
    // where both periods contain an observed request, never interpret a gap as zero.
    let paired = compare.map(|w| w.paired(st.files.values().flat_map(|f| f.rows.iter()).filter(|r| r.n != 0).map(local_hours)));
    let mut changed = changes::Changes::default();
    let date = |d: i64| time::OffsetDateTime::from_unix_timestamp(d * 86400).map(|t| t.date().to_string()).unwrap_or_default();
    let minute_ts = |m: i64| time::OffsetDateTime::from_unix_timestamp(m * 60).ok().and_then(|t| t.format(&time::format_description::well_known::Rfc3339).ok());

    let mut by_day: BTreeMap<i64, BTreeMap<String, Sum>> = BTreeMap::new();
    // 今天当地的第几个小时 → 助手 → 用量
    let mut by_hour: BTreeMap<i64, BTreeMap<String, Sum>> = BTreeMap::new();
    // (助手, 模型) → (用量, 价格来自哪家)
    let mut by_model: BTreeMap<(String, String), (Sum, Option<String>, u64)> = BTreeMap::new();
    // 助手（Claude Code、Codex）→ 用量
    let mut by_agent: BTreeMap<String, Sum> = BTreeMap::new();
    // (助手, 账号) → 用量
    let mut by_account: BTreeMap<(String, String), Sum> = BTreeMap::new();
    // Tool/model → configuration → (usage, completed turns, old timings, last minute).
    #[derive(Default)]
    struct Speed { sum: Sum, turns: u64, model_turns: u64, legacy: bool, last: i64 }
    let mut speeds: BTreeMap<(&str, &str), BTreeMap<String, Speed>> = BTreeMap::new();
    let mut by_provider: BTreeMap<String, Sum> = BTreeMap::new();
    let mut providers = HashMap::new();
    // 工作目录 → (用量, 给人看的目录, 会话)
    type Project = (Sum, String, HashSet<(String, String)>);
    let mut by_project: HashMap<String, Project> = HashMap::new();
    // (助手, 会话号) → 会话
    let mut by_session: HashMap<(String, String), Sess> = HashMap::new();
    let (mut total, mut prev, mut today_sum) = (Sum::default(), Sum::default(), Sum::default());
    // 账号 → (名字, 种类, 价格按哪家)
    let mut info_of: HashMap<(String, String), (String, &'static str, Option<String>)> = HashMap::new();
    let owners = Owners::load(store);
    // Optional compact minute records. No raw session IDs, prompts or credentials.
    let mut merge_rows = drill.merge.then(Vec::new);
    let mut coarse_time_requests = 0u64;
    let mut prices = ReportPrices::default();
    for (path, f) in &st.files {
        let conv = if f.agent == "claude" { claude_conv_of(path) } else { f.sid.clone() }.unwrap_or_else(|| path.clone());
        let (session, fallback) = if f.agent == "codex" {
            (owners.redirects.get(&conv).unwrap_or(&conv).clone(), codex_account(&owners, path, f))
        } else {
            (conv.clone(), owners.account(&f.agent, &conv, 0).to_owned())
        };
        let sess_key = (f.agent.clone(), session);
        let project = f.cwd.as_deref().map(crate::history::dir_key).unwrap_or_default();
        for r in &f.rows {
            let (hour, last_hour) = local_hours(r);
            let day = hour.div_euclid(24);
            let account = r.account.as_ref().unwrap_or(&fallback);
            if drill.hour.is_some_and(|h| hour.rem_euclid(24) != i64::from(h)) { continue; }
            if let Some(key) = drill.group {
                if key != fingerprint(&["project", &project]) && key != fingerprint(&["agent", &f.agent])
                    && key != fingerprint(&["model", &f.agent, &r.m]) && key != fingerprint(&["account", &f.agent, account]) {
                    continue;
                }
            }
            // Include uncertain records which *might* belong to the requested day,
            // even when their historical allocation falls just outside it.
            if last_hour != hour && day <= end && last_hour.div_euclid(24) >= first {
                coarse_time_requests += r.n;
                let last_day = last_hour.div_euclid(24);
                if day != last_day {
                    for d in [day, last_day] {
                        if (first..=end).contains(&d) {
                            by_day.entry(d).or_default().entry(f.agent.clone()).or_default().time_uncertain_requests += r.n;
                        }
                    }
                }
                for h in [hour, last_hour] {
                    if h.div_euclid(24) == end {
                        by_hour.entry(h.rem_euclid(24)).or_default().entry(f.agent.clone()).or_default().time_uncertain_requests += r.n;
                    }
                }
            }
            if day < first - span || day > end {
                continue;
            }
            let hint = info_of.entry((f.agent.clone(), account.clone())).or_insert_with(|| account_info(cat.as_deref(), store, &f.agent, account)).2.clone();
            // 哪里都还没有价格的新 Claude 模型：按同一系列最新的估（price_from 带 `~`，界面上标“估算”）
            let priced = cat.as_ref().and_then(|c| prices.lookup(c, hint, &r.m));
            let cost = priced.map(|(p, _)| cost_of(r, p));
            if let (Some(w), Some(p)) = (compare, paired.as_ref()) {
                if let Some(side) = w.side(hour).filter(|_| w.matches(hour, p)) {
                    changed.add(side, &f.agent, &r.m, account, &sess_key.1, f.title.as_deref(),
                        f.cwd.as_deref(), r.i + r.o + r.cr + r.cw + r.c1, r.n, cost);
                }
            }
            if day < first {
                prev.add(r, cost);
                continue;
            }
            if let Some(rows) = &mut merge_rows {
                let sid = group_key(&[&f.agent, &sess_key.1]);
                let origin = crate::history::valid_id(&conv).then(|| group_key(&[&f.agent, &conv]));
                // 单请求桶只需携带指纹。多请求桶附分项，价格按同一档位和缓存期限计算。
                let events = if r.events.len() as u64 != r.n || r.events.is_empty() {
                    Value::Null
                } else if r.events.len() == 1 {
                    json!(r.events[0].0)
                } else {
                    Value::Array(r.events.iter().map(|MeterEvent(id, i, o, cr, cw, c1, w)| {
                        let part = Row { m:r.m.clone(), x:r.x, f:r.f, i:*i, o:*o, cr:*cr, cw:*cw, c1:*c1, w:*w, n:1, ..Default::default() };
                        json!([id, i, o, cr, cw + c1, priced.map(|(p, _)| cost_of(&part, p))])
                    }).collect())
                };
                rows.push(json!([origin, sid, date(day), hour.rem_euclid(24), r.utc_minute(),
                    f.agent, r.m, group_key(&["account",&f.agent,account]),group_key(&["project",&project]),
                    r.i,r.o,r.cr,r.cw+r.c1,r.n,cost,r.f,r.timed_output,r.elapsed_ms,r.model_output,r.model_ms,r.tool_ms,r.model_requests,r.timed_turns,r.model_turns,r.minute.is_none(),events,last_hour != hour]));
            }
            by_day.entry(day).or_default().entry(f.agent.clone()).or_default().add(r, cost);
            by_agent.entry(f.agent.clone()).or_default().add(r, cost);
            let account_key = (f.agent.clone(), account.clone());
            let provider = providers.entry(account_key.clone()).or_insert_with(|| {
                provider_name(store, &f.agent, account)
            });
            by_provider.entry(provider.clone()).or_default().add(r, cost);
            let speed = speeds.entry((&f.agent, &r.m)).or_default().entry(account.clone()).or_default();
            speed.sum.add(r, cost);
            speed.turns += r.timed_turns;
            speed.model_turns += r.model_turns;
            speed.legacy |= r.elapsed_ms > 0 && r.timed_turns == 0;
            speed.last = speed.last.max(r.utc_minute());
            by_account.entry(account_key).or_default().add(r, cost);
            let e = by_model.entry((f.agent.clone(), r.m.clone())).or_default();
            e.0.add(r, cost);
            if let Some((_, pid)) = priced {
                if e.1.as_ref() != Some(pid) {
                    e.1 = Some(pid.clone());
                }
            }
            if r.f {
                e.2 += r.n;
            }
            let p = by_project.entry(project.clone()).or_insert_with(|| (Sum::default(), f.cwd.clone().unwrap_or_default(), HashSet::new()));
            p.0.add(r, cost);
            p.2.insert(sess_key.clone());
            let s = by_session.entry(sess_key.clone()).or_default();
            s.sum.add(r, cost);
            s.last = s.last.max(r.utc_minute());
            *s.models.entry(r.m.clone()).or_default() += r.i + r.o + r.cr + r.cw + r.c1;
            if s.title.is_none() {
                s.title = f.title.clone();
            }
            if s.cwd.is_none() {
                s.cwd = f.cwd.clone();
            }
            total.add(r, cost);
            if day == end {
                today_sum.add(r, cost);
                let hour = hour.rem_euclid(24);
                by_hour.entry(hour).or_default().entry(f.agent.clone()).or_default().add(r, cost);
            }
        }
    }
    let names = |pid: &Option<String>| pid.as_ref().and_then(|p| cat.as_ref()?.providers.get(p.trim_end_matches('~')).map(|x| x.name.clone()));
    let mut models: Vec<Value> = by_model
        .iter()
        .map(|((agent, model), (s, pid, fast))| {
            let mut v = s.view();
            v["agent"] = json!(agent);
            v["group"] = json!(group_key(&["model", agent, model]));
            v["model"] = json!(model);
            let configs: Vec<_> = speeds[&(agent.as_str(), model.as_str())].iter().map(|(key, speed)| {
                let (name, kind, _) = &info_of[&(agent.clone(), key.clone())];
                let sv = speed.sum.view();
                json!({ "name": name, "kind": kind, "last_minute": speed.last,
                    "output_tps": sv["output_tps"],
                    "model_tps": sv["model_tps"],
                    "tool_share": sv["tool_share"],
                    "avg_req_ms": sv["avg_req_ms"],
                    "timed_turns": (!speed.legacy).then_some(speed.turns),
                    "model_turns": (speed.model_turns > 0).then_some(speed.model_turns) })
            }).collect();
            v["configs"] = json!(configs);
            v["priced"] = json!(pid.is_some());
            v["price_from"] = json!(names(pid));
            // 没有这个模型的价格，按同一系列最新的估的
            v["estimated"] = json!(pid.as_deref().is_some_and(|p| p.ends_with('~')));
            // 快速模式的请求数（价钱另算）
            v["fast"] = json!(fast);
            v
        })
        .collect();
    if drill.merge { models.clear(); }
    models.sort_by(by_cost);
    let mut accounts: Vec<Value> = by_account
        .iter()
        .map(|((agent, key), s)| {
            let (name, kind, _) = info_of.get(&(agent.clone(), key.clone())).cloned().unwrap_or_default();
            let mut v = s.view();
            v["agent"] = json!(agent);
            v["group"] = json!(group_key(&["account", agent, key]));
            v["account"] = if drill.merge { Value::Null } else if key.starts_with("url:") { json!(format!("url:{:x}",fingerprint(&[key]))) } else { json!(key) };
            v["name"] = if drill.merge && name.contains("://") {
                json!(reqwest::Url::parse(&name).ok().and_then(|u| u.host_str().map(str::to_owned)))
            } else { json!(name) };
            v["kind"] = json!(kind);
            v
        })
        .collect();
    accounts.sort_by(by_cost);
    let mut provider_rows: Vec<Value> = by_provider.into_iter().map(|(name, sum)| {
        let mut v = sum.view();
        v["provider"] = json!(name);
        v
    }).collect();
    if drill.merge { provider_rows.clear(); }
    provider_rows.sort_by(by_cost);
    let mut projects: Vec<Value> = by_project
        .into_iter()
        .map(|(project, (s, dir, sessions))| {
            let mut v = s.view();
            v["group"] = json!(group_key(&["project", &project]));
            v["dir"] = if drill.merge { json!(dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()) } else { json!(dir) };
            v["sessions"] = json!(sessions.len());
            v
        })
        .collect();
    projects.sort_by(by_cost);
    let codex_titles = if by_session.keys().any(|(a, _)| a == "codex") { crate::history::codex_titles() } else { HashMap::new() };
    let session_count = by_session.len();
    let mut agents: Vec<Value> = by_agent
        .iter()
        .map(|(agent, s)| {
            let mut v = s.view();
            v["agent"] = json!(agent);
            v["group"] = json!(group_key(&["agent", agent]));
            v["sessions"] = json!(by_session.keys().filter(|(a, _)| a == agent).count());
            v
        })
        .collect();
    agents.sort_by(by_cost);
    let sessions: Vec<Value> = by_session
        .into_iter()
        .map(|((agent, id), s)| {
            let title = s.title.or_else(|| (agent == "codex").then(|| codex_titles.get(&id).cloned()).flatten());
            let model = s.models.into_iter().max_by_key(|(_, n)| *n).map(|(m, _)| m);
            let mut v = s.sum.view();
            v["agent"] = json!(agent);
            // 认不出会话号的（文件名不是会话号）不给号，界面上就不能点开
            v["id"] = json!((crate::history::valid_id(&id)).then_some(&id));
            if drill.merge {
                v["sid"] = json!(group_key(&[&agent, &id]));
                v["id"] = Value::Null;
            } else {
                v["dir"] = json!(s.cwd);
            }
            v["title"] = json!(title);
            v["model"] = json!(model);
            v["last"] = json!(minute_ts(s.last));
            v
        })
        .collect();
    // Select each leader set BEFORE truncation: expensive sessions and token-heavy
    // sessions (especially unpriced ones) need not overlap. Keep both lists bounded.
    let mut requests: Vec<_> = sessions.iter().collect();
    requests.sort_by_key(|s| std::cmp::Reverse(s["requests"].as_u64()));
    let sessions_by_requests: Vec<Value> = requests.into_iter().take(TOP_SESSIONS).cloned().collect();
    let (sessions, sessions_by_tokens) = session_leaders(sessions, TOP_SESSIONS);
    let days: Vec<Value> = (first..=end)
        .map(|d| {
            let mut v = bucket_view(by_day.get(&d));
            v["date"] = json!(date(d));
            v
        })
        .collect();
    let now_hour = if end == today { (now + tz_secs).div_euclid(3600) - today * 24 } else { 23 };
    let hours: Vec<Value> = (0..=now_hour)
        .map(|h| {
            let mut v = bucket_view(by_hour.get(&h));
            v["hour"] = json!(h);
            v
        })
        .collect();
    json!({
        "ready": true,
        "comparison_offset": comparison_offset,
        "change": compare.zip(paired.as_ref()).map(|(w,p)| changed.view(w, p, |agent,key| {
            let (name,kind,_) = info_of.get(&(agent.to_owned(), key.to_owned())).cloned().unwrap_or_default();
            // Old Codex records may contain an endpoint as a provider key. Share host only.
            let endpoint = key.strip_prefix("url:").or_else(|| key.contains("://").then_some(key));
            let safe_host = endpoint.and_then(|raw| reqwest::Url::parse(raw).ok()).and_then(|u| u.host_str().map(str::to_owned));
            let provider = if endpoint.is_some() { safe_host.unwrap_or_default() } else { provider_name(store,agent,key) };
            let display = if endpoint.is_some() && (name == key || name.contains("://")) { provider.clone() } else { name };
            (display, kind.to_owned(), provider)
        },
            |agent,id| if agent == "codex" { codex_titles.get(id).cloned() } else { None })),
        "merge_rows": merge_rows,
        "coarse_time_requests": coarse_time_requests,
        "date": picked.map(|_| date(end)),
        "scanned_at": st.scanned_at,
        "pricing": cat.as_ref().map(|c| json!({ "source": "models.dev", "fetched_at": c.fetched_at, "claude_code": c.providers.contains_key(crate::pricing::CLAUDE_CODE) })),
        "total": total.view(),
        "prev": prev.view(),
        "today": today_sum.view(),
        "days": days,
        "hours": hours,
        "models": models,
        "agents": agents,
        "accounts": accounts,
        "providers": provider_rows,
        "projects": projects,
        "sessions": sessions,
        "sessions_by_tokens": sessions_by_tokens,
        "sessions_by_requests": sessions_by_requests,
        "session_count": session_count,
    })
}

/// 启动时先把上次存的读进来（还没扫完也能先看到）
pub fn preload(home: &Path) {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() && state_file(home).exists() {
        *g = Some(load(home));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(v: Value) -> String {
        format!("{v}\n")
    }


    // Real parsers -> persisted row schema -> same report calculation as UsageStats.
    // Synthetic data, in-memory account store, no machine journals.
    fn parsed_claude_state(entries: &[(&str, u64)], scanned: &str) -> State {
        let text: String = entries.iter().enumerate().map(|(i, (ts,n))|
            line(json!({"type":"assistant","timestamp":ts,"message":{"id":format!("id-{i}"),"model":"fixture","usage":{"input_tokens":n}}}))).collect();
        let parsed = parse_claude(&text, &HashSet::new(), &Owners::default(), "fixture", true);
        let f = FileState { agent:"claude".into(), rows:parsed.rows.into_values().collect(), ids:parsed.ids, v:PARSE_V, ..Default::default() };
        let st = State { version:VERSION, scanned_at:scanned.into(), files:[("fixture.jsonl".into(),f)].into() };
        serde_json::from_slice(&serde_json::to_vec(&st).unwrap()).unwrap()
    }

    #[test]
    fn merge_usage_preserves_shared_event_identity_across_partial_minute_forks() {
        let ts = "2026-07-01T06:59:00Z";
        let store = crate::store::Store::memory().unwrap();
        let report = |entries: &[(&str, u64)], file: &str| {
            let mut st = parsed_claude_state(entries, ts);
            let mut f = st.files.remove("fixture.jsonl").unwrap();
            f.cwd = Some("/secret/work/repo".into());
            st.files.insert(file.into(), f);
            filtered_at(&st, &store, 1, 0, None, None, crate::util::parse_time_ms(ts).unwrap()/1000,
                &Drill { merge: true, ..Default::default() })
        };
        let original = report(&[(ts, 5)], "/secret/base.jsonl");
        let fork = report(&[(ts, 5), (ts, 5)], "/secret/fork.jsonl");
        let id = original["merge_rows"][0][25].as_str().unwrap();
        let parts = fork["merge_rows"][0][25].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().any(|p| p[0] == id));
        assert_ne!(parts[0][0], parts[1][0]);
        assert_eq!(fork["total"]["tokens"], 10);
        assert!(!fork.to_string().contains("/secret"));
        assert!(fork["sessions"][0]["id"].is_null());
    }

    #[test]
    fn merge_usage_old_hour_keeps_totals_without_inventing_event_ids() {
        let store = crate::store::Store::memory().unwrap();
        let mut st = State::default();
        st.files.insert("gone.jsonl".into(), FileState { agent: "claude".into(),
            rows: vec![serde_json::from_value(json!({"h":1,"m":"old","n":2,"i":7})).unwrap()], ..Default::default() });
        let r = filtered_at(&st, &store, 1, 0, None, None, 7200, &Drill { merge:true, ..Default::default() });
        assert_eq!(r["merge_rows"][0][13], 2);
        assert!(r["merge_rows"][0][25].is_null());
        assert_eq!(r["total"]["tokens"], 7);
    }

    #[test]
    fn browser_zone_uses_summer_midnight_even_when_viewed_in_winter() {
        let st = parsed_claude_state(&[
            ("2026-07-01T06:59:00Z", 1), ("2026-07-01T07:00:00Z", 2),
        ], "2026-12-19T10:00:00Z");
        let now = crate::util::parse_time_ms(&st.scanned_at).unwrap() / 1000;
        let store = crate::store::Store::memory().unwrap();
        let view = |zone| report_at(&st, &store, 1, -480, Some("2026-07-01"), Some(zone), now);
        let r = view("America/Los_Angeles");
        assert_eq!(r["comparison_offset"], -420);
        assert_eq!(r["hours"][0]["tokens"], 2);
        assert_eq!(r["prev"]["tokens"], 1);
        assert_eq!(view("Unknown/Zone")["prev"]["tokens"], 3);
    }

    #[test]
    fn local_midnight_splits_the_same_utc_hour_on_every_report_axis() {
        let st = parsed_claude_state(&[
            ("2026-10-21T18:10:00Z", 1), ("2026-10-21T18:20:00Z", 2),
            ("2026-10-21T18:45:00Z", 4), ("2026-10-21T19:25:00Z", 8),
            ("2026-10-22T18:10:00Z", 10), ("2026-10-22T18:20:00Z", 20),
            ("2026-10-22T18:45:00Z", 40), ("2026-10-22T19:25:00Z", 80),
        ], "2026-10-22T20:00:00Z");
        let now = crate::util::parse_time_ms(&st.scanned_at).unwrap()/1000;
        let store = crate::store::Store::memory().unwrap();
        for (tz, current, previous, first_hour, pair, before, from) in [
            // Capped at the last *completed local* hour at scan time; exclude live usage.
            (330, 120, 42, 120, 120, 12, "2026-10-22T18:30:00Z"),
            (345, 140, 24, 60, 60, 6, "2026-10-22T18:15:00Z"),
            (360, 150, 15, 70, 150, 15, "2026-10-22T18:00:00Z"),
        ] {
            let r = report_at(&st, &store, 7, tz, Some("2026-10-23"), None, now);
            assert_eq!(r["date"], "2026-10-23");
            for key in ["total","today"] { assert_eq!(r[key]["tokens"],current); }
            for axis in ["models","agents","accounts","providers","projects","sessions","days"] { assert_eq!(r[axis][0]["tokens"],current,"{tz} {axis}"); }
            assert_eq!(r["prev"]["tokens"],previous, "{tz}");
            assert_eq!(r["hours"][0]["tokens"],first_hour,"{tz}");
            assert_eq!(r["hours"].as_array().unwrap().iter().filter_map(|v|v["tokens"].as_u64()).sum::<u64>(),current);
            assert_eq!(r["change"]["from"], crate::util::parse_time_ms(from).unwrap()/1000);
            assert_eq!(r["change"]["tokens"]["current"], pair,"{tz}");
            assert_eq!(r["change"]["tokens"]["previous"], before,"{tz}");
            assert_eq!(r["coarse_time_requests"],0);
        }
    }

    #[test]
    fn exact_minute_boundary_in_negative_and_nonquarter_offsets() {
        let store = crate::store::Store::memory().unwrap();
        for (tz, before, after) in [
            (-210, "2026-10-23T03:29:59Z", "2026-10-23T03:30:00Z"),
            (317, "2026-10-22T18:42:59Z", "2026-10-22T18:43:00Z"),
            (345, "2026-10-22T18:14:59Z", "2026-10-22T18:15:00Z"),
        ] {
            let st = parsed_claude_state(&[(before,1),(after,2)], "2026-10-24T00:00:00Z");
            let now = crate::util::parse_time_ms(&st.scanned_at).unwrap()/1000;
            let r = report_at(&st,&store,30,tz,Some("2026-10-23"), None, now);
            assert_eq!(r["hours"][0]["tokens"],2);
            assert_eq!(r["prev"]["tokens"],1);
            assert_eq!(r["change"]["from"],crate::util::parse_time_ms(after).unwrap()/1000);
            assert_eq!(r["change"]["tokens"]["status"],"no_baseline");
        }
    }

    #[test]
    fn claude_timing_and_tokens_agree_across_fractional_zone_midnight() {
        let assistant = |ts, id, output| line(json!({"type":"assistant","timestamp":ts,
            "message":{"id":id,"model":"fixture","usage":{"output_tokens":output}}}));
        let prompt = |ts| line(json!({"type":"user","timestamp":ts,"message":{"content":"ask"}}));
        let text = format!("{}{}{}{}{}", prompt("2026-10-22T18:29:57Z"),
            assistant("2026-10-22T18:29:58Z","old",100), prompt("2026-10-22T18:30:00Z"),
            assistant("2026-10-22T18:30:01Z","new",20), line(json!({"type":"system",
                "subtype":"turn_duration","timestamp":"2026-10-22T18:30:02Z","durationMs":2000})));
        let parsed = parse_claude(&text, &HashSet::new(), &Owners::default(), "fixture", true);
        let file = FileState { agent:"claude".into(), rows:parsed.rows.into_values().collect(), v:PARSE_V, ..Default::default() };
        let scanned = "2026-10-22T20:00:00Z";
        let st = State { version:VERSION, scanned_at:scanned.into(), files:[("fixture.jsonl".into(),file)].into() };
        let now = crate::util::parse_time_ms(scanned).unwrap()/1000;
        let store = crate::store::Store::memory().unwrap();
        let r = report_at(&st,&store,1,330,Some("2026-10-23"), None, now);
        let config = &r["models"][0]["configs"][0];
        assert_eq!(config["timed_turns"], 1);
        assert_eq!(config["output_tps"], 10.0);
        for axis in ["projects", "models", "accounts", "agents"] {
            let group = Some(r[axis][0]["group"].as_str().unwrap().parse().unwrap());
            let select = |hour| filtered_at(&st, &store, 1, 330, Some("2026-10-23"), None, now, &Drill { hour: Some(hour), group, merge: false });
            assert_eq!(select(0)["sessions_by_requests"][0]["output"], 20);
            assert_eq!(select(1)["session_count"], 0);
        }
        assert_eq!(r["prev"]["output"],100);
        assert!(r["prev"]["output_tps"].is_null());
        for row in [&r["today"], &r["hours"][0]] {
            assert_eq!(row["output"],20);
            assert_eq!(row["output_tps"],10.0);
        }
    }

    #[test]
    fn older_utc_hours_are_retained_but_uncertain_local_pairs_never_compare() {
        let mut st = parsed_claude_state(&[("2026-10-21T18:45:00Z",1),("2026-10-22T18:45:00Z",2),
            ("2026-10-21T20:45:00Z",3),("2026-10-22T20:45:00Z",4)],"2026-10-23T03:00:00Z");
        let now = crate::util::parse_time_ms(&st.scanned_at).unwrap()/1000;
        let store = crate::store::Store::memory().unwrap();
        let coarse = json!({"h":minute_of("2026-10-22T18:00:00Z").unwrap()/60,"m":"legacy","n":3,"i":99});
        let old = serde_json::from_value::<Row>(coarse).unwrap();
        assert!(old.minute.is_none());
        st.files.insert("deleted.jsonl".into(),FileState{agent:"claude".into(),rows:vec![old],v:4,..Default::default()});
        let picked = |tz,day| report_at(&st,&store,1,tz,Some(day), None, now);
        let r = picked(330,"2026-10-23");
        assert_eq!(r["hours"][0]["agents"]["claude"]["time_uncertain_requests"],3);
        assert_eq!(r["days"][0]["agents"]["claude"]["time_uncertain_requests"],3);
        assert_eq!(r["hours"][2]["time_uncertain_requests"],0);
        assert_eq!(r["coarse_time_requests"],3); // Might fall inside, but original period attribution was previous.
        assert_eq!(r["total"]["tokens"],6);
        assert_eq!(r["prev"]["tokens"],103);
        assert_eq!(r["change"]["paired_hours"],1);
        assert_eq!(r["change"]["tokens"]["current"],4);
        assert_eq!(r["change"]["tokens"]["previous"],3);
        let integer = picked(360,"2026-10-23");
        assert_eq!(integer["coarse_time_requests"],0);
        assert_eq!(integer["total"]["tokens"],105);
        assert_eq!(integer["change"]["paired_hours"],2);
        assert_eq!(integer["change"]["tokens"]["current"],105);
        assert_eq!(picked(330,"2026-10-22")["hours"][23]["tokens"],99);
    }

    #[test]
    fn codex_and_agy_keep_minutes_and_cross_midnight_turns_are_timed_once() {
        let ts = ["2026-10-22T18:20:00Z","2026-10-22T18:45:00Z"];
        let mut text=line(json!({"type":"event_msg","payload":{"type":"task_started"}}));
        let mut agy=String::new();
        for (i, ts) in ts.iter().enumerate() {
            text += &line(json!({"timestamp":ts,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":i+1},"last_token_usage":{"output_tokens":5}}}}));
            agy += &line(json!({"type":"PLANNER_RESPONSE","created_at":ts,"step_index":i,"model":"m","input_tokens":1,"output_tokens":5}));
        }
        text += &line(json!({"type":"event_msg","payload":{"type":"task_complete","duration_ms":1000}}));
        let c=parse_codex(&text,&HashSet::new());
        let a=parse_agy(&agy,&HashSet::new(),"fixture",&Owners::default(),"fixture");
        for p in [&c, &a] {
            let mut r:Vec<_> = p.rows.values().collect(); r.sort_by_key(|r|r.utc_minute());
            assert_eq!(r.len(),2);
            let first=r[0].local_hours(330).0;
            let last=r[1].local_hours(330).0;
            assert_eq!(first.rem_euclid(24),23);
            assert_eq!(last,first+1);
            assert_eq!(r[0].o,5); assert_eq!(r[1].o,5);
        }
        let mut r:Vec<_> = c.rows.values().collect(); r.sort_by_key(|r|r.utc_minute());
        assert_eq!((r[0].timed_output,r[0].elapsed_ms),(0,0));
        assert_eq!((r[1].timed_output,r[1].elapsed_ms),(10,1000));
    }

    #[test]
    fn claude_dedupes_by_message() {
        let u = |out: u64| json!({ "input_tokens": 3, "output_tokens": out, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 50, "cache_creation": { "ephemeral_1h_input_tokens": 20 } });
        let mut s = String::new();
        s += &line(json!({ "type": "assistant", "timestamp": "2026-10-27T10:17:26.913Z", "requestId": "r1", "message": { "id": "m1", "model": "claude-opus-5-5", "usage": u(1) } }));
        s += &line(json!({ "type": "assistant", "timestamp": "2026-10-27T10:17:27.000Z", "requestId": "r1", "message": { "id": "m1", "model": "claude-opus-5-5", "usage": u(9) } }));
        s += &line(json!({ "type": "assistant", "timestamp": "2026-10-27T11:00:00Z", "requestId": "r2", "message": { "id": "m2", "model": "<synthetic>", "usage": u(1) } }));
        s += &line(json!({ "type": "user", "timestamp": "2026-10-27T11:00:00Z", "message": { "usage": u(1) } }));
        let p = parse_claude(&s, &HashSet::new(), &Owners::default(), "", true);
        assert_eq!(p.ids.len(), 1);
        let r = p.rows.values().next().unwrap();
        assert_eq!((r.i, r.o, r.cr, r.cw, r.c1, r.n), (3, 9, 100, 30, 20, 1));
        // 别的文件算过的不再算
        assert!(parse_claude(&s, &p.ids.iter().copied().collect(), &Owners::default(), "", true).rows.is_empty());
    }

    #[test]
    fn agy_planner_responses() {
        let text = [
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-11-20T03:18:18Z","content":"hi"}"#,
            r#"{"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-11-20T03:18:27Z","model":"gemini-4-hydrogen-medium","input_tokens":10463,"cache_read_tokens":0,"output_tokens":293}"#,
            r#"{"step_index":4,"type":"PLANNER_RESPONSE","created_at":"2026-11-20T03:18:33Z","model":"gemini-4-hydrogen-medium","input_tokens":2693,"cache_read_tokens":8409,"output_tokens":201}"#,
            r#"{"step_index":7,"type":"PLANNER_RESPONSE","created_at":"2026-11-20T04:01:00Z","model":"gemini-4-neon-xhigh","input_tokens":100,"cache_read_tokens":50,"output_tokens":7}"#,
        ]
        .join("\n");
        let p = parse_agy(&text, &HashSet::new(), "c1", &Owners::default(), "c1");
        assert_eq!(p.ids.len(), 3);
        let mut rows: Vec<&Row> = p.rows.values().collect();
        rows.sort_by(|a, b| (a.h, &a.m).cmp(&(b.h, &b.m)));
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].m.as_str(), rows[0].i, rows[0].cr, rows[0].o, rows[0].n), ("gemini-4-hydrogen", 13156, 8409, 494, 2));
        assert_eq!(rows[1].m, "gemini-4-neon");
        // 别的文件算过的不再算
        let again = parse_agy(&text, &p.ids.iter().copied().collect(), "c1", &Owners::default(), "c1");
        assert!(again.ids.is_empty() && again.rows.is_empty());
        assert_eq!(agy_model("gemini-3.8-flash-low"), "gemini-3.8-flash");
        assert_eq!(agy_model("claude-sonnet-5-5"), "claude-sonnet-5-5");
        let path = Path::new("/h/.gemini/antigravity-cli/brain/488a4f83-dbb6-4c18-8779-219710d25683/.system_generated/logs/transcript.jsonl");
        assert_eq!(agy_conv_of(path).as_deref(), Some("488a4f83-dbb6-4c18-8779-219710d25683"));
    }

    #[test]
    fn codex_skips_repeated_counts() {
        let tc = |ts: &str, total: u64, input: u64| {
            line(json!({ "timestamp": ts, "type": "event_msg", "payload": { "type": "token_count", "info": { "total_token_usage": { "total_tokens": total }, "last_token_usage": { "input_tokens": input, "cached_input_tokens": 40, "output_tokens": 7 } } } }))
        };
        let mut s = line(json!({ "timestamp": "2026-10-23T07:38:16Z", "type": "session_meta", "payload": { "model_provider": "looklook-ab12" } }));
        s += &line(json!({ "timestamp": "2026-10-23T07:38:28Z", "type": "turn_context", "payload": { "model": "glm-5.3" } }));
        s += &tc("2026-10-23T07:40:00Z", 100, 50);
        s += &tc("2026-10-23T07:40:01Z", 100, 50);
        s += &line(json!({ "timestamp": "2026-10-23T07:41:00Z", "type": "event_msg", "payload": { "type": "token_count", "info": null } }));
        s += &tc("2026-10-23T08:01:00Z", 200, 60);
        let p = parse_codex(&s, &HashSet::new());
        assert_eq!(p.provider.as_deref(), Some("looklook-ab12"));
        assert_eq!(p.ids.len(), 2);
        let mut rows: Vec<&Row> = p.rows.values().collect();
        rows.sort_by_key(|r| r.h);
        assert_eq!((rows[0].m.as_str(), rows[0].i, rows[0].cr, rows[0].o), ("glm-5.3", 10, 40, 7));
        assert_eq!(rows[1].i, 20);
    }

    fn codex_count(input: u64, read: u64, write: Option<u64>) -> String {
        let mut usage = json!({ "input_tokens": input, "cached_input_tokens": read, "output_tokens": 300 });
        if let Some(write) = write { usage["cache_write_input_tokens"] = json!(write); }
        line(json!({ "timestamp": "2026-10-23T07:40:00Z", "type": "event_msg", "payload": {
            "type": "token_count", "info": { "total_token_usage": { "total_tokens": input + 300 }, "last_token_usage": usage }
        }}))
    }

    #[test]
    fn codex_inclusive_input_reaches_report_once() {
        for (input, read, write, expected) in [
            (12_000, 4_000, Some(7_000), [1_000, 4_000, 7_000]),
            (12_000, 4_000, Some(0), [8_000, 4_000, 0]),
            (12_000, 4_000, None, [8_000, 4_000, 0]),
            (12_000, 4_000, Some(u64::MAX), [0, 4_000, 8_000]),
            (12_000, u64::MAX, Some(7_000), [0, 12_000, 0]),
        ] {
            let parsed = parse_codex(&codex_count(input, read, write), &HashSet::new());
            let row = parsed.rows.values().next().unwrap();
            let mut sum = Sum::default();
            sum.add(row, None);
            let view = sum.view();
            for (field, want) in ["input", "cache_read", "cache_write"].into_iter().zip(expected) {
                assert_eq!(view[field], want);
            }
            assert_eq!(view["tokens"], 12_300);
            assert_eq!(view["output"], 300);
            assert_eq!(view["requests"], 1);
        }
    }

    #[test]
    fn codex_refresh_replaces_old_buckets_but_preserves_history_without_logs() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("rollout-live.jsonl");
        let missing = dir.path().join("rollout-removed.jsonl");
        let other = dir.path().join("claude.jsonl");
        // A 99k prompt used to cross the 100k price tier when 7k writes were added twice.
        std::fs::write(&live, codex_count(99_000, 4_000, Some(7_000))).unwrap();
        std::fs::write(&other, "").unwrap();
        let cached = |path: &Path, agent: &str| {
            let meta = std::fs::metadata(path).unwrap();
            FileState {
                agent: agent.into(), len: meta.len(), mtime: mtime_of(&meta), v: 4,
                rows: vec![Row { i: 95_000, cr: 4_000, cw: 7_000, o: 300, n: 1, x: 100, ..Default::default() }],
                ..Default::default()
            }
        };
        let key = |p: &Path| p.to_string_lossy().into_owned();
        let mut st = State { version: VERSION, ..Default::default() };
        let mut codex_v5 = cached(&live, "codex");
        codex_v5.v = 5; // The previous cache-math release still had whole-hour rows.
        st.files.insert(key(&live), codex_v5);
        st.files.insert(key(&missing), cached(&live, "codex"));
        let mut up_to_date = cached(&other, "claude");
        up_to_date.v = PARSE_V;
        st.files.insert(key(&other), up_to_date);
        let paths = || vec![(live.clone(), "codex"), (other.clone(), "claude")];
        let owners = Owners::default();
        assert_eq!(refresh_files(&mut st, paths(), &owners), 1);
        let current = &st.files[&key(&live)];
        let row = &current.rows[0];
        assert_eq!((current.v, row.i, row.cr, row.cw, row.x, row.n), (PARSE_V, 88_000, 4_000, 7_000, 0, 1));
        for (retained, version) in [(&missing, 4), (&other, PARSE_V)] {
            let f = &st.files[&key(retained)];
            assert_eq!((f.v, f.rows[0].i, f.rows[0].x), (version, 95_000, 100));
        }
        assert_eq!(refresh_files(&mut st, paths(), &owners), 0);
    }

    /// 端到端：扫本机真实的会话记录，用 models.dev 的价格算一遍（不联网：价格从文件读）。
    /// `USAGE_E2E_PRICING=<models.dev 的 api.json> cargo test real_scan -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_scan() {
        let raw: Value = serde_json::from_slice(&std::fs::read(std::env::var("USAGE_E2E_PRICING").unwrap()).unwrap()).unwrap();
        crate::pricing::set_for_test(crate::pricing::parse_for_test(&raw));
        let home = std::env::temp_dir().join(format!("ll-usage-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let store = crate::store::Store::open(&home.join("t.db")).unwrap();
        let t = std::time::Instant::now();
        scan_blocking(&home, &store);
        let first = t.elapsed();
        let t = std::time::Instant::now();
        scan_blocking(&home, &store);
        let r = report(&store, 30, 480, None, None);
        println!("首次 {first:?}，再扫 {:?}；文件 {}", t.elapsed(), STATE.lock().unwrap().as_ref().unwrap().files.len());
        println!("合计 {}\n今天 {}", r["total"], r["today"]);
        for m in r["models"].as_array().unwrap().iter().take(12) {
            println!("{} {} tokens={} cost={} 价格={}", m["agent"], m["model"], m["tokens"], m["cost"], m["price_from"]);
        }
        println!("上一段 {}\n工具 {}", r["prev"], r["agents"]);
        for p in r["projects"].as_array().unwrap().iter().take(8) {
            println!("项目 {} 会话={} cost={}", p["dir"], p["sessions"], p["cost"]);
        }
        for s in r["sessions"].as_array().unwrap().iter().take(8) {
            println!("会话 {} {} {} {} cost={}", s["agent"], s["title"], s["dir"], s["last"], s["cost"]);
        }
        if let Ok(out) = std::env::var("USAGE_E2E_OUT") {
            std::fs::write(out, r.to_string()).unwrap();
        }
        println!("今天每小时 {}", r["hours"].as_array().unwrap().iter().map(|h| h["tokens"].to_string()).collect::<Vec<_>>().join(","));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn reads_zstd_rollouts() {
        let dir = std::env::temp_dir().join(format!("ll-usage-zst-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = b"{\"type\":\"session_meta\"}\n".repeat(50);
        let plain = dir.join("rollout-a.jsonl");
        std::fs::write(&plain, &text).unwrap();
        let zst = dir.join("rollout-b.jsonl.zst");
        std::fs::write(&zst, ruzstd::encoding::compress_to_vec(text.as_slice(), ruzstd::encoding::CompressionLevel::Fastest)).unwrap();
        assert_eq!(crate::history::read_log(&plain).unwrap(), text);
        assert_eq!(crate::history::read_log(&zst).unwrap(), text);
        // 压到一半（不完整）的读不出来，这次跳过
        std::fs::write(&zst, &std::fs::read(&zst).unwrap()[..8]).unwrap();
        assert!(crate::history::read_log(&zst).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_cwd_and_title() {
        let u = json!({ "input_tokens": 1, "output_tokens": 2 });
        let mut s = line(json!({ "type": "ai-title", "aiTitle": "旧标题" }));
        s += &line(json!({ "type": "assistant", "cwd": "/w/app", "timestamp": "2026-10-27T10:00:00Z", "requestId": "r", "message": { "id": "m", "model": "claude-opus-5-5", "usage": u } }));
        s += &line(json!({ "type": "ai-title", "aiTitle": "新标题" }));
        let p = parse_claude(&s, &HashSet::new(), &Owners::default(), "", true);
        assert_eq!((p.cwd.as_deref(), p.title.as_deref()), (Some("/w/app"), Some("新标题")));
        s += &line(json!({ "type": "custom-title", "customTitle": "改过的名字" }));
        assert_eq!(parse_claude(&s, &HashSet::new(), &Owners::default(), "", true).title.as_deref(), Some("改过的名字"), "/rename 起的优先");
        let c = line(json!({ "timestamp": "2026-10-23T07:38:16Z", "type": "session_meta", "payload": { "id": "abc-1", "cwd": "/w/x", "model_provider": "openai" } }));
        let p = parse_codex(&c, &HashSet::new());
        assert_eq!((p.cwd.as_deref(), p.sid.as_deref()), (Some("/w/x"), Some("abc-1")));
    }

    #[test]
    fn codex_model_speed_excludes_merged_tool_intervals() {
        let mut text = String::new();
        // Turn 1: 10s total; parallel overlapping tool calls [2..5] + [4..7] => 5s union; 100 tok / 5s = 20 tok/s
        // Also includes a synthetic function_call_output without call_id (must be ignored).
        text += &line(json!({"timestamp":"2026-12-21T03:00:00Z","type":"event_msg","payload":{"type":"task_started"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:02Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:04Z","type":"response_item","payload":{"type":"function_call","call_id":"c2"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:05Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:06Z","type":"response_item","payload":{"type":"function_call_output","name":"goal_objective"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:07Z","type":"response_item","payload":{"type":"function_call_output","call_id":"c2"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:07Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":500},"last_token_usage":{"input_tokens":450,"output_tokens":50}}}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:10Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1000},"last_token_usage":{"input_tokens":450,"output_tokens":50}}}}));
        text += &line(json!({"timestamp":"2026-12-21T03:00:10Z","type":"event_msg","payload":{"type":"task_complete","duration_ms":10_000}}));
        // Turn 2: no tool calls, 4s total, 80 tok => model_tps == output_tps == 20 tok/s
        text += &line(json!({"timestamp":"2026-12-21T03:01:00Z","type":"event_msg","payload":{"type":"task_started"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:01:04Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1500},"last_token_usage":{"input_tokens":420,"output_tokens":80}}}}));
        text += &line(json!({"timestamp":"2026-12-21T03:01:04Z","type":"event_msg","payload":{"type":"task_complete","duration_ms":4_000}}));
        // Turn 3: anomalous tool span >= duration_ms => keep output_tps, omit model_tps sample
        text += &line(json!({"timestamp":"2026-12-21T03:02:00Z","type":"event_msg","payload":{"type":"task_started"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:02:00Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"c3"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:02:05Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c3"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:02:05Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":2000},"last_token_usage":{"input_tokens":400,"output_tokens":20}}}}));
        text += &line(json!({"timestamp":"2026-12-21T03:02:05Z","type":"event_msg","payload":{"type":"task_complete","duration_ms":3_000}}));
        // Turn 4: unmatched pending call => keep output_tps, omit model_tps sample
        text += &line(json!({"timestamp":"2026-12-21T03:03:00Z","type":"event_msg","payload":{"type":"task_started"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:03:01Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"orphan"}}));
        text += &line(json!({"timestamp":"2026-12-21T03:03:03Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":2500},"last_token_usage":{"input_tokens":400,"output_tokens":30}}}}));
        text += &line(json!({"timestamp":"2026-12-21T03:03:03Z","type":"event_msg","payload":{"type":"task_complete","duration_ms":3_000}}));

        let parsed = parse_codex(&text, &HashSet::new());
        let mut sum = Sum::default();
        for row in parsed.rows.values() {
            sum.add(row, None);
        }
        let v = sum.view();
        // Total across all 4 turns: (100 + 80 + 20 + 30) = 230 tok / 20s = 11.5
        assert_eq!(v["output_tps"], 11.5);
        // Model subset (turns 1 + 2): (100 + 80) = 180 tok / (5s + 4s) = 20.0
        assert_eq!(v["model_tps"], 20.0);
        // Tool share on turns 1 + 2: 5s / (9s + 5s) = 5 / 14
        assert!((v["tool_share"].as_f64().unwrap() - (5.0 / 14.0)).abs() < 1e-9);
        // Avg non-tool req time on turns 1 + 2: 9000ms / 3 reqs = 3000ms
        assert_eq!(v["avg_req_ms"], 3000.0);

        // Mixing a legacy row (no model_turns) preserves model_tps strictly from new turns
        let now_h = minute_of("2026-12-21T03:00:00Z").unwrap() / 60;
        let mut rows: Vec<Row> = parsed.rows.into_values().collect();
        rows.push(Row { h: now_h, minute: Some(5), m: "unknown".into(), o: 100, n: 1, timed_output: 100, elapsed_ms: 10_000, timed_turns: 1, ..Default::default() });
        let st = State {
            version: VERSION,
            scanned_at: "2026-12-21T04:00:00Z".into(),
            files: [("codex.jsonl".into(), FileState { agent: "codex".into(), provider: Some("openai".into()), rows, v: PARSE_V, ..Default::default() })].into(),
        };
        let store = crate::store::Store::memory().unwrap();
        let now = crate::util::parse_time_ms(&st.scanned_at).unwrap() / 1000;
        let r = report_at(&st, &store, 1, 0, Some("2026-12-21"), None, now);
        let cfg = &r["models"][0]["configs"][0];
        assert_eq!(cfg["timed_turns"], 5);
        assert_eq!(cfg["model_turns"], 2);
        assert_eq!(cfg["model_tps"], 20.0);
        assert_eq!(cfg["output_tps"], 11.0); // 330 / 30s
        assert!((cfg["tool_share"].as_f64().unwrap() - (5.0 / 14.0)).abs() < 1e-9);
        assert_eq!(cfg["avg_req_ms"], 3000.0);

        // Forked turn where `seen` skips an earlier request omits model_tps for that turn
        let seen_id = fingerprint(&["2026-12-21T03:00:07Z", "500"]);
        let forked = parse_codex(&text, &HashSet::from([seen_id]));
        let fv = usage_view(forked);
        // Only turn 2 enters model_tps now (80 tok / 4s = 20, tool_share = 0)
        assert_eq!(fv["model_tps"], 20.0);
        assert_eq!(fv["tool_share"], 0.0);
        assert_eq!(fv["avg_req_ms"], 4000.0);
    }

    #[test]
    fn output_speed_is_weighted_by_completed_time_only() {
        let mut text = String::new();
        for (i, output, duration) in [(1, 60, 2_000), (2, 20, 6_000), (3, 500, 0)] {
            text += &line(json!({"type":"event_msg","payload":{"type":"task_started"}}));
            text += &line(json!({"timestamp":format!("2026-12-15T10:00:0{i}Z"),"type":"event_msg","payload":{"type":"token_count",
                "info":{"total_token_usage":{"total_tokens":i*1000},"last_token_usage":{"input_tokens":400,"output_tokens":output}}}}));
            text += &line(json!({"type":"event_msg","payload":{"type":"task_complete","duration_ms":duration}}));
        }
        let data = parse_codex(&text, &HashSet::new());
        let mut sum = Sum::default();
        for row in data.rows.values() { sum.add(row, Some(0.0)); }
        let mut total = Sum::default();
        total.merge(&sum);
        assert_eq!(total.view()["output"], 580);
        assert_eq!(total.view()["output_tps"], 10.0);
        assert!(Sum::default().view()["output_tps"].is_null());
    }

    #[test]
    fn claude_and_agy_speed_ignore_idle_time_and_duplicate_responses() {
        let store = crate::store::Store::memory().unwrap();
        let ts = "2026-12-15T10:00:01Z";
        let at = crate::util::parse_time_ms(ts).unwrap();
        note_turn(&store, "agy", "x", at - 1000, at + 1000);
        let owners = Owners::load(&store);
        let msg = line(json!({"type":"assistant","timestamp":ts,"message":{"id":"1","model":"opus","usage":{"output_tokens":30}}}));
        let claude = parse_claude(&format!("{msg}{msg}{}", line(json!({"type":"system","subtype":"turn_duration","durationMs":2000,"timestamp":"2026-12-15T10:00:02Z"}))), &HashSet::new(), &owners, "x", true);
        let agy = parse_agy(&line(json!({"step_index":1,"created_at":ts,"model":"gemini","output_tokens":30,"input_tokens":400})), &HashSet::new(), "x", &owners, "x");
        for parsed in [claude, agy] {
            let row = parsed.rows.values().next().unwrap();
            assert_eq!((row.timed_output, row.elapsed_ms), (30,2000));
        }
    }

    fn usage_view(parsed: Parsed) -> Value {
        let mut sum = Sum::default();
        for row in parsed.rows.values() {
            sum.add(row, None);
        }
        sum.view()
    }

    #[test]
    fn claude_speed_does_not_borrow_duration_from_next_turn() {
        let msg = |i: u32, minute: &str, output: u64| line(json!({
            "type":"assistant", "timestamp":format!("2026-12-15T10:{minute}:01Z"),
            "message":{"id":format!("msg-{i}"),"model":"opus","usage":{"output_tokens":output}}
        }));
        let prompt = |minute: &str| line(json!({"type":"user","timestamp":format!("2026-12-15T10:{minute}:00Z"),
            "message":{"content":"ask"}}));
        let finish = |minute: &str, duration: u64| line(json!({
            "type":"system","subtype":"turn_duration","durationMs":duration,
            "timestamp":format!("2026-12-15T10:{minute}:02Z")
        }));
        let tool_result = line(json!({"type":"user","message":{"content":[{"type":"tool_result","content":"result"}]}}));
        let mixed = format!("{}{}{}{}{}{}{}", prompt("00"), msg(1,"00",30), tool_result,
            msg(1,"00",100), prompt("15"), msg(2,"15",20), finish("15",2000));
        let owners = Owners::default();
        let v = usage_view(parse_claude(&mixed, &HashSet::new(), &owners, "x", true));
        assert_eq!(v["output"], 120);
        assert_eq!(v["requests"], 2);
        assert_eq!(v["output_tps"], 10.0); // 20 / 2，旧算法为 120 / 2。
        let wide = format!("{}{}{}{}{}", prompt("00"), msg(1,"00",100), prompt("15"), msg(2,"15",20), finish("15",902000));
        let v = usage_view(parse_claude(&wide, &HashSet::new(), &owners, "x", true));
        assert_eq!(v["output_tps"], 20.0 / 902.0); // 即使时间窗跨过前一轮，也不挪用前一轮产出。

        let store = crate::store::Store::memory().unwrap();
        let t = crate::util::parse_time_ms("2026-12-15T10:00:00Z").unwrap();
        note_turn(&store, "claude", "x", t, t + 5000);
        note_turn(&store, "claude", "x", t + 899_500, t + 905_000);
        let owners = Owners::load(&store);
        let v = usage_view(parse_claude(&mixed, &HashSet::new(), &owners, "x", true));
        assert_eq!(v["output_tps"], 120.0 / 7.0); // 5 秒备用 + 2 秒原生；不叠加重叠的备用区间。
        let child = usage_view(parse_claude(&mixed, &HashSet::new(), &owners, "x", false));
        assert_eq!(child["output_tps"], 10.0); // 子代理不能借用父对话的 5 秒。
        let missing_native_timestamp = format!("{}{}{}", prompt("00"), msg(1,"00",100),
            line(json!({"type":"system","subtype":"turn_duration","durationMs":2000})));
        let v = usage_view(parse_claude(&missing_native_timestamp, &HashSet::new(), &owners, "x", true));
        assert_eq!(v["output_tps"], 20.0); // 缺结束时间可用有明确边界的备用记录。
        let v = usage_view(parse_claude(&missing_native_timestamp, &HashSet::new(), &Owners::default(), "x", true));
        assert!(v["output_tps"].is_null());

        for late_tokens in [10, 100, 110] {
            let late_duplicate = format!("{}{}{}{}{}{}", prompt("00"), msg(1,"00",100),
                prompt("15"), msg(1,"15",late_tokens), msg(2,"15",20), finish("15",2000));
            let v = usage_view(parse_claude(&late_duplicate, &HashSet::new(), &Owners::default(), "x", true));
            assert_eq!(v["output"], 100.max(late_tokens) + 20);
            assert_eq!(v["requests"], 2);
            assert_eq!(v["output_tps"], 10.0);
        }
        let duplicate_finish = format!("{mixed}{}{}", prompt("16"), finish("15",2000));
        assert_eq!(usage_view(parse_claude(&duplicate_finish, &HashSet::new(), &Owners::default(), "x", true))["output_tps"], 10.0);
        let native = format!("{}{}{}{}{}", prompt("00"), msg(1,"00",100), tool_result, msg(2,"00",20), finish("00",2000));
        assert_eq!(usage_view(parse_claude(&native, &HashSet::new(), &Owners::default(), "x", true))["output_tps"], 60.0);
        let overlapping_native = format!("{mixed}{}", line(json!({
            "type":"system","subtype":"turn_duration","durationMs":2000,"timestamp":"2026-12-15T10:15:03Z"
        })));
        assert!(usage_view(parse_claude(&overlapping_native, &HashSet::new(), &Owners::default(), "x", true))["output_tps"].is_null());
        note_turn(&store, "claude", "x", t + 500, t + 4500);
        let owners = Owners::load(&store);
        assert_eq!(usage_view(parse_claude(&mixed, &HashSet::new(), &owners, "x", true))["output_tps"], 10.0);
    }

    #[test]
    fn agy_counts_identical_steps_once_per_file_and_for_speed() {
        let start = crate::util::parse_time_ms("2026-12-15T10:00:00Z").unwrap();
        let store = crate::store::Store::memory().unwrap();
        note_turn(&store, "agy", "x", start, start + 2000);
        let owners = Owners::load(&store);
        let step = |i| line(json!({
            "step_index":i,"model":"gemini","input_tokens":400,"output_tokens":30,"created_at":"2026-12-15T10:00:01Z"
        }));
        let duplicate = format!("{}{}", step(1), step(1));
        let v = usage_view(parse_agy(&duplicate, &HashSet::new(), "x", &owners, "x"));
        assert_eq!(v["requests"], 1);
        assert_eq!(v["tokens"], 430);
        assert_eq!(v["output_tps"], 15.0);
        let distinct_steps = format!("{}{}", step(1), step(2));
        let v = usage_view(parse_agy(&distinct_steps, &HashSet::new(), "x", &owners, "x"));
        assert_eq!(v["requests"], 2);
        assert_eq!(v["tokens"], 860);
        assert_eq!(v["output_tps"], 30.0);

        let missing_step = |o| line(json!({
            "model":"gemini","input_tokens":400,"output_tokens":o,"created_at":"2026-12-15T10:00:01Z"
        }));
        let malformed = format!("{}{}{}", missing_step(30), missing_step(30), missing_step(40));
        let v = usage_view(parse_agy(&malformed, &HashSet::new(), "x", &owners, "x"));
        assert_eq!(v["requests"], 2); // 只跳过完全相同的行。
        assert_eq!(v["tokens"], 870);
        let mut old = HashSet::new();
        old.insert(fingerprint(&["x","null","2026-12-15T10:00:01Z"]));
        assert!(parse_agy(&malformed, &old, "x", &owners, "x").rows.is_empty());
    }

    #[test]
    fn changed_claude_and_agy_log_parsers_refresh_old_versions_without_dropping_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude.jsonl");
        let agy = dir.path().join("transcript.jsonl");
        let missing = dir.path().join("missing.jsonl");
        std::fs::write(&claude, "").unwrap();
        std::fs::write(&agy, "").unwrap();
        let mut st = State { version: VERSION, ..Default::default() };
        let cached = |p: &Path, agent: &str| {
            let m = std::fs::metadata(p).unwrap();
            FileState { len: m.len(), mtime: mtime_of(&m), v: 4, agent: agent.into(),
                rows: vec![Row { i: 10, n: 1, ..Default::default() }], ..Default::default() }
        };
        let mut tz_candidate = cached(&claude, "claude");
        tz_candidate.v = 6;
        for (path, file) in [(&claude, tz_candidate), (&agy, cached(&agy, "agy")), (&missing, cached(&agy, "agy"))] {
            st.files.insert(path.to_string_lossy().into_owned(), file);
        }
        let paths = || vec![(claude.clone(),"claude"),(agy.clone(),"agy"),(missing.clone(),"agy")];
        assert_eq!(refresh_files(&mut st, paths(), &Owners::default()), 2);
        for path in [&claude, &agy] {
            let f = &st.files[path.to_string_lossy().as_ref()];
            assert_eq!(f.v, PARSE_V);
            assert!(f.rows.is_empty());
        }
        let old = &st.files[missing.to_string_lossy().as_ref()];
        assert_eq!(old.v, 4);
        assert_eq!(old.rows[0].i, 10);
        assert_eq!(refresh_files(&mut st, paths(), &Owners::default()), 0);
    }

    #[test]
    fn codex_context_full_marker_is_not_priced_or_counted_as_model_usage() {
        let u = |input, output, total| json!({
            "input_tokens":input,"output_tokens":output,"total_tokens":total,
            "cached_input_tokens":0,"cache_write_input_tokens":0,"reasoning_output_tokens":0
        });
        let event = |s, total, usage| line(json!({
            "type":"event_msg","timestamp":format!("2026-12-15T10:00:0{s}Z"),"payload":{
                "type":"token_count","info":{"model_context_window":1000,"total_token_usage":total,"last_token_usage":usage}
            }
        }));
        let real = event(1,u(80,20,100),u(80,20,100));
        let marker = event(2,u(0,0,1000),u(0,0,900));
        let v = usage_view(parse_codex(&format!("{real}{marker}"), &HashSet::new()));
        assert_eq!(v["requests"], 1);
        assert_eq!(v["tokens"], 100);
        // The next real request can have zero output and the exact cumulative total of the preceding marker.
        let no_output = event(3,u(980,20,1000),u(900,0,900));
        let v = usage_view(parse_codex(&format!("{real}{marker}{no_output}"), &HashSet::new()));
        assert_eq!(v["requests"], 2);
        assert_eq!(v["tokens"], 1000);
        let zero_usage = event(1,u(0,0,0),u(0,0,0));
        assert_eq!(usage_view(parse_codex(&zero_usage, &HashSet::new()))["requests"], 1);
    }

    #[test]
    fn micro_cost_preserves_exact_numbers_and_ranks_ahead_of_free_and_unknown() {
        let priced = |id: &str, n, cost| {
            let mut sum = Sum::default();
            sum.add(&Row { n: 1, i: n, ..Default::default() }, cost);
            let mut v = sum.view();
            v["id"] = json!(id);
            v
        };
        let low = priced("low", 10, Some(0.000_001));
        let high = priced("high", 1, Some(0.000_002));
        let free = priced("free", 100, Some(0.0));
        let unknown = priced("unknown", 1000, None);
        assert_eq!(low["cost"], 0.000_001);
        assert_eq!(high["cost"], 0.000_002);
        assert_eq!(free["priced_requests"], 1);
        assert_eq!(unknown["priced_requests"], 0);
        let mut partial = Sum::default();
        partial.add(&Row { n: 1, ..Default::default() }, Some(0.000_031));
        partial.add(&Row { n: 1, ..Default::default() }, None);
        assert_eq!(partial.view()["cost"], 0.000_031);
        assert_eq!(partial.view()["priced_requests"], 1);
        assert_eq!(partial.view()["requests"], 2);
        let (ranked, _) = session_leaders(vec![free, unknown, low, high], 4);
        assert_eq!(ranked.iter().map(|v| v["id"].as_str().unwrap()).collect::<Vec<_>>(), ["high","low","free","unknown"]);
    }

    #[test]
    fn shared_log_switch_in_one_hour_preserves_owners_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.db");
        let start = crate::util::parse_time_ms("2026-12-15T10:00:00Z").unwrap();
        {
            let store = crate::store::Store::open(&file).unwrap();
            remember_owner(&store, "thread", "claude:second", Some("claude:first"), start + 30000).unwrap();
            remember_owner(&store, "thread", "agy:first", None, start).unwrap();
            remember_owner(&store, "thread", "agy:second", Some("agy:first"), start + 30000).unwrap();
        }
        let store = crate::store::Store::open(&file).unwrap();
        let owners = Owners::load(&store);
        assert_eq!(owners.account("agy", "thread", start - 1), "unknown");
        assert_eq!(owners.account("agy", "thread", start + 30000), "agy:second");
        let mut agy = String::new();
        let mut claude = String::new();
        for (step, seconds) in [(1, 10), (2, 40)] {
            let ts = format!("2026-12-15T10:00:{seconds}Z");
            agy += &line(json!({"created_at":ts,"model":"gemini","step_index":step,"input_tokens":step*100}));
            claude += &line(json!({"timestamp":ts,"type":"assistant","message":{"id":format!("m{step}"),"model":"opus","usage":{"input_tokens":step*100}}}));
        }
        let seen = HashSet::new();
        let a = parse_agy(&agy, &seen, "child", &owners, "thread");
        let c = parse_claude(&claude, &seen, &owners, "thread", true);
        for (agent, parsed) in [("agy", a), ("claude", c)] {
            assert_eq!(parsed.rows.len(), 2);
            let totals: HashMap<_, _> = parsed.rows.into_values().map(|r| (r.account.unwrap(), r.i)).collect();
            assert_eq!(totals[&format!("{agent}:first")], 100);
            assert_eq!(totals[&format!("{agent}:second")], 200);
        }
    }

    #[test]
    fn codex_copies_keep_original_account_and_provider() {
        let mut owners = Owners::default();
        let copy = "/tmp/codex-accounts/second/sessions/a.jsonl";
        let mut file = FileState { agent: "codex".into(), provider: Some("openai".into()), sid: Some("t".into()), ..Default::default() };
        assert_eq!(codex_account(&owners, copy, &file), "codex:second");
        owners.indexed.insert("codex:t".into(), "codex:first".into());
        assert_eq!(codex_account(&owners, copy, &file), "codex:first");
        file.provider = Some("looklook-local".into());
        assert_eq!(codex_account(&owners, copy, &file), "looklook-local");
    }

    #[test]
    fn priced_coverage_survives_aggregation_and_free_prices() {
        let mut paid = Sum::default();
        paid.add(&Row { n: 2, ..Default::default() }, Some(0.0));
        let mut missing = Sum::default();
        missing.add(&Row { n: 3, ..Default::default() }, None);
        missing.merge(&paid);
        assert_eq!(missing.view()["priced_requests"], 2);
        assert_eq!(missing.view()["requests"], 5);
        assert_eq!(paid.view()["priced_requests"], 2);
    }

    #[test]
    fn token_leaders_are_selected_before_truncation() {
        let rows = vec![
            json!({"id":"a","tokens":1000,"cost":0,"priced_requests":0}),
            json!({"id":"b","tokens":9,"cost":20,"priced_requests":1}),
        ];
        let (price, tokens) = session_leaders(rows, 1);
        assert_eq!(price[0]["id"], "b");
        assert_eq!(tokens[0]["id"], "a");
    }

    #[test]
    fn known_zero_price_survives_cost_shortlist_truncation() {
        let mut rows: Vec<_> = (0..60)
            .map(|i| json!({"id":format!("unknown-{i}"),"tokens":1_000+i,"cost":0,"priced_requests":0}))
            .collect();
        rows.push(json!({"id":"zero","tokens":5,"cost":0,"priced_requests":1}));
        rows.push(json!({"id":"paid","tokens":4,"cost":0.25,"priced_requests":1}));

        let (ranked_by_cost, ranked_by_tokens) = session_leaders(rows, 50);
        assert_eq!(ranked_by_cost.len(), 50);
        assert_eq!(ranked_by_cost[0]["id"], "paid");
        assert_eq!(ranked_by_cost[1]["id"], "zero");
        assert_eq!(ranked_by_cost[2]["id"], "unknown-59");
        assert_eq!(ranked_by_tokens.len(), 50);
        assert_eq!(ranked_by_tokens[0]["id"], "unknown-59");
        assert!(ranked_by_tokens.iter().all(|row| row["priced_requests"] == 0));
    }

    #[test]
    fn report_groups() {
        let now_h = time::OffsetDateTime::now_utc().unix_timestamp().div_euclid(3600);
        let row = |h: i64, o: u64| Row { h, m: "m1".into(), o, n: 1, ..Default::default() };
        let id = "e7256753-67bc-473c-89c9-63df2a292e33";
        let file = |rows: Vec<Row>, cwd: &str, title: Option<&str>| FileState { agent: "claude".into(), rows, v: PARSE_V, cwd: Some(cwd.into()), title: title.map(String::from), ..Default::default() };
        let mut st = State { version: VERSION, ..Default::default() };
        st.files.insert(format!("/p/-w-a/{id}.jsonl"), file(vec![row(now_h, 10), row(now_h - 24 * 10, 5)], "/w/a", Some("修登录")));
        st.files.insert(format!("/p/-w-a/{id}/subagents/agent-1.jsonl"), file(vec![row(now_h, 3)], "/w/a", None));
        st.files.insert("/p/-w-b/x.jsonl".into(), file(vec![row(now_h, 1)], "/w/b/", None));
        *STATE.lock().unwrap() = Some(st);
        let home = std::env::temp_dir().join(format!("ll-usage-rep-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let store = crate::store::Store::open(&home.join("t.db")).unwrap();
        let r = report(&store, 7, 0, None, None);
        *STATE.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!((r["total"]["output"].as_u64(), r["prev"]["output"].as_u64(), r["today"]["output"].as_u64()), (Some(14), Some(5), Some(14)));
        assert_eq!(r["accounts"][0]["kind"], "unknown");
        assert_eq!(r["providers"][0]["output"], 14);
        let hours = r["hours"].as_array().unwrap();
        assert_eq!(hours.last().unwrap()["output"], 14, "这个小时的用量");
        let projects = r["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!((projects[0]["dir"].as_str(), projects[0]["output"].as_u64(), projects[0]["sessions"].as_u64()), (Some("/w/a"), Some(13), Some(1)));
        let sessions = r["sessions"].as_array().unwrap();
        assert_eq!((sessions[0]["id"].as_str(), sessions[0]["title"].as_str(), sessions[0]["output"].as_u64()), (Some(id), Some("修登录"), Some(13)));
        assert!(sessions[1]["id"].is_null(), "认不出会话号的不给号");
        assert_eq!((r["agents"][0]["agent"].as_str(), r["agents"][0]["sessions"].as_u64()), (Some("claude"), Some(2)));
    }

    #[test]
    fn claude_conv_from_path() {
        let id = "e7256753-67bc-473c-89c9-63df2a292e33";
        assert_eq!(claude_conv_of(&format!("/h/.claude/projects/-w/{id}.jsonl")).as_deref(), Some(id));
        assert_eq!(claude_conv_of(&format!("/h/.claude/projects/-w/{id}/subagents/agent-a1b2c3.jsonl")).as_deref(), Some(id));
        assert_eq!(claude_conv_of("/h/.claude/projects/-w/notes.jsonl"), None);
    }

    #[test]
    fn report_price_cache_keeps_provider_hints_misses_and_rate_tiers_distinct() {
        let catalog = crate::pricing::parse_for_test(&json!({
            "openai": {"models": {
                "same": {"cost": {"input": 2, "context_over_200k": {"above": 200_000, "input": 8}}},
                "zero": {"cost": {"input": 0, "output": 0}}
            }},
            "google": {"models": {"same": {"cost": {"input": 5}}}},
            "anthropic": {"models": {"claude-opus-4-8": {"cost": {"input": 10}}}}
        }));
        let mut memo = ReportPrices::default();
        for (hint, model, provider) in [
            (Some("openai"), "same", Some("openai")),
            (Some("google"), "same", Some("google")),
            (None, "same", Some("openai")),
            (Some("openai"), "zero", Some("openai")),
            (None, "not-priced", None),
            (Some("anthropic"), "claude-opus-6", Some("anthropic~")),
        ] {
            let expected = crate::pricing::price(&catalog, hint, model)
                .or_else(|| crate::pricing::guess_price(&catalog, model));
            let actual = memo.lookup(&catalog, hint.map(String::from), model);
            assert_eq!(actual, expected.as_ref());
            assert_eq!(actual.map(|(_, provider)| provider.as_str()), provider);
        }
        assert_eq!(memo.by_hint[&None].get("not-priced"), Some(&None));
        let (rate, _) = memo.lookup(&catalog, Some("openai".into()), "same").unwrap();
        let short = Row { m: "same".into(), i: 100_000, ..Default::default() };
        let long = Row { m: "same".into(), i: 200_000, x: 200, ..Default::default() };
        assert_eq!(cost_of(&short, rate), 0.2);
        assert_eq!(cost_of(&long, rate), 1.6);
    }

    #[test]
    fn cost_formula() {
        let p = crate::pricing::Cost { input: 3.0, output: 15.0, cache_read: Some(0.3), cache_write: Some(3.75), ..Default::default() };
        let r = Row { i: 1_000_000, o: 1_000_000, cr: 1_000_000, cw: 1_000_000, c1: 1_000_000, ..Default::default() };
        assert!((cost_of(&r, &p) - (3.0 + 15.0 + 0.3 + 3.75 + 6.0)).abs() < 1e-9);
        let no_cache = crate::pricing::Cost { input: 1.0, output: 2.0, ..Default::default() };
        assert!((cost_of(&Row { cr: 1_000_000, ..Default::default() }, &no_cache) - 1.0).abs() < 1e-9, "没有缓存价时按输入价");
        // 快速模式、联网搜索
        let opus = crate::pricing::Cost { input: 4.0, output: 20.0, ..Default::default() };
        let fast = Row { m: "claude-opus-5-5".into(), o: 1_000_000, f: true, w: 3, ..Default::default() };
        assert!((cost_of(&fast, &opus) - (40.0 + 0.03)).abs() < 1e-9);
        assert!((cost_of(&Row { m: "claude-opus-4-6".into(), o: 1_000_000, f: true, ..Default::default() }, &opus) - 120.0).abs() < 1e-9);
        // 长提示词那一档
        let haiku = crate::pricing::Cost { input: 0.1, output: 0.5, long: Some(crate::pricing::Long { above: 100_000, input: 0.5, output: 2.5, ..Default::default() }), ..Default::default() };
        assert!((cost_of(&Row { i: 1_000_000, x: 100, ..Default::default() }, &haiku) - 0.5).abs() < 1e-9);
        assert!((cost_of(&Row { i: 1_000_000, ..Default::default() }, &haiku) - 0.1).abs() < 1e-9);
    }

    #[test]
    fn claude_fast_long_advisor() {
        let mut s = String::new();
        let usage = json!({ "input_tokens": 2, "output_tokens": 10, "cache_read_input_tokens": 150_000, "cache_creation_input_tokens": 0, "speed": "fast",
            "server_tool_use": { "web_search_requests": 2 },
            "iterations": [{ "type": "message", "input_tokens": 2, "output_tokens": 10 }, { "type": "advisor_message", "model": "claude-fable-5-2", "input_tokens": 500, "output_tokens": 40, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 }] });
        s += &line(json!({ "type": "assistant", "timestamp": "2026-10-27T10:17:26.913Z", "requestId": "r1", "message": { "id": "m1", "model": "claude-opus-5-5", "usage": usage } }));
        let p = parse_claude(&s, &HashSet::new(), &Owners::default(), "", true);
        let main = p.rows.values().find(|r| r.m == "claude-opus-5-5").unwrap();
        assert_eq!((main.x, main.f, main.w), (100, true, 2));
        let adv = p.rows.values().find(|r| r.m == "claude-fable-5-2").unwrap();
        assert_eq!((adv.i, adv.o, adv.f, adv.x), (500, 40, false, 0));
        assert_eq!(p.ids.len(), 1);
    }
}

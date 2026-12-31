//! Codex 的 rollout（`$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<时间>-<id>.jsonl`）：跟读，并整理成对话界面的条目（docs/CODEX_UI.md §6）。
//!
//! rollout 里每一步写完都有一条 `event_msg: item_completed`，`item` 是结构化的（`UserMessage`、`AgentMessage`、
//! `CommandExecution`、`FileChange`……），比 `response_item` 好用（0.159 起工具调用在 `response_item` 里是一段 JS）。
//! 这里只认这些 item，再加 `task_complete`（一轮用时）、`turn_aborted`（中断）；其余记录跳过。
//!
//! 工具调用翻成 Claude Code 的说法（`Bash`、`Edit`、`Write`、`Read`、`WebSearch`、`mcp__…`），界面直接复用 Claude 的卡片。
//! 文件只追加、不改写，所以条目的 key 用行号：`r:<行号>:<序号>`。
//!
//! 0.157 起复制出来的对话（`thread/fork`，编辑重发、`/fork`）是“分页”的：新文件不再抄一遍以前的记录，
//! 只在 `session_meta.history_base` 里记着接在哪个对话（`thread_id`）的前多少字节（`end_byte_offset`）后面。
//! 所以先按这条链把上级文件的那一段读进来，再读自己的；行号接着往下数（[`lineage`]、[`logical_lines`]）。

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::agent::TranscriptReader;
use super::transcript::{truncate, Block, Body, Change, Item, Stats, TEXT_LIMIT};

/// 记录里认识、但对话界面不显示的类型
const SKIPPED: &[&str] = &["response_item", "turn_context", "token_usage_record", "world_state", "compacted", "inter_agent_communication_metadata"];
const SKIPPED_EVENTS: &[&str] = &[
    "token_count",
    "thread_settings_applied",
    "thread_goal_updated",
    "thread_goal_cleared",
    "user_message",
    "agent_message",
    "patch_apply_end",
    "web_search_end",
    "exec_command_end",
];
const SKIPPED_ITEMS: &[&str] = &["SubAgentActivity", "CollabAgentToolCall", "Extension"];
/// 子代理交回给主线的消息（`response_item` 的 `agent_message`）里，最终答复是这样开头的；`MESSAGE` 类的内容是加密的
const FINAL_ANSWER: &str = "Message Type: FINAL_ANSWER";

fn dispatch_rejection(item: &Value) -> &'static str {
    let error = &item["error"];
    let detail = [ &error["message"], error, &item["message"], &item["output"], &item["result"] ]
        .into_iter().find_map(Value::as_str).unwrap_or_default().to_ascii_lowercase();
    if detail.contains("organization") && (detail.contains("policy") || detail.contains("disabled") || detail.contains("allowed")) {
        "organization"
    } else if error["code"] == 429 || ["rate limit", "too many requests"].iter().any(|s| detail.contains(s)) {
        "rate_limit"
    } else if ["no open slots", "agent thread limit", "agent limit reached", "max_concurrent_threads", "maximum number of agent threads"]
        .iter().any(|s| detail.contains(s)) {
        "thread_limit"
    } else if ["subagents are disabled", "multi-agent is disabled", "multi_agent is disabled", "subagent spawning is disabled"]
        .iter().any(|s| detail.contains(s)) {
        "disabled"
    } else {
        "unknown"
    }
}

fn timestamp_ms(ts: Option<&str>) -> Option<i64> {
    Some(ts?.parse::<jiff::Timestamp>().ok()?.as_millisecond())
}

#[derive(Default)]
struct TurnTiming {
    id: Option<String>,
    start_ms: Option<i64>,
    // 有的版本先报限额或中断、随后又发 task_complete。只显示一次用时。
    shown: Option<String>,
}

pub struct Rollout {
    path: PathBuf,
    pos: u64,
    partial: Vec<u8>,
    /// 已经读过的行数（下一行的行号）
    line: usize,
    items: Vec<Item>,
    /// 工具调用 id → 参数（找子代理等用）
    inputs: HashMap<String, Value>,
    version: Option<String>,
    stats: Stats,
    /// 上一条用户消息所在的那一轮：同一轮里再来一条，就是运行中插话（`turn/steer`）进来的
    user_turn: Option<String>,
    /// 子代理（`agent_path`，例如 `/root/helper`）→ 它的卡片（工具调用 id、子会话 id、交回过答复没有）
    agents: HashMap<String, (String, String, bool)>,
    /// 出现过的 turn id（按顺序，不重复）：编辑重发时找上一轮
    turns: Vec<String>,
    /// 已结束轮次的插入点，迟到的后台命令仍排在该轮结束标记之前。
    turn_ends: HashMap<String, usize>,
    completed_answers: HashMap<String, String>,
    /// 每条用户消息（按行号）的上一轮：`Some(None)` 是第一轮，`None` 是插话进来的（不能改）
    rewind: HashMap<usize, Option<Option<String>>>,
    /// 接在哪些对话后面（`history_base`）的那几段已经读进来了
    based: bool,
    started: bool,
    timing: TurnTiming,
}

impl Rollout {
    pub fn new(path: PathBuf) -> Self {
        Self { path, pos: 0, partial: vec![], line: 0, items: vec![], inputs: HashMap::new(), version: None, stats: Stats::default(), user_turn: None, agents: HashMap::new(), turns: vec![], turn_ends: HashMap::new(), completed_answers: HashMap::new(), rewind: HashMap::new(), based: false, started: false, timing: TurnTiming::default() }
    }

    /// 喂入新读到的字节（测试直接用）。
    pub fn feed(&mut self, bytes: &[u8]) -> Change {
        self.partial.extend_from_slice(bytes);
        let Some(end) = self.partial.iter().rposition(|b| *b == b'\n') else { return Change::None };
        let complete: Vec<u8> = self.partial.drain(..=end).collect();
        let mut start = self.items.len();
        for raw in complete.split(|b| *b == b'\n') {
            if raw.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let n = self.line;
            self.line += 1;
            self.stats.lines += 1;
            match serde_json::from_slice::<Value>(raw) {
                Ok(v) => self.record(n, &v, &mut start),
                Err(_) => self.stats.failed += 1,
            }
        }
        if self.items.len() == start {
            Change::None
        } else {
            Change::Upsert { start, items: self.items[start..].to_vec() }
        }
    }

    fn record(&mut self, line: usize, v: &Value, start: &mut usize) {
        let ty = v["type"].as_str().unwrap_or("");
        let p = &v["payload"];
        let ts = v["timestamp"].as_str().map(String::from);
        let turn = p["turn_id"].as_str().filter(|t| !t.is_empty());
        match ty {
            "session_meta" => {
                if self.version.is_none() {
                    self.version = p["cli_version"].as_str().map(String::from);
                }
            }
            "event_msg" => match p["type"].as_str().unwrap_or("") {
                "task_started" => {
                    self.started = true;
                    self.timing = TurnTiming {
                        id: turn.map(String::from),
                        start_ms: timestamp_ms(ts.as_deref()).or_else(|| p["started_at"].as_i64()?.checked_mul(1000)),
                        shown: None,
                    };
                }
                "item_completed" => {
                    let item = &p["item"];
                    let before = self.items.len();
                    self.item(line, item, turn, ts);
                    let Some(t) = turn else { return };
                    if item["type"] == "AgentMessage" && item["phase"] == "final_answer" {
                        self.turn_ends.entry(t.to_owned()).or_insert(before);
                    } else if item["type"] == "CommandExecution" {
                        let Some(&at) = self.turn_ends.get(t) else { return };
                        // 一起移动工具调用和结果，保留原行号键。增量订阅者也要收到被推后的消息。
                        let added = self.items.len() - before;
                        self.items[at..].rotate_right(added);
                        *start = (*start).min(at);
                        for end in self.turn_ends.values_mut().filter(|end| **end >= at) {
                            *end += added;
                        }
                    }
                }
                "task_complete" | "turn_aborted" => {
                    if let Some(t) = turn {
                        self.turn_ends.entry(t.to_owned()).or_insert(self.items.len());
                    }
                    // Only a confirmed final answer at the very end of its turn
                    // is an exact inclusive fork point. Never round a message up.
                    if p["type"] == "task_complete" && p["error"].is_null() {
                        if let Some(t) = turn {
                            if let Some(item) = self.items.last().filter(|i| matches!(i.body, Body::Assistant { .. })) {
                                if self.turn_ends.get(t).copied() == Some(self.items.len() - 1) {
                                    self.completed_answers.insert(item.key.clone(), t.to_owned());
                                }
                            }
                        }
                    }
                    if p["type"] == "turn_aborted" {
                        self.push(line, 0, ts.clone(), Body::Interrupt);
                        self.turn_time(line, 1, ts, p, start);
                        return;
                    }
                    // 出错结束的一轮（比如接口 503）没有回复，只在这里带着原因：显示出来，不然只看到问题、没有下文
                    let err = p["error"]["message"].as_str().or_else(|| p["error"].as_str()).map(str::trim).filter(|m| !m.is_empty());
                    if let Some(m) = err {
                        self.push(line, 0, ts.clone(), Body::Error { text: truncate(m, 2000).0 });
                    }
                    self.turn_time(line, usize::from(err.is_some()), ts, p, start);
                }
                "error" => {
                    if let Some(m) = p["message"].as_str().map(str::trim).filter(|m| !m.is_empty()) {
                        self.push(line, 0, ts.clone(), Body::Error { text: truncate(m, 2000).0 });
                    }
                    if super::codex_chat::exhausted(p) || p["codex_error_info"] == "usage_limit_exceeded" {
                        self.turn_time(line, 1, ts, p, start);
                    }
                }
                t if SKIPPED_EVENTS.contains(&t) => {}
                _ => self.stats.unknown += 1,
            },
            "response_item" if p["type"] == "agent_message" => self.agent_message(line, p, ts),
            "response_item" if injected_event(p).is_some() => {
                let (text, truncated) = truncate(injected_event(p).unwrap_or_default(), TEXT_LIMIT);
                self.push(line, 0, ts, Body::User { text, images: 0, truncated, mid: false });
            }
            // thread/resume(history) stores imported messages before the first live turn,
            // without the item_completed events used by the normal reader.
            "response_item" if !self.started && portable_message(p) => {
                let user = p["role"] == "user";
                let mut content = p["content"].clone();
                if let Some(parts) = content.as_array_mut() {
                    for part in parts {
                        if part["type"] == "input_text" { part["type"] = json!("text"); }
                    }
                }
                let kind = if user { "UserMessage" } else { "AgentMessage" };
                self.item(line, &json!({"type":kind, "content":content}), None, ts);
            }
            t if SKIPPED.contains(&t) => {}
            _ => self.stats.unknown += 1,
        }
    }

    fn turn_time(&mut self, line: usize, n: usize, ts: Option<String>, p: &Value, start: &mut usize) {
        let id = p["turn_id"].as_str().filter(|t| !t.is_empty());
        let same = !matches!((self.timing.id.as_deref(), id), (Some(a), Some(b)) if a != b);
        let explicit = p["duration_ms"].as_u64();
        if let Some(key) = self.timing.shown.as_ref().filter(|_| same) {
            if let Some(ms) = explicit {
                if let Some(i) = self.items.iter().rposition(|item| &item.key == key) {
                    self.items[i].body = Body::Turn { ms };
                    *start = (*start).min(i);
                }
            }
            if p["type"] == "task_complete" { self.timing = TurnTiming::default(); }
            return;
        }
        let Some(ms) = explicit.or_else(|| {
            let from = self.timing.start_ms.filter(|_| same)
                .or_else(|| p["started_at"].as_i64()?.checked_mul(1000))?;
            let to = timestamp_ms(ts.as_deref()).or_else(|| p["completed_at"].as_i64()?.checked_mul(1000))?;
            u64::try_from(to.checked_sub(from)?).ok()
        }) else { return };
        self.push(line, n, ts, Body::Turn { ms });
        if same && p["type"] != "task_complete" && (self.started || id.is_some()) {
            if self.timing.id.is_none() { self.timing.id = id.map(String::from); }
            self.timing.shown = Some(format!("r:{line}:{n}"));
        } else if same {
            self.timing = TurnTiming::default();
        }
    }

    fn push(&mut self, line: usize, n: usize, ts: Option<String>, body: Body) {
        self.items.push(Item { key: format!("r:{line}:{n}"), ts, body });
    }

    /// 一次工具调用：assistant 条目里放一个（或几个）ToolUse，后面跟对应的结果
    fn tools(&mut self, line: usize, ts: Option<String>, calls: Vec<(String, String, Value, Outcome)>) {
        if calls.is_empty() {
            return;
        }
        let mut blocks = vec![];
        let mut results = vec![];
        for (id, name, input, res) in calls {
            let (input, truncated) = slim_input(input);
            self.inputs.insert(id.clone(), input.clone());
            blocks.push(Block::ToolUse { id: id.clone(), name, input, truncated });
            results.push((id, res));
        }
        self.push(line, 0, ts.clone(), Body::Assistant { model: None, blocks });
        for (i, (id, r)) in results.into_iter().enumerate() {
            let (content, truncated) = truncate(&r.content, TEXT_LIMIT);
            self.push(line, i + 1, ts.clone(), Body::ToolResult { tool_use_id: id, is_error: r.is_error, content, images: 0, truncated, extra: r.extra });
        }
    }

    fn item(&mut self, line: usize, it: &Value, turn: Option<&str>, ts: Option<String>) {
        let id = it["id"].as_str().unwrap_or("").to_string();
        if it["type"] == "UserMessage" {
            let mid = turn.is_some() && self.user_turn.as_deref() == turn;
            let prev = self.turns.iter().rev().find(|t| Some(t.as_str()) != turn).cloned();
            self.rewind.insert(line, (!mid && turn.is_some()).then_some(prev));
        }
        if let Some(t) = turn.filter(|t| !self.turn_ends.contains_key(*t) && self.turns.last().is_none_or(|l| l != t)) {
            self.turns.push(t.to_string());
        }
        match it["type"].as_str().unwrap_or("") {
            "UserMessage" => {
                let parts = it["content"].as_array().cloned().unwrap_or_default();
                let text: Vec<&str> = parts.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect();
                let images = parts.iter().filter(|c| c["type"].as_str().is_some_and(|t| t.contains("image"))).count() as u32;
                let (text, truncated) = truncate(&text.join("\n"), TEXT_LIMIT);
                let mid = turn.is_some() && self.user_turn.as_deref() == turn;
                self.user_turn = turn.map(String::from);
                self.push(line, 0, ts, Body::User { text, images, truncated, mid });
            }
            "AgentMessage" => {
                let text: Vec<&str> = it["content"].as_array().map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect()).unwrap_or_default();
                let text = file_citations(&text.join("\n"));
                // request_user_input_async 不发审批请求，题目随消息一起落盘。
                let mut questions = Vec::new();
                if it["delivery"] == "async" {
                    for q in it["questions"].as_array().into_iter().flatten() {
                        let Some(title) = q["title"].as_str().filter(|s| !s.trim().is_empty()) else { continue };
                        let options: Vec<_> = q["options"].as_array().into_iter().flatten()
                            .filter_map(Value::as_str).filter(|s| !s.trim().is_empty()).map(|s| json!({ "label": s })).collect();
                        let mut question = json!({ "question": title, "options": options, "other": true });
                        question["multiSelect"] = json!(super::codex_chat::multi_hint(&question));
                        questions.push(question);
                    }
                }
                if !text.trim().is_empty() || !questions.is_empty() {
                    self.push(line, 0, ts, Body::Assistant { model: None, blocks: vec![Block::Text { text, questions }] });
                }
            }
            "Reasoning" => {
                // 只用 Codex 给的摘要；加密的原始推理不读，没有摘要就不显示
                let text: Vec<String> = it["summary_text"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from).or_else(|| s["text"].as_str().map(String::from))).collect()).unwrap_or_default();
                let text = text.join("\n\n");
                if !text.trim().is_empty() {
                    self.push(line, 0, ts, Body::Assistant { model: None, blocks: vec![Block::Thinking { text }] });
                }
            }
            "CommandExecution" => {
                let out = it["aggregated_output"].as_str().or_else(|| it["formatted_output"].as_str()).unwrap_or("").replace("\r\n", "\n");
                let failed = it["exit_code"].as_i64().is_some_and(|c| c != 0) || !matches!(it["status"].as_str(), Some("completed") | None);
                let content = if out.is_empty() && failed { it["status"].as_str().unwrap_or("failed").to_string() } else { out };
                self.tools(line, ts, vec![(id, "Bash".into(), json!({ "command": command_text(it) }), Outcome { content, is_error: failed, extra: None })]);
            }
            "FileChange" => {
                let ok = matches!(it["status"].as_str(), Some("completed") | None);
                let err = it["stderr"].as_str().unwrap_or("").to_string();
                let mut calls = vec![];
                if let Some(changes) = it["changes"].as_object() {
                    for (n, (path, ch)) in changes.iter().enumerate() {
                        let cid = format!("{id}#{n}");
                        let res = |extra| Outcome { content: if ok { String::new() } else { err.clone() }, is_error: !ok, extra };
                        match ch["type"].as_str().unwrap_or("") {
                            "add" => calls.push((cid, "Write".into(), json!({ "file_path": path, "content": ch["content"] }), res(None))),
                            "update" => {
                                let target = ch["move_path"].as_str().unwrap_or(path);
                                let patch = structured_patch(ch["unified_diff"].as_str().unwrap_or(""));
                                calls.push((cid, "Edit".into(), json!({ "file_path": target }), res(Some(json!({ "structuredPatch": patch })))));
                            }
                            "delete" => calls.push((cid, "Bash".into(), json!({ "command": format!("rm \"{path}\"") }), res(None))),
                            _ => self.stats.unknown += 1,
                        }
                    }
                }
                self.tools(line, ts, calls);
            }
            "McpToolCall" => {
                let name = format!("mcp__{}__{}", it["server"].as_str().unwrap_or("?"), it["tool"].as_str().unwrap_or("?"));
                let content: Vec<&str> = it["result"]["content"].as_array().map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect()).unwrap_or_default();
                let is_error = it["result"]["isError"].as_bool().unwrap_or(false) || it["status"].as_str().is_some_and(|s| s != "completed");
                let extra = if !is_error && it["server"] == "codex_apps" && matches!(it["tool"].as_str(), Some("automations_create" | "automations_update")) {
                    automation_extra(&it["result"], &content)
                } else {
                    None
                };
                self.tools(line, ts, vec![(id, name, it["arguments"].clone(), Outcome { content: content.join("\n"), is_error, extra })]);
            }
            "WebSearch" => {
                let lines: Vec<String> = it["results"].as_array().map(|a| a.iter().filter_map(|r| Some(format!("{} {}", r["title"].as_str()?, r["url"].as_str().unwrap_or("")))).collect()).unwrap_or_default();
                self.tools(line, ts, vec![(id, "WebSearch".into(), json!({ "query": it["query"] }), Outcome { content: lines.join("\n"), is_error: false, extra: None })]);
            }
            "ImageView" => {
                let path = it["path"].as_str().unwrap_or("");
                self.tools(line, ts, vec![(id, "Read".into(), json!({ "file_path": file_url_path(path) }), Outcome { content: String::new(), is_error: false, extra: None })]);
            }
            "ContextCompaction" => self.push(line, 0, ts, Body::Divider { kind: "compact".into() }),
            // 生成图片（`image_gen`）：图片存在 `$CODEX_HOME/generated_images/<会话>/<id>.png`，
            // 记录里只留文件名和提示词（`result` 是整张图的 base64，不放进条目），界面按文件名从 `chat/file` 取
            "Extension" if it["kind"] == "image_gen.generation" => {
                let file = format!("{id}.png");
                let ok = it["status"].as_str().is_none_or(|s| s == "completed");
                let prompt = it["revisedPrompt"].as_str().or_else(|| it["prompt"].as_str()).unwrap_or("");
                let input = json!({ "prompt": truncate(prompt, 2000).0, "file": file });
                self.tools(line, ts, vec![(id, "ImageGen".into(), input, Outcome { content: String::new(), is_error: !ok, extra: None })]);
            }
            // 0.163 起联网搜索、打开网页是 `Extension`（`web.search`），`action` 说明是哪一种
            "Extension" if it["kind"] == "web.search" => {
                let lines: Vec<String> = it["results"].as_array().map(|a| a.iter().filter_map(|r| Some(format!("{} {}", r["title"].as_str()?, r["url"].as_str().unwrap_or("")))).collect()).unwrap_or_default();
                let a = &it["action"];
                let (name, input) = match (a["type"].as_str(), a["url"].as_str()) {
                    (Some("openPage"), Some(url)) => ("WebFetch", json!({ "url": url })),
                    _ => {
                        let qs: Vec<&str> = a["queries"].as_array().map(|q| q.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                        let q = if qs.is_empty() { a["query"].as_str().or_else(|| it["query"].as_str()).unwrap_or("").to_string() } else { qs.join(" · ") };
                        ("WebSearch", json!({ "query": q }))
                    }
                };
                let is_error = it["status"].as_str().is_some_and(|s| matches!(s, "failed" | "error"));
                self.tools(line, ts, vec![(id, name.into(), input, Outcome { content: lines.join("\n"), is_error, extra: None })]);
            }
            // 拒绝派发时可能根本没有子线程。保留运行时给出的原因，不把它计成已创建的代理。
            "SubAgentActivity" | "CollabAgentToolCall"
                if (it["tool"] == "spawnAgent" || (it["type"] == "SubAgentActivity" && it["agent_thread_id"].is_null()))
                    && (matches!(it["kind"].as_str(), Some("failed" | "rejected"))
                        || matches!(it["status"].as_str(), Some("failed" | "declined" | "rejected" | "error"))) => {
                let reason = dispatch_rejection(it);
                self.push(line, 0, ts, Body::AgentDispatchError { reason: reason.into() });
            }
            // 派出子代理：显示成子代理卡片（任务说明是加密的，看不到）；结果是它交回的最终答复（agent_message），
            // 点开看到的步骤在它自己的 rollout 里（`agent_thread_id`，见 Chat::agent）
            "SubAgentActivity" if it["kind"] == "started" => {
                let (Some(path), Some(thread)) = (it["agent_path"].as_str(), it["agent_thread_id"].as_str()) else { return };
                let effort = it["reasoning_effort"].as_str().or_else(|| it["effort"].as_str());
                let input = json!({ "description": agent_name(path), "model": it["model"], "effort": effort, "agent_thread_id": thread });
                self.inputs.insert(id.clone(), input.clone());
                self.push(line, 0, ts, Body::Assistant { model: None, blocks: vec![Block::ToolUse { id: id.clone(), name: "Agent".into(), input, truncated: false }] });
                self.agents.insert(path.to_string(), (id, thread.to_string(), false));
            }
            t if SKIPPED_ITEMS.contains(&t) => {}
            "" => self.stats.unknown += 1,
            // 新版本 Codex 加的、还不认识的条目：不丢掉，按它的类型名显示成一张普通的工具卡片（参数折叠着），
            // 升级 Codex 后至少看得到它做了什么，不用等看看适配
            t => {
                self.stats.unknown += 1;
                let content = ["aggregated_output", "output", "result", "text"].iter().find_map(|k| it[*k].as_str()).unwrap_or("").to_string();
                let is_error = it["status"].as_str().is_some_and(|s| matches!(s, "failed" | "error" | "declined"));
                self.tools(line, ts, vec![(id, t.to_string(), it.clone(), Outcome { content, is_error, extra: None })]);
            }
        }
    }
}

impl Rollout {
    /// 子代理交回的最终答复：第一次是它那张卡片的结果；之后再交回（主线又给它派了活）另起一张卡片
    fn agent_message(&mut self, line: usize, p: &Value, ts: Option<String>) {
        let Some(author) = p["author"].as_str() else { return };
        let Some(text) = p["content"].as_array().and_then(|a| a.first()).and_then(|c| c["text"].as_str()) else { return };
        if !text.starts_with(FINAL_ANSWER) {
            return;
        }
        let Some((tool, thread, answered)) = self.agents.get(author).cloned() else { return };
        let answer = text.split_once("Payload:\n").map_or("", |(_, a)| a).to_string();
        let extra = Some(json!({ "agentId": thread }));
        if answered {
            let input = json!({ "description": agent_name(author), "agent_thread_id": thread });
            let id = format!("{tool}#{line}");
            self.tools(line, ts, vec![(id, "Agent".into(), input, Outcome { content: answer, is_error: false, extra })]);
            return;
        }
        let (content, truncated) = truncate(&answer, TEXT_LIMIT);
        self.push(line, 0, ts, Body::ToolResult { tool_use_id: tool, is_error: false, content, images: 0, truncated, extra });
        if let Some(a) = self.agents.get_mut(author) {
            a.2 = true;
        }
    }
}

/// `/root/helper` → `helper`
fn agent_name(path: &str) -> String {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path).to_string()
}

struct Outcome {
    content: String,
    is_error: bool,
    extra: Option<Value>,
}

fn automation_extra(result: &Value, content: &[&str]) -> Option<Value> {
    let parsed;
    let data = if let Some(data) = result.get("structuredContent").filter(|v| !v.is_null()) {
        data
    } else {
        parsed = content.iter().find_map(|s| serde_json::from_str::<Value>(s).ok().filter(|v| v.get("automation").is_some()))?;
        &parsed
    };
    if data["success"] == false || data["status"] == "ERROR" {
        return None;
    }
    let task = &data["automation"];
    let id = task["id"].as_str().filter(|s| !s.trim().is_empty())?;
    let title = task["title"].as_str()?;
    let mut extra = json!({ "automation": { "id": id, "title": title } });
    if !task["url"].is_null() {
        let url = reqwest::Url::parse(task["url"].as_str()?).ok()?;
        if !url.as_str().starts_with("https://chatgpt.com/") {
            return None;
        }
        extra["automation"]["url"] = json!(url.as_str());
    }
    Some(extra)
}

/// 命令显示成什么：Codex 解析出来的命令（`parsed_cmd`），没有就取 argv 的最后一个（`powershell -Command <…>`、`bash -lc <…>`）
fn command_text(it: &Value) -> String {
    let parsed: Vec<&str> = it["parsed_cmd"].as_array().map(|a| a.iter().filter_map(|c| c["cmd"].as_str()).collect()).unwrap_or_default();
    if !parsed.is_empty() {
        return parsed.join(" && ");
    }
    match &it["command"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.last().and_then(Value::as_str).unwrap_or("").to_string(),
        _ => String::new(),
    }
}

/// `file:///C:/x/y.png` → `C:/x/y.png`（Unix 是 `/x/y.png`）
/// Codex 在回复里引用文件的指令：`:codex-file-citation{path="F:/out/a.pdf" purpose="output"}`（也可能是 `::` 开头）。
/// 换成 Markdown 链接 `[a.pdf](<F:/out/a.pdf>)`，界面再把它指向这段对话产出的文件；没有 path 的原样留着。
fn file_citations(text: &str) -> String {
    const TAG: &str = "codex-file-citation{";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(TAG) {
        let colons = rest[..at].len() - rest[..at].trim_end_matches(':').len();
        let Some(end) = rest[at..].find('}').map(|e| at + e) else { break };
        let attrs = &rest[at + TAG.len()..end];
        let path = attrs.split_once("path=\"").and_then(|(_, p)| p.split_once('"')).map(|(p, _)| p);
        match path.filter(|p| !p.is_empty()) {
            Some(p) => {
                out.push_str(&rest[..at - colons]);
                let name = p.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or(p);
                out.push_str(&format!("[{}](<{}>)", name.replace(['[', ']'], ""), p));
            }
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn file_url_path(s: &str) -> String {
    let rest = s.strip_prefix("file://").unwrap_or(s);
    let rest = if rest.len() > 2 && rest.as_bytes()[0] == b'/' && rest.as_bytes()[2] == b':' { &rest[1..] } else { rest };
    rest.replace("%20", " ")
}

/// unified diff（`@@ -13,3 +13,10 @@` 和 ` `/`+`/`-` 开头的行）→ Claude 的 `structuredPatch`，界面画 diff 用
fn structured_patch(diff: &str) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for line in diff.lines() {
        if let Some(h) = line.strip_prefix("@@ ") {
            let nums: Vec<(u64, u64)> = h
                .split_whitespace()
                .take(2)
                .map(|r| {
                    let r = r.trim_start_matches(['-', '+']);
                    let (a, b) = r.split_once(',').unwrap_or((r, "1"));
                    (a.parse().unwrap_or(0), b.parse().unwrap_or(1))
                })
                .collect();
            let (old, new) = (nums.first().copied().unwrap_or((0, 0)), nums.get(1).copied().unwrap_or((0, 0)));
            out.push(json!({ "oldStart": old.0, "oldLines": old.1, "newStart": new.0, "newLines": new.1, "lines": [] }));
        } else if let Some(Value::Array(lines)) = out.last_mut().map(|h| &mut h["lines"]) {
            if line.starts_with([' ', '+', '-']) {
                lines.push(json!(line));
            }
        }
    }
    out
}

/// 工具参数里太长的字符串截短（Write 的整个文件内容之类）
fn slim_input(v: Value) -> (Value, bool) {
    match v {
        Value::Object(m) => {
            let mut cut = false;
            let m: Map<String, Value> = m
                .into_iter()
                .map(|(k, v)| match v {
                    Value::String(s) => {
                        let (s, c) = truncate(&s, TEXT_LIMIT);
                        cut |= c;
                        (k, Value::String(s))
                    }
                    other => (k, other),
                })
                .collect();
            (Value::Object(m), cut)
        }
        other => (other, false),
    }
}

impl TranscriptReader for Rollout {
    fn path(&self) -> &Path {
        &self.path
    }

    /// 读新写入的部分。文件变短（被换掉）时从头再来。第一次先读接在前面的那几段（[`lineage`]）。
    fn poll(&mut self) -> std::io::Result<Change> {
        let start = self.items.len();
        if !self.based {
            self.based = true;
            let segs = lineage(&self.path);
            for (p, limit) in &segs[..segs.len() - 1] {
                let mut bytes = read_prefix(p, *limit);
                if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
                    bytes.push(b'\n');
                }
                self.feed(&bytes);
            }
        }
        let based = |me: &Self, ch: Change| match ch {
            Change::Upsert { .. } | Change::None if me.items.len() > start && start == 0 => Change::Upsert { start, items: me.items[start..].to_vec() },
            other => other,
        };
        let mut f = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(based(self, Change::None)),
            Err(e) => return Err(e),
        };
        let size = f.metadata()?.len();
        if size < self.pos {
            *self = Self::new(self.path.clone());
            self.poll()?;
            return Ok(Change::Reset);
        }
        if size == self.pos {
            return Ok(based(self, Change::None));
        }
        f.seek(SeekFrom::Start(self.pos))?;
        let mut buf = Vec::with_capacity((size - self.pos) as usize);
        f.take(size - self.pos).read_to_end(&mut buf)?;
        self.pos += buf.len() as u64;
        let ch = self.feed(&buf);
        Ok(based(self, ch))
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn items(&self, from: usize, to: usize) -> Vec<Item> {
        let to = to.min(self.items.len());
        self.items[from.min(to)..to].to_vec()
    }

    /// `r:<行号>:<序号>` → 那一行的原始记录（行号算上接在前面的那几段）
    fn full_item(&self, key: &str) -> Option<Value> {
        let n: usize = key.strip_prefix("r:")?.split(':').next()?.parse().ok()?;
        logical_lines(&self.path).get(n).and_then(|l| serde_json::from_str(l).ok())
    }

    fn tool_input(&self, tool_use_id: &str) -> Option<&Value> {
        self.inputs.get(tool_use_id)
    }

    fn version(&self) -> Option<String> {
        self.version.clone()
    }

    fn stats(&self) -> Stats {
        self.stats
    }

    /// `r:<行号>:0` 的用户消息 → 上一轮的 turn id
    fn completed_answer_turn(&self, key: &str) -> Option<String> {
        self.completed_answers.get(key).cloned()
    }
    fn rewind_point(&self, key: &str) -> Option<Option<String>> {
        let n: usize = key.strip_prefix("r:")?.strip_suffix(":0")?.parse().ok()?;
        self.rewind.get(&n).cloned().flatten()
    }
}

fn session_meta(path: &Path) -> Option<Value> {
    use std::io::BufRead;
    let mut first = String::new();
    std::io::BufReader::new(std::fs::File::open(path).ok()?).take(4 << 20).read_line(&mut first).ok()?;
    let mut v: Value = serde_json::from_str(first.trim()).ok()?;
    (v["type"] == "session_meta").then(|| v["payload"].take())
}

/// 这个 rollout 接在哪段对话的前多少字节后面（分页的对话才有）
fn history_base(meta: &Value) -> Option<(String, u64)> {
    let b = &meta["history_base"];
    Some((b["thread_id"].as_str()?.to_string(), b["end_byte_offset"].as_u64()?))
}

/// 旧版没有保存切换关系。只认看看创建的、继承整份父记录且改变了托管服务商的分支。
pub(super) fn legacy_switches(path: &Path, current: &str) -> Option<Vec<String>> {
    let mut meta = session_meta(path)?;
    let mut chain = vec![current.to_owned()];
    let mut file = path.to_owned();
    for _ in 0..32 {
        if meta["id"] != *chain.last()? || meta["originator"] != "looklook" {
            break;
        }
        let Some((id, end)) = history_base(&meta) else { break };
        if chain.contains(&id) { break; }
        let Some(parent) = find_rollout(&file, &id) else { break };
        if parent.metadata().ok()?.len() != end { break; }
        let prev = session_meta(&parent)?;
        let (from, to) = (prev["model_provider"].as_str()?, meta["model_provider"].as_str()?);
        if prev["id"] != id || from == to || ![from, to].iter().any(|p| p.starts_with(crate::codex_profiles::PROVIDER_PREFIX)) {
            break;
        }
        chain.push(id);
        file = parent;
        meta = prev;
    }
    chain.reverse();
    (chain.len() > 1).then_some(chain)
}

/// 读出来的顺序：最早的上级在前，每段带着读到哪（字节数），最后是 `path` 自己（读全部）
pub fn lineage(path: &Path) -> Vec<(PathBuf, Option<u64>)> {
    let mut chain = vec![(path.to_path_buf(), None)];
    let mut cur = path.to_path_buf();
    for _ in 0..32 {
        let Some((thread, limit)) = session_meta(&cur).as_ref().and_then(history_base) else { break };
        let Some(parent) = find_rollout(&cur, &thread).filter(|p| !chain.iter().any(|(c, _)| c == p)) else { break };
        chain.push((parent.clone(), Some(limit)));
        cur = parent;
    }
    chain.reverse();
    chain
}

fn read_prefix(path: &Path, limit: Option<u64>) -> Vec<u8> {
    let Ok(f) = std::fs::File::open(path) else { return vec![] };
    let mut buf = vec![];
    let _ = f.take(limit.unwrap_or(u64::MAX)).read_to_end(&mut buf);
    buf
}

/// 整条链上的非空行（和 [`Rollout`] 的行号一致）
fn logical_lines(path: &Path) -> Vec<String> {
    let mut out = vec![];
    for (p, limit) in lineage(path) {
        let bytes = read_prefix(&p, limit);
        out.extend(String::from_utf8_lossy(&bytes).lines().filter(|l| !l.trim().is_empty()).map(String::from));
    }
    out
}

fn portable_message(p: &Value) -> bool {
    if p["type"] != "message" || !matches!(p["role"].as_str(), Some("user" | "assistant")) {
        return false;
    }
    let Some(parts) = p["content"].as_array().filter(|a| !a.is_empty()) else { return false };
    let text = parts[0]["text"].as_str().unwrap_or_default();
    !text.starts_with("<environment_context>") && !text.starts_with("# AGENTS.md instructions for ")
}

// Transfer conversation content only. The destination supplies its own developer instructions,
// tools, login and sandbox. Never copy account-scoped rollout files into another CODEX_HOME.
pub(super) fn switch_history(path: &Path) -> Option<Vec<Value>> {
    let mut history = Vec::new();
    for line in logical_lines(path) {
        let mut record: Value = serde_json::from_str(&line).ok()?;
        let p = record["payload"].take();
        match record["type"].as_str() {
            Some("response_item") if portable_message(&p) => history.push(p),
            Some("event_msg") if p["type"] == "thread_rolled_back" => {
                for _ in 0..p["num_turns"].as_u64()? {
                    let index = history.iter().rposition(|item| item["role"] == "user")?;
                    history.truncate(index);
                }
            }
            Some("compacted") => {
                if let Some(items) = p["replacement_history"].as_array() {
                    let replacement: Vec<_> = items.iter().filter(|item| portable_message(item)).cloned().collect();
                    if !replacement.is_empty() { history = replacement; }
                }
            }
            _ => {}
        }
    }
    (!history.is_empty()).then_some(history)
}

/// 子代理（子会话 `thread`）的 rollout：先在主线 rollout 同一个目录里找（一般是同一天），再找整个 `sessions` 目录
pub fn find_rollout(main: &Path, thread: &str) -> Option<PathBuf> {
    if thread.is_empty() || !thread.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    let tail = format!("-{thread}.jsonl");
    let matches = |p: &Path| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-") && n.ends_with(&tail));
    let in_dir = |d: &Path| std::fs::read_dir(d).ok()?.flatten().map(|e| e.path()).find(|p| matches(p));
    if let Some(p) = main.parent().and_then(in_dir) {
        return Some(p);
    }
    // sessions/YYYY/MM/DD/rollout-*.jsonl
    let root = main.ancestors().nth(4)?;
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if depth < 3 && p.is_dir() {
                dirs.push((p, depth + 1));
            } else if depth == 3 && matches(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// 用户消息 `key`（`r:<行号>:0`）里的第 `n` 张图片：类型和内容（对话界面上的小图、大图）。
/// 看看用 `thread/inject_items` 记进对话的事件（助理换引擎带过来的对话）：没有对应的 `UserMessage`，只有这条 `response_item`。
/// 普通发送的每条消息也都有一条 `response_item`（界面用 `UserMessage` 那条），所以只认开头标签里带
/// [`crate::assistant::NOTE_ATTR`] 的——只有记进对话时才加
fn injected_event(p: &Value) -> Option<&str> {
    if p["type"] != "message" || p["role"] != "user" {
        return None;
    }
    let text = p["content"].as_array()?.iter().find(|c| c["type"] == "input_text")?["text"].as_str()?;
    let head = text.strip_prefix(crate::assistant::EVENT_OPEN)?.split('>').next()?;
    head.contains(crate::assistant::NOTE_ATTR).then_some(text)
}

/// `UserMessage` 里只有附件的路径（`local_image`），图片本身在它前面那条用户的 `response_item`（`input_image` 是 data URL）里，
/// 从那里取，不去读路径指向的文件：附件可能已经清掉了，能读哪个文件也不该由记录里的路径决定。
pub fn user_image(path: &Path, key: &str, n: usize) -> Option<(&'static str, Vec<u8>)> {
    let line: usize = key.strip_prefix("r:")?.split(':').next()?.parse().ok()?;
    let all = logical_lines(path);
    let lines: Vec<&str> = all.iter().map(String::as_str).take(line + 1).collect();
    let rec: Value = serde_json::from_str(lines.get(line)?).ok()?;
    let item = &rec["payload"]["item"];
    if rec["type"] == "response_item" && rec["payload"]["role"] == "user" {
        let img = rec["payload"]["content"].as_array()?.iter().filter(|c| c["type"] == "input_image").nth(n)?;
        return data_url(img["image_url"].as_str()?);
    }
    if item["type"] != "UserMessage" {
        return None;
    }
    let count = item["content"].as_array()?.iter().filter(|c| c["type"].as_str().is_some_and(|t| t.contains("image"))).count();
    if n >= count {
        return None;
    }
    // 往前找最近的一条带同等张数图片的用户消息（一般就是上一行）；中间插了系统注入的 user response_item 时继续往前找，遇到上一条 UserMessage 才停
    for raw in lines[line.saturating_sub(50)..line].iter().rev() {
        let Ok(v) = serde_json::from_str::<Value>(raw) else { continue };
        let p = &v["payload"];
        if v["type"] == "event_msg" && p["type"] == "item_completed" && p["item"]["type"] == "UserMessage" {
            break;
        }
        if v["type"] != "response_item" || p["type"] != "message" || p["role"] != "user" {
            continue;
        }
        let imgs: Vec<&str> = p["content"].as_array()?.iter().filter(|c| c["type"] == "input_image").filter_map(|c| c["image_url"].as_str()).collect();
        if imgs.len() == count {
            return data_url(imgs[n]);
        }
    }
    None
}

/// `data:image/png;base64,…` → 类型和内容；只认常见的图片类型
fn data_url(url: &str) -> Option<(&'static str, Vec<u8>)> {
    use base64::Engine;
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = match head.strip_suffix(";base64")? {
        "image/png" => "image/png",
        "image/jpeg" | "image/jpg" => "image/jpeg",
        "image/gif" => "image/gif",
        "image/webp" => "image/webp",
        _ => return None,
    };
    Some((mime, base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?))
}

/// 记录里最后一条 `token_count`，换成 app-server `thread/tokenUsage/updated` 的 `tokenUsage` 的样子。
/// 刚接上（看看重启、重新加载会话）时 app-server 要等下一轮才发用量，先用它把上下文用量填上。只读文件末尾一段。
pub fn last_token_usage(path: &Path) -> Option<Value> {
    const TAIL: u64 = 1 << 20;
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    token_usage_in(&String::from_utf8_lossy(&buf))
}

fn token_usage_in(text: &str) -> Option<Value> {
    text.lines().rev().filter(|l| l.contains("\"token_count\"")).find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        let info = v["payload"]["info"].as_object()?;
        let n = |u: &Value, k: &str| u[k].as_u64().unwrap_or(0);
        let (last, total) = (&info["last_token_usage"], &info["total_token_usage"]);
        Some(json!({
            "last": { "inputTokens": n(last, "input_tokens") },
            "total": { "inputTokens": n(total, "input_tokens"), "cachedInputTokens": n(total, "cached_input_tokens"), "outputTokens": n(total, "output_tokens") },
            "modelContextWindow": info["model_context_window"],
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn token_usage_from_last_token_count() {
        let text = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":2},"last_token_usage":{"input_tokens":10},"model_context_window":1000}}}"#, "
",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":66424,"cached_input_tokens":34432,"output_tokens":253},"last_token_usage":{"input_tokens":21502},"model_context_window":258400}}}"#, "
",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#, "
",
            r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#, "
",
        );
        let u = token_usage_in(text).unwrap();
        assert_eq!(u["last"]["inputTokens"], 21502);
        assert_eq!(u["total"]["cachedInputTokens"], 34432);
        assert_eq!(u["modelContextWindow"], 258400);
        assert!(token_usage_in("{}").is_none());
    }

    fn line(v: Value) -> String {
        format!("{v}\n")
    }

    fn done(item: Value) -> String {
        line(json!({ "timestamp": "2026-10-18T04:35:41Z", "type": "event_msg", "payload": { "type": "item_completed", "item": item } }))
    }

    #[test]
    fn automation_links_only_from_successful_codex_task_results() {
        let read = |item| {
            let mut r = Rollout::new(PathBuf::from("x.jsonl"));
            r.feed(done(item).as_bytes());
            json!(r.items(0, r.len())[1])
        };
        let task = json!({"id": "Automation_A", "title": "Bug 巡检", "url": "https://chatgpt.com/schedules?task=Automation_A"});
        let mut data = json!({"automation": task});
        data["automation"]["prompt"] = json!("private");
        let mut call = json!({
            "type": "McpToolCall", "id": "call", "server": "codex_apps", "tool": "automations_create", "status": "completed",
            "result": {"structuredContent": data, "content": [{"type": "text", "text": "ok"}]}
        });
        let result = read(call.clone());
        assert_eq!(result["extra"], json!({"automation": task}));
        assert_eq!(result["content"], "ok");

        call["tool"] = json!("automations_update");
        call["result"] = json!({"content": [{"type": "text", "text": data.to_string()}]});
        assert_eq!(read(call.clone())["extra"], json!({"automation": task}));
        let summary = json!({"automation": {"id": "Automation_B", "title": "日报"}});
        call["result"]["structuredContent"] = summary.clone();
        assert_eq!(read(call.clone())["extra"], summary);
        call["result"]["structuredContent"]["automation"]["url"] = Value::Null;
        assert_eq!(read(call.clone())["extra"], summary);
        for url in ["http://chatgpt.com/schedules", "https://chatgpt.com.example.org/", "https://fake@chatgpt.com/", "blob:https://chatgpt.com/test"] {
            data["automation"]["url"] = json!(url);
            call["result"]["structuredContent"] = data.clone();
            assert!(read(call.clone())["extra"].is_null());
        }
        call["result"]["structuredContent"] = json!({"automation": task, "success": false});
        assert!(read(call.clone())["extra"].is_null());
        call["result"]["structuredContent"] = json!({"automation": task});
        for (field, value) in [("status", "failed"), ("tool", "automations_peek"), ("server", "other")] {
            let mut invalid = call.clone();
            invalid[field] = json!(value);
            assert!(read(invalid)["extra"].is_null());
        }
    }

    #[test]
    fn async_questions_keep_text_and_choices() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let msg = json!({ "type": "AgentMessage", "id": "m", "delivery": "async",
            "content": [{ "type": "Text", "text": "场景？\n- 新购\n- 续费" }],
            "questions": [{ "title": "场景？（可多选）", "options": ["新购", "续费"] }, { "title": "备注？", "options": null }] });
        r.feed(done(msg).as_bytes());
        let item = json!(r.items(0, r.len())[0]);
        let block = &item["blocks"][0];
        assert_eq!(block["t"], "text");
        assert_eq!(block["text"], "场景？\n- 新购\n- 续费");
        assert_eq!(block["questions"][0]["options"][1]["label"], "续费");
        assert_eq!(block["questions"][0]["multiSelect"], true);
        assert_eq!(block["questions"][1]["options"], json!([]));
    }

    #[test]
    fn items_in_claude_vocabulary() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let text = [
            line(json!({ "type": "session_meta", "payload": { "id": "s1", "cli_version": "0.159.3" } })),
            line(json!({ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [] } })),
            done(json!({ "type": "UserMessage", "id": "u", "content": [{ "type": "text", "text": "跑测试" }, { "type": "local_image", "path": "a.png" }] })),
            done(json!({ "type": "Reasoning", "id": "r", "summary_text": [] })),
            done(json!({ "type": "AgentMessage", "id": "m", "content": [{ "type": "Text", "text": "好的" }] })),
            done(json!({ "type": "CommandExecution", "id": "c", "command": ["powershell.exe", "-Command", "npm test"], "parsed_cmd": [], "aggregated_output": "fail", "exit_code": 1, "status": "failed" })),
            done(json!({ "type": "FileChange", "id": "f", "status": "completed", "changes": {
                "b.txt": { "type": "add", "content": "hi" },
                "a.rs": { "type": "update", "unified_diff": "@@ -2,2 +2,3 @@\n a\n-x\n+y\n+z\n" } } })),
            done(json!({ "type": "McpToolCall", "id": "p", "server": "looklook", "tool": "add_page", "arguments": { "title": "t" }, "result": { "content": [{ "type": "text", "text": "ok" }] }, "status": "completed" })),
            done(json!({ "type": "ImageView", "id": "i", "path": "file:///C:/x/my%20pic.png" })),
            done(json!({ "type": "ContextCompaction", "id": "k" })),
            line(json!({ "type": "event_msg", "payload": { "type": "turn_aborted", "reason": "interrupted" } })),
            line(json!({ "type": "event_msg", "payload": { "type": "task_complete", "duration_ms": 8558 } })),
            done(json!({ "type": "SomethingNew", "id": "z" })),
            line(json!({ "type": "brand_new_record" })),
        ]
        .concat();
        assert!(matches!(r.feed(text.as_bytes()), Change::Upsert { start: 0, .. }));
        assert_eq!(r.version().as_deref(), Some("0.159.3"));
        assert_eq!(r.stats().unknown, 2);
        let items = r.items(0, r.len());
        assert_eq!(items[0].key, "r:2:0");
        assert_eq!(items[0].body, Body::User { text: "跑测试".into(), images: 1, truncated: false, mid: false });
        assert!(matches!(&items[1].body, Body::Assistant { blocks, .. } if blocks == &[Block::Text { text: "好的".into(), questions: vec![] }]), "空的思考摘要不显示");
        assert!(matches!(&items[2].body, Body::Assistant { blocks, .. } if matches!(&blocks[0], Block::ToolUse { name, input, .. } if name == "Bash" && input["command"] == "npm test")));
        assert!(matches!(&items[3].body, Body::ToolResult { is_error: true, content, .. } if content == "fail"));
        let Body::Assistant { blocks, .. } = &items[4].body else { panic!() };
        let names: Vec<&str> = blocks.iter().map(|b| if let Block::ToolUse { name, .. } = b { name.as_str() } else { "" }).collect();
        assert_eq!(names, ["Write", "Edit"], "按补丁里的顺序");
        let Body::ToolResult { extra: Some(extra), .. } = &items[6].body else { panic!("{:?}", items[6]) };
        assert_eq!(extra["structuredPatch"][0], json!({ "oldStart": 2, "oldLines": 2, "newStart": 2, "newLines": 3, "lines": [" a", "-x", "+y", "+z"] }));
        assert!(items.iter().any(|i| matches!(&i.body, Body::Assistant { blocks, .. } if matches!(&blocks[0], Block::ToolUse { name, .. } if name == "mcp__looklook__add_page"))));
        assert_eq!(r.tool_input("i").unwrap()["file_path"], "C:/x/my pic.png");
        // 最后两条是不认识的新条目：显示成以它命名的工具卡片（和结果）
        let tail: Vec<&Body> = items.iter().rev().skip(2).take(3).map(|i| &i.body).collect();
        assert_eq!(tail, [&Body::Turn { ms: 8558 }, &Body::Interrupt, &Body::Divider { kind: "compact".into() }]);
        assert!(matches!(&items[items.len() - 2].body, Body::Assistant { blocks, .. } if matches!(&blocks[0], Block::ToolUse { name, .. } if name == "SomethingNew")));
    }

    #[test]
    fn file_citations_become_links() {
        let t = "已制作《灯》：四页。\n\n:codex-file-citation{path=\"F:/out/pdf/替远行的人留一盏灯.pdf\" purpose=\"output\"}";
        assert_eq!(file_citations(t), "已制作《灯》：四页。\n\n[替远行的人留一盏灯.pdf](<F:/out/pdf/替远行的人留一盏灯.pdf>)");
        assert_eq!(file_citations("a ::codex-file-citation{path=\"/tmp/a b.txt\"} b"), "a [a b.txt](</tmp/a b.txt>) b");
        assert_eq!(file_citations("no path :codex-file-citation{purpose=\"x\"}"), "no path :codex-file-citation{purpose=\"x\"}");
        assert_eq!(file_citations("plain"), "plain");
    }

    #[test]
    fn image_generation_shows_file_not_base64() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let big = "A".repeat(200_000);
        let text = done(json!({ "type": "Extension", "kind": "image_gen.generation", "id": "exec-1174", "status": "completed", "revisedPrompt": "a water town at blue hour", "result": big }));
        r.feed(text.as_bytes());
        let items = r.items(0, r.len());
        let Body::Assistant { blocks, .. } = &items[0].body else { panic!("{:?}", items[0]) };
        let Block::ToolUse { name, input, .. } = &blocks[0] else { panic!() };
        assert_eq!(name, "ImageGen");
        assert_eq!(input["file"], "exec-1174.png");
        assert_eq!(input["prompt"], "a water town at blue hour");
        assert!(serde_json::to_string(&items).unwrap().len() < 2000, "base64 不能进条目");
        // 别的 Extension 照旧跳过
        let mut r2 = Rollout::new(PathBuf::from("y.jsonl"));
        r2.feed(done(json!({ "type": "Extension", "kind": "other", "id": "e" })).as_bytes());
        assert_eq!(r2.len(), 0);
    }

    #[test]
    fn web_search_extension() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let text = [
            done(json!({ "type": "Extension", "kind": "web.search", "id": "s", "query": "q…", "action": { "type": "search", "query": null, "queries": ["gitea webhook", "github webhook"] },
                "results": [{ "type": "text_result", "title": "Webhooks | Gitea", "url": "https://docs.gitea.com/webhooks" }] })),
            done(json!({ "type": "Extension", "kind": "web.search", "id": "o", "query": "https://a.com/x", "action": { "type": "openPage", "url": "https://a.com/x" }, "results": [] })),
            done(json!({ "type": "Extension", "kind": "clock.sleep", "id": "z", "durationMs": 15000 })),
        ]
        .concat();
        r.feed(text.as_bytes());
        let items = r.items(0, r.len());
        assert_eq!(items.len(), 4, "sleep 不显示");
        let Body::Assistant { blocks, .. } = &items[0].body else { panic!() };
        assert!(matches!(&blocks[0], Block::ToolUse { name, input, .. } if name == "WebSearch" && input["query"] == "gitea webhook · github webhook"));
        assert!(matches!(&items[1].body, Body::ToolResult { content, .. } if content == "Webhooks | Gitea https://docs.gitea.com/webhooks"));
        let Body::Assistant { blocks, .. } = &items[2].body else { panic!() };
        assert!(matches!(&blocks[0], Block::ToolUse { name, input, .. } if name == "WebFetch" && input["url"] == "https://a.com/x"));
    }

    #[test]
    fn late_commands_stay_before_interrupt_and_do_not_change_rewind() {
        let event = |p: Value| line(json!({"type":"event_msg","payload":p}));
        let user = |turn: &str| event(json!({"type":"item_completed","turn_id":turn,"item":{"type":"UserMessage"}}));
        let cmd = |turn: &str, id: &str| event(json!({"type":"item_completed","turn_id":turn,
            "item":{"type":"CommandExecution","id":id,"command":"test","aggregated_output":id,"exit_code":0}}));
        let first = [
            user("a"), event(json!({"type":"turn_aborted","turn_id":"a"})),
            user("b"), event(json!({"type":"item_completed","turn_id":"b","item":{"type":"AgentMessage","phase":"final_answer","content":[{"text":"done"}]}})),
            event(json!({"type":"task_complete","turn_id":"b","duration_ms":100})),
        ].concat();
        let mut r = Rollout::new("x".into());
        r.feed(first.as_bytes());
        let late = [cmd("a","one"), cmd("b","two"), cmd("a","three"), user("c")].concat();
        let Change::Upsert { start, items } = r.feed(late.as_bytes()) else { panic!() };
        assert_eq!(start, 1);
        assert_eq!(items.len(), 11);
        assert!(matches!(&items[1].body, Body::ToolResult { content, .. } if content == "one"));
        assert!(matches!(&items[3].body, Body::ToolResult { content, .. } if content == "three"));
        assert!(matches!(items[4].body, Body::Interrupt));
        assert_eq!(items[8].key, "r:3:0");
        assert!(matches!(&items[7].body, Body::ToolResult { content, .. } if content == "two"));
        assert!(matches!(items[9].body, Body::Turn { .. }));
        assert_eq!(r.completed_answer_turn("r:3:0").as_deref(), Some("b"));
        assert_eq!(r.completed_answer_turn("r:2:0"), None);
        assert_eq!(r.rewind_point("r:8:0"), Some(Some("b".into())));
        let mut replay = Rollout::new("x".into());
        replay.feed((first + &late).as_bytes());
        assert_eq!(r.items, replay.items);

        let failed = event(json!({"type":"task_complete","turn_id":"c","error":{"message":"usage limit"},"duration_ms":2}));
        r.feed(failed.as_bytes());
        let Change::Upsert { start, items } = r.feed(cmd("c","four").as_bytes()) else { panic!() };
        assert_eq!(start, 12);
        assert!(matches!(&items[2].body, Body::Error { text } if text == "usage limit"));
        assert!(matches!(items[3].body, Body::Turn { .. }));
    }

    #[test]
    fn steered_message_is_mid_turn() {
        let user = |turn: &str, text: &str| {
            line(json!({ "type": "event_msg", "payload": { "type": "item_completed", "turn_id": turn, "item": { "type": "UserMessage", "id": text, "content": [{ "type": "text", "text": text }] } } }))
        };
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let text = [user("t1", "跑一下"), done(json!({ "type": "CommandExecution", "id": "c", "command": "ls", "status": "completed" })), user("t1", "顺便"), user("t2", "下一轮")].concat();
        r.feed(text.as_bytes());
        let mids: Vec<bool> = r.items(0, r.len()).iter().filter_map(|i| if let Body::User { mid, .. } = i.body { Some(mid) } else { None }).collect();
        assert_eq!(mids, [false, true, false]);
        // 编辑重发：第一轮的从头开，第二轮的接在 t1 后面，插话进来的不能改
        assert_eq!(r.rewind_point("r:0:0"), Some(None));
        assert_eq!(r.rewind_point("r:2:0"), None);
        assert_eq!(r.rewind_point("r:3:0"), Some(Some("t1".into())));
        assert_eq!(r.rewind_point("r:1:0"), None);
    }

    #[test]
    fn switched_history_uses_only_conversation_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-test.jsonl");
        let text = [("developer", "private"), ("user", "<environment_context>"), ("user", "task"), ("assistant", "answer")]
            .map(|(role, text)| line(json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":"input_text","text":text}]}}))).concat();
        std::fs::write(&path, &text).unwrap();
        let items = switch_history(&path).unwrap();
        assert_eq!(items.len(), 2);
        let mut rollout = Rollout::new(path);
        rollout.feed(text.as_bytes());
        assert_eq!(rollout.len(), 2);
        rollout.feed(line(json!({"type":"event_msg","payload":{"type":"task_started"}})).as_bytes());
        rollout.feed(text.as_bytes());
        assert_eq!(rollout.len(), 2);
    }

    #[test]
    fn codex_switch_legacy_requires_provider_change_and_full_parent() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("rollout-a.jsonl");
        let child = dir.path().join("rollout-b.jsonl");
        let meta = |id: &str, provider: &str| json!({"type":"session_meta","payload":{"id":id,"originator":"looklook","model_provider":provider}});
        std::fs::write(&parent, meta("a", "openai").to_string()).unwrap();
        let mut branch = meta("b", "openai");
        branch["payload"]["history_base"] = json!({"thread_id":"a","end_byte_offset":parent.metadata().unwrap().len()});
        std::fs::write(&child, branch.to_string()).unwrap();
        assert!(legacy_switches(&child, "b").is_none());
        branch["payload"]["model_provider"] = json!("looklook-test");
        std::fs::write(&child, branch.to_string()).unwrap();
        assert_eq!(legacy_switches(&child, "b").unwrap(), ["a", "b"]);
        std::fs::write(parent, "changed").unwrap();
        assert!(legacy_switches(&child, "b").is_none());
    }

    #[test]
    fn forked_rollout_reads_parent_prefix() {
        // 分页的对话：子对话只记着接在父对话前多少字节后面
        let dir = std::env::temp_dir().join(format!("ll-rollout-fork-{}", std::process::id()));
        let day = dir.join("sessions/2026/11/06");
        std::fs::create_dir_all(&day).unwrap();
        let user = |turn: &str, text: &str| {
            line(json!({ "type": "event_msg", "payload": { "type": "item_completed", "turn_id": turn, "item": { "type": "UserMessage", "id": text, "content": [{ "type": "text", "text": text }] } } }))
        };
        let meta = |id: &str, base: Option<(&str, usize)>| {
            let mut p = json!({ "id": id, "cli_version": "0.157.1" });
            if let Some((t, n)) = base {
                p["history_base"] = json!({ "thread_id": t, "end_byte_offset": n, "end_ordinal_exclusive": 9 });
            }
            line(json!({ "type": "session_meta", "payload": p }))
        };
        let pid = "0000aaaa-0000-0000-0000-000000000001";
        let cid = "0000aaaa-0000-0000-0000-000000000002";
        let kept = meta(pid, None) + &user("t1", "APPLE");
        std::fs::write(day.join(format!("rollout-2026-11-06T01-00-00-{pid}.jsonl")), kept.clone() + &user("t2", "BANANA")).unwrap();
        let child = day.join(format!("rollout-2026-11-06T01-01-00-{cid}.jsonl"));
        std::fs::write(&child, meta(cid, Some((pid, kept.len()))) + &user("t3", "CHERRY")).unwrap();
        let mut r = Rollout::new(child.clone());
        let ch = r.poll().unwrap();
        assert!(matches!(ch, Change::Upsert { start: 0, ref items } if items.len() == 2));
        let texts: Vec<String> = r.items(0, r.len()).iter().filter_map(|i| if let Body::User { text, .. } = &i.body { Some(text.clone()) } else { None }).collect();
        assert_eq!(texts, ["APPLE", "CHERRY"], "父对话里被丢掉的那轮不显示");
        // 行号接着往下数：父对话 2 行，子对话的用户消息在第 3 行
        assert_eq!(r.items(1, 2)[0].key, "r:3:0");
        assert_eq!(r.full_item("r:3:0").unwrap()["payload"]["item"]["id"], "CHERRY");
        assert_eq!(r.full_item("r:1:0").unwrap()["payload"]["item"]["id"], "APPLE");
        assert_eq!(r.rewind_point("r:3:0"), Some(Some("t1".into())), "改子对话的第一句：接在父对话的上一轮后面");
        // 子对话接着写：增量
        std::fs::OpenOptions::new().append(true).open(&child).unwrap().write_all(user("t4", "DATE").as_bytes()).unwrap();
        assert!(matches!(r.poll().unwrap(), Change::Upsert { start: 2, .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn injected_note_shows_once() {
        let msg = |text: &str| json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] });
        let note = format!("{} type=\"handoff\"{}>\n带过来的\n</looklook-event>", crate::assistant::EVENT_OPEN, crate::assistant::NOTE_ATTR);
        assert!(injected_event(&msg(&note)).is_some());
        // 普通发送的事件（另有 UserMessage）、Codex 自己的环境说明：不重复显示
        let sent = format!("{} type=\"done\">\n做完了\n</looklook-event>", crate::assistant::EVENT_OPEN);
        assert!(injected_event(&msg(&sent)).is_none());
        assert!(injected_event(&msg("<environment_context>\n</environment_context>")).is_none());
        assert!(injected_event(&json!({ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": note }] })).is_none());
    }

    #[test]
    fn user_image_from_response_item() {
        let dir = std::env::temp_dir().join(format!("ll-codex-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-x.jsonl");
        let png = "iVBORw0KGgo=";
        let text = [
            line(json!({ "type": "session_meta", "payload": {} })),
            line(json!({ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [
                { "type": "input_text", "text": "看图" }, { "type": "input_image", "image_url": format!("data:image/png;base64,{png}") }, { "type": "input_text", "text": "</image>" }] } })),
            line(json!({ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [
                { "type": "input_text", "text": "<environment_context/>" }] } })),
            done(json!({ "type": "UserMessage", "id": "u", "content": [{ "type": "text", "text": "看图" }, { "type": "local_image", "path": "/gone/a.png" }] })),
            done(json!({ "type": "AgentMessage", "id": "m", "content": [{ "type": "Text", "text": "红色" }] })),
        ]
        .concat();
        std::fs::write(&path, text).unwrap();
        let (mime, bytes) = user_image(&path, "r:3:0", 0).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");
        assert!(user_image(&path, "r:3:0", 1).is_none(), "只有一张");
        assert!(user_image(&path, "r:4:0", 0).is_none(), "不是用户消息");
        assert!(user_image(&path, "r:9:0", 0).is_none());
        assert!(data_url("data:text/html;base64,PGI+").is_none(), "只认图片");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_rejection_records_a_safe_category_without_creating_a_thread() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        r.feed(done(json!({"type":"CollabAgentToolCall","tool":"spawnAgent","status":"failed","error":{"message":"no open slots (private path)"}})).as_bytes());
        let items = r.items(0, r.len());
        assert_eq!(items.len(), 1);
        assert!(matches!(&items[0].body, Body::AgentDispatchError {reason} if reason == "thread_limit"));
    }

    #[test]
    fn subagent_card_and_answers() {
        let sub = |kind: &str, id: &str| done(json!({ "type": "SubAgentActivity", "id": id, "kind": kind, "model": "gpt-6-luna", "agent_thread_id": "01a1-c31d", "agent_path": "/root/helper" }));
        let answer = |text: &str| line(json!({ "type": "response_item", "payload": { "type": "agent_message", "author": "/root/helper", "recipient": "/root",
            "content": [{ "type": "input_text", "text": format!("Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/helper\nPayload:\n{text}") }] } }));
        let other = line(json!({ "type": "response_item", "payload": { "type": "agent_message", "author": "/root/helper", "recipient": "/root",
            "content": [{ "type": "input_text", "text": "Message Type: MESSAGE\nPayload:\n" }, { "type": "encrypted_content", "encrypted_content": "x" }] } }));
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let text = [sub("started", "call_1"), sub("interacted", "call_2"), other, sub("completed", "c"), answer("4"), answer("又做完了")].concat();
        r.feed(text.as_bytes());
        let items = r.items(0, r.len());
        assert_eq!(items.len(), 4, "{items:?}");
        let Body::Assistant { blocks, .. } = &items[0].body else { panic!() };
        assert!(matches!(&blocks[0], Block::ToolUse { id, name, input, .. } if id == "call_1" && name == "Agent" && input["description"] == "helper" && input["agent_thread_id"] == "01a1-c31d"));
        assert!(matches!(&items[1].body, Body::ToolResult { tool_use_id, content, extra: Some(e), .. } if tool_use_id == "call_1" && content == "4" && e["agentId"] == "01a1-c31d"));
        // 第二次交回：另起一张卡片
        assert!(matches!(&items[2].body, Body::Assistant { blocks, .. } if matches!(&blocks[0], Block::ToolUse { name, .. } if name == "Agent")));
        assert!(matches!(&items[3].body, Body::ToolResult { content, .. } if content == "又做完了"));
        // 不认识的子代理交回的不显示
        let mut r2 = Rollout::new(PathBuf::from("y.jsonl"));
        r2.feed(answer("?").as_bytes());
        assert_eq!(r2.len(), 0);
    }

    #[test]
    fn finds_subagent_rollout() {
        let root = std::env::temp_dir().join(format!("ll-codex-sub-{}", std::process::id()));
        let day = root.join("sessions/2026/10/26");
        let next = root.join("sessions/2026/10/27");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(&next).unwrap();
        let main = day.join("rollout-2026-10-26T05-06-06-01a1-83e3.jsonl");
        std::fs::write(&main, "").unwrap();
        std::fs::write(day.join("rollout-2026-10-26T05-06-22-01a1-c31d.jsonl"), "").unwrap();
        std::fs::write(next.join("rollout-2026-10-27T00-00-01-0bad-cafe.jsonl"), "").unwrap();
        assert!(find_rollout(&main, "01a1-c31d").unwrap().ends_with("rollout-2026-10-26T05-06-22-01a1-c31d.jsonl"));
        assert!(find_rollout(&main, "0bad-cafe").unwrap().ends_with("rollout-2026-10-27T00-00-01-0bad-cafe.jsonl"), "跨天");
        assert!(find_rollout(&main, "../x").is_none());
        assert!(find_rollout(&main, "ffff").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incremental() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let a = done(json!({ "type": "UserMessage", "id": "u", "content": [{ "type": "text", "text": "hi" }] }));
        let (head, tail) = a.split_at(20);
        assert_eq!(r.feed(head.as_bytes()), Change::None, "半行先留着");
        assert!(matches!(r.feed(tail.as_bytes()), Change::Upsert { start: 0, .. }));
        let b = done(json!({ "type": "AgentMessage", "id": "m", "content": [{ "type": "Text", "text": "yo" }] }));
        assert!(matches!(r.feed(b.as_bytes()), Change::Upsert { start: 1, .. }));
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn interrupted_and_quota_turns_keep_their_own_duration() {
        let mut r = Rollout::new(PathBuf::new());
        let event = |sec: u8, payload: Value| line(json!({
            "type": "event_msg", "timestamp": format!("2026-10-18T04:35:{sec:02}Z"), "payload": payload
        }));
        r.feed(event(1, json!({"type":"task_started","turn_id":"a"})).as_bytes());
        r.feed(event(9, json!({"type":"turn_aborted","turn_id":"a"})).as_bytes());
        assert_eq!(r.items[0].body, Body::Interrupt);
        assert_eq!(r.items[1].body, Body::Turn { ms: 8000 });
        r.feed(event(10, json!({"type":"task_started","turn_id":"b"})).as_bytes());
        r.feed(event(11, json!({"type":"error","message":"stream disconnected"})).as_bytes());
        r.feed(event(13, json!({"type":"error","message":"You've hit your usage limit."})).as_bytes());
        assert_eq!(r.items[4].body, Body::Turn { ms: 3000 });
        let change = r.feed(event(14, json!({"type":"task_complete","turn_id":"b","duration_ms":3250})).as_bytes());
        assert!(matches!(change, Change::Upsert { start: 4, .. }));
        assert_eq!(r.items[4].body, Body::Turn { ms: 3250 });
        r.feed(event(20, json!({"type":"task_started","turn_id":"c"})).as_bytes());
        r.feed(event(22, json!({"type":"turn_aborted","turn_id":"old"})).as_bytes());
        assert_eq!(r.items[5].body, Body::Interrupt);
        r.feed(event(24, json!({"type":"task_complete","turn_id":"c","error":{"message":"usage limit"}})).as_bytes());
        assert_eq!(r.items[7].body, Body::Turn { ms: 4000 });
        r.feed(event(25, json!({"type":"turn_aborted","turn_id":"d","duration_ms":532})).as_bytes());
        assert_eq!(r.items[9].body, Body::Turn { ms: 532 });
    }

    /// 出错结束的一轮（接口 503 等）：没有回复，要显示原因（以前对话页只有问题和用时，看着像空的）
    #[test]
    fn failed_turn_shows_error() {
        let mut r = Rollout::new(PathBuf::from("x.jsonl"));
        let text = [
            done(json!({ "type": "UserMessage", "id": "u", "content": [{ "type": "text", "text": "hi" }] })),
            line(json!({ "type": "event_msg", "payload": { "type": "task_complete", "duration_ms": 3000, "last_agent_message": null,
                "error": { "message": "unexpected status 503 Service Unavailable" } } })),
            line(json!({ "type": "event_msg", "payload": { "type": "thread_goal_updated", "goal": { "status": "active" } } })),
            line(json!({ "type": "event_msg", "payload": { "type": "thread_goal_cleared" } })),
            line(json!({ "type": "event_msg", "payload": { "type": "error", "message": "stream disconnected" } })),
        ]
        .concat();
        r.feed(text.as_bytes());
        let bodies: Vec<Body> = r.items(0, r.len()).into_iter().map(|i| i.body).collect();
        assert_eq!(bodies[1], Body::Error { text: "unexpected status 503 Service Unavailable".into() });
        assert_eq!(bodies[2], Body::Turn { ms: 3000 }, "用时还在最后（对话页按它判断这一轮结束了）");
        assert_eq!(bodies[3], Body::Error { text: "stream disconnected".into() });
        assert_eq!(r.stats().unknown, 0);
    }

    /// 本机真实的 rollout（有就读）：不能有解析失败的行
    #[test]
    fn real_rollouts_if_present() {
        let Some(home) = dirs::home_dir() else { return };
        let mut files = vec![];
        let mut stack = vec![home.join(".codex").join("sessions")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "jsonl") {
                    files.push(p);
                }
            }
        }
        files.sort();
        for f in files.iter().rev().take(20) {
            let mut r = Rollout::new(f.clone());
            r.poll().unwrap();
            assert_eq!(r.stats().failed, 0, "{}", f.display());
            // 用户发的图片都能取出来
            for it in r.items(0, r.len()) {
                if let Body::User { images, .. } = it.body {
                    for n in 0..images as usize {
                        assert!(user_image(f, &it.key, n).is_some(), "{} {} #{n}", f.display(), it.key);
                    }
                }
            }
        }
    }
}

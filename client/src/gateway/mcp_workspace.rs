//! 工作区 MCP 工具组：
//! - **项目运行动作**（`run_actions`）：`run_action_list`、`run_action_start`、`run_action_stop`、`run_action_logs`
//! - **会话实时分享**（`session_share`）：`session_share_create`、`session_share_revoke`
//! - **跨会话看板与检索**（`sessions`）：`session_list`、`session_summary`、`session_search`

use std::path::Path;

use serde_json::{json, Value};

use super::chat_share_api::PUBLIC_PAGE_PREFIX;
use super::mcp::{self, Tool, ToolError, ToolGroup};
use super::App;
use crate::error::LocalError;
use crate::instances::{Input, View};
use crate::members::{self, Caller, Perm, Via};
use crate::{chat_share, history, run_actions, share_origin};

const LOG_BYTES_MAX: usize = 32 * 1024;

/// 在启动时向 `/mcp` 注册三个工作区工具组（`run_actions`、`session_share`、`sessions`）
pub fn register_mcp() {
    register_run_actions();
    register_session_share();
    register_sessions();
}

fn current_session_id(caller: &Caller) -> Option<&str> {
    match &caller.via {
        Via::Mcp { session: Some(id) } => Some(id.as_str()),
        _ => None,
    }
}

fn resolve_workdir(app: &App, caller: &Caller, args: &Value) -> Result<String, ToolError> {
    if let Some(w) = args.get("workdir").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        run_actions::check_workdir(w)?;
        return Ok(w.to_string());
    }
    if let Some(sid) = current_session_id(caller) {
        if let Some(row) = app.store.instance(sid).ok().flatten() {
            if !row.workdir.trim().is_empty() {
                run_actions::check_workdir(&row.workdir)?;
                return Ok(row.workdir);
            }
        }
    }
    Err(ToolError::failed("INVALID_ARGUMENT", "workdir is required when not running inside a Looklook session"))
}

fn resolve_session_id(caller: &Caller, args: &Value) -> Result<String, ToolError> {
    if let Some(id) = args.get("session_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(id.to_string());
    }
    if let Some(sid) = current_session_id(caller) {
        return Ok(sid.to_string());
    }
    Err(ToolError::failed("INVALID_ARGUMENT", "session_id is required when not running inside a Looklook session"))
}

// ---------------- 1. 项目运行动作（run_actions） ----------------

fn visible_terminal(app: &App, caller: &Caller) -> bool {
    members::can(app, caller, Perm::Terminal)
}

async fn run_bound(app: &App, workdir: &str, key: &str) -> Option<View> {
    let bkey = run_actions::binding_key(workdir, key);
    let id: String = app.store.get(&bkey).ok().flatten()?;
    match app.instances.get(&id).await {
        Ok(v) => Some(v),
        Err(_) => {
            let _ = app.store.remove(&bkey);
            None
        }
    }
}

async fn run_state(app: &App, v: &View) -> Value {
    let jobs = if v.task_alive == Some(true) {
        crate::proctree::has_children(&app.instances.pane_pids(&v.row.id).await)
    } else {
        Some(false)
    };
    json!({
        "id": v.row.id,
        "running": v.running,
        "task_alive": v.task_alive,
        "busy": v.busy,
        "jobs": jobs,
        "started_at": v.started_at,
    })
}

fn clip_tail_lines(text: &str, max_lines: usize, max_bytes: usize) -> (String, bool) {
    let lines: Vec<&str> = text.lines().collect();
    let mut truncated = lines.len() > max_lines;
    let slice = if lines.len() > max_lines { &lines[lines.len() - max_lines..] } else { &lines[..] };
    let mut joined = slice.join("\n");
    if joined.len() > max_bytes {
        truncated = true;
        let mut start = joined.len() - max_bytes;
        while start < joined.len() && !joined.is_char_boundary(start) {
            start += 1;
        }
        joined = joined[start..].to_string();
    }
    (joined, truncated)
}

fn register_run_actions() {
    mcp::register(ToolGroup {
        name: "run_actions",
        instructions: "Run actions (run_action_list, run_action_start, run_action_stop, run_action_logs): ONLY use when the user asks to manage configured Looklook project run actions (e.g. dev servers/scripts) rather than running a one-off shell command.".into(),
        instructions_fn: None,
        visible: visible_terminal,
        tools: vec![
            Tool::new(
                json!({
                    "name": "run_action_list",
                    "title": "List project run actions",
                    "description": "List configured Looklook run actions (saved in Looklook or .codex/environments/*.toml) for a project directory, along with their running status and auto-detected suggestions. Omit workdir to use the current session's directory.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "workdir": { "type": "string", "description": "Optional project directory path (defaults to current session workdir)" }
                        }
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        members::require(&app, &caller, Perm::Terminal)?;
                        let workdir = resolve_workdir(&app, &caller, &args)?;
                        let (actions, codex_files) = run_actions::actions(&app.store, &workdir);
                        let mut items = Vec::with_capacity(actions.len());
                        for a in actions {
                            let inst = match run_bound(&app, &workdir, &a.key).await {
                                Some(v) => run_state(&app, &v).await,
                                None => Value::Null,
                            };
                            let mut item = serde_json::to_value(&a).unwrap_or(Value::Null);
                            item["inst"] = inst;
                            items.push(item);
                        }
                        let dir = workdir.clone();
                        let suggestions = tokio::task::spawn_blocking(move || run_actions::suggest(Path::new(&dir)))
                            .await
                            .unwrap_or_default();
                        Ok(json!({ "workdir": workdir, "actions": items, "codex_files": codex_files, "suggestions": suggestions }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "run_action_start",
                    "title": "Start or restart a project run action",
                    "description": "Start (or restart if already created) a configured Looklook project run action by its key from run_action_list. Omit workdir to use the current session's directory.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "Action key from run_action_list" },
                            "workdir": { "type": "string", "description": "Optional project directory path (defaults to current session workdir)" }
                        },
                        "required": ["key"]
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        members::require(&app, &caller, Perm::Terminal)?;
                        let workdir = resolve_workdir(&app, &caller, &args)?;
                        let key = args.get("key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            .ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "key is required"))?;
                        let a = run_actions::find(&app.store, &workdir, key)
                            .ok_or_else(|| ToolError::failed("NOT_FOUND", "No run action with that key. Call run_action_list first."))?;
                        let line = run_actions::command_line(&app.paths.home, &workdir, &a)?;
                        let name = run_actions::session_name(&a);
                        let v = match run_bound(&app, &workdir, &a.key).await {
                            Some(v) => {
                                let id = v.row.id.clone();
                                members::require(&app, &caller, Perm::WriteSession(&id))?;
                                if v.row.command != line || v.row.workdir != a.cwd || v.row.name != name || v.row.launch != "custom" {
                                    let input = Input {
                                        name: Some(name),
                                        workdir: Some(a.cwd.clone()),
                                        launch: Some("custom".into()),
                                        command: Some(line),
                                        ..Default::default()
                                    };
                                    app.instances.update(&id, input).await?;
                                }
                                app.instances.restart(&id).await?
                            }
                            None => {
                                let input = Input {
                                    name: Some(name),
                                    workdir: Some(a.cwd.clone()),
                                    launch: Some("custom".into()),
                                    command: Some(line),
                                    name_custom: Some(true),
                                    auto_start: Some(false),
                                    ..Default::default()
                                };
                                let v = app.instances.create(input).await?;
                                let id = v.row.id.clone();
                                app.store.set(&run_actions::binding_key(&workdir, &a.key), &id).map_err(LocalError::from)?;
                                app.store
                                    .set(&run_actions::mark_key(&id), &run_actions::Mark { workdir: workdir.clone(), key: a.key.clone() })
                                    .map_err(LocalError::from)?;
                                app.instances.start(&id).await?
                            }
                        };
                        Ok(json!({ "workdir": workdir, "key": a.key, "inst": run_state(&app, &v).await }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "run_action_stop",
                    "title": "Stop a project run action",
                    "description": "Stop a running Looklook project run action by its key (sends Ctrl+C first, then stops the terminal session if still running). Omit workdir to use the current session's directory.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "Action key from run_action_list" },
                            "workdir": { "type": "string", "description": "Optional project directory path (defaults to current session workdir)" }
                        },
                        "required": ["key"]
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        members::require(&app, &caller, Perm::Terminal)?;
                        let workdir = resolve_workdir(&app, &caller, &args)?;
                        let key = args.get("key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            .ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "key is required"))?;
                        let Some(v) = run_bound(&app, &workdir, key).await else {
                            return Ok(json!({ "workdir": workdir, "key": key, "stopped": false, "inst": Value::Null }));
                        };
                        let id = v.row.id.clone();
                        members::require(&app, &caller, Perm::WriteSession(&id))?;
                        if v.task_alive == Some(true) && app.instances.send_keys(&id, &["C-c"]).await.is_ok() {
                            for _ in 0..12 {
                                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                                let pids = app.instances.pane_pids(&id).await;
                                if pids.is_empty() || crate::proctree::has_children(&pids) == Some(false) {
                                    let v = app.instances.get(&id).await?;
                                    return Ok(json!({ "workdir": workdir, "key": key, "stopped": true, "inst": run_state(&app, &v).await }));
                                }
                            }
                        }
                        app.instances.stop(&id).await?;
                        let v = app.instances.get(&id).await?;
                        Ok(json!({ "workdir": workdir, "key": key, "stopped": true, "inst": run_state(&app, &v).await }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "run_action_logs",
                    "title": "Read recent output of a project run action",
                    "description": "Read recent terminal output from a Looklook project run action's bound session (capped at 500 lines / 32 KB). Omit workdir to use the current session's directory.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "Action key from run_action_list" },
                            "workdir": { "type": "string", "description": "Optional project directory path (defaults to current session workdir)" },
                            "lines": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Tail line count (default 100, max 500)" }
                        },
                        "required": ["key"]
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        members::require(&app, &caller, Perm::Terminal)?;
                        let workdir = resolve_workdir(&app, &caller, &args)?;
                        let key = args.get("key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            .ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "key is required"))?;
                        let lines = (args.get("lines").and_then(Value::as_u64).unwrap_or(100) as usize).clamp(1, 500);
                        let Some(v) = run_bound(&app, &workdir, key).await else {
                            return Err(ToolError::failed("NOT_RUNNING", "This run action has no session yet. Start it with run_action_start first."));
                        };
                        members::require(&app, &caller, Perm::ReadSession(&v.row.id))?;
                        let raw = match app.instances.recent_output(&v.row.id).await {
                            Some(s) => s,
                            None => app.instances.text(&v.row.id).await.unwrap_or_default(),
                        };
                        let (output, truncated) = clip_tail_lines(&raw, lines, LOG_BYTES_MAX);
                        Ok(json!({
                            "workdir": workdir,
                            "key": key,
                            "inst": run_state(&app, &v).await,
                            "output": output,
                            "truncated": truncated,
                        }))
                    })
                },
            ),
        ],
    });
}

// ---------------- 2. 会话分享链接（session_share） ----------------

fn register_session_share() {
    mcp::register(ToolGroup {
        name: "session_share",
        instructions: "Session share (session_share_create, session_share_revoke): ONLY call when the user explicitly asks to share a live read-only link to a session or revoke one.".into(),
        instructions_fn: None,
        visible: mcp::visible_to_all,
        tools: vec![
            Tool::new(
                json!({
                    "name": "session_share_create",
                    "title": "Create a live read-only session share link",
                    "description": "Create a live read-only share link (/s/chat/{token}) for a Looklook session. ONLY call when the user explicitly asks to share a session link. Omit session_id to share the current session.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "session_id": { "type": "string", "description": "Optional Looklook session ID (defaults to current session)" },
                            "title": { "type": "string", "description": "Optional custom share title" },
                            "include_tools": { "type": "boolean", "description": "Whether to show tool calls/thinking (default true)" },
                            "ttl_hours": { "type": "integer", "description": "Expiry in hours (omit or <= 0 for no expiry, max 8760)" }
                        }
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": false }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let sid = resolve_session_id(&caller, &args)?;
                        members::require(&app, &caller, Perm::WriteSession(&sid))?;
                        let view = app.instances.get(&sid).await?;
                        let brief_title = app.chat.brief(&sid).and_then(|b| b["title"].as_str().map(String::from));
                        let title = args
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                            .or(brief_title)
                            .unwrap_or_else(|| view.row.name.clone());
                        let include_tools = args.get("include_tools").and_then(Value::as_bool).unwrap_or(true);
                        let ttl_hours = args.get("ttl_hours").and_then(Value::as_i64);
                        let share = chat_share::create_share(
                            &app.store,
                            &sid,
                            Some(&title),
                            Some(&view.row.launch),
                            include_tools,
                            caller.id(),
                            ttl_hours,
                        )?;
                        let path = format!("{PUBLIC_PAGE_PREFIX}{}", share.token);
                        let urls: Vec<Value> = share_origin::resolve_origins(&app)
                            .into_iter()
                            .map(|o| json!({ "url": format!("{}{}", o.origin, path), "kind": o.kind, "public": o.public }))
                            .collect();
                        Ok(json!({ "share": share, "path": path, "urls": urls }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "session_share_revoke",
                    "title": "Revoke a session share link",
                    "description": "Revoke an existing Looklook session share link by its token. ONLY call when the user explicitly asks to revoke a share link.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "token": { "type": "string", "description": "Share token to revoke" }
                        },
                        "required": ["token"]
                    },
                    "annotations": { "readOnlyHint": false, "destructiveHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let token = args.get("token").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            .ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "token is required"))?;
                        let share = chat_share::get_share(&app.store, token)?.ok_or_else(LocalError::not_found)?;
                        if share.created_by != caller.id() {
                            members::require(&app, &caller, Perm::WriteSession(&share.instance_id))?;
                        }
                        let revoked = chat_share::revoke_share(&app.store, token)?;
                        Ok(json!({ "revoked": revoked, "token": token, "session_id": share.instance_id }))
                    })
                },
            ),
        ],
    });
}

// ---------------- 3. 跨会话看板与检索（sessions） ----------------

fn extract_snapshot_messages(snap: &Value, max_messages: usize, max_chars: usize) -> Vec<Value> {
    let Some(items) = snap.get("items").and_then(Value::as_array) else {
        return vec![];
    };
    let mut picked = Vec::new();
    for item in items.iter().rev() {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "user" | "assistant" | "text" | "error") {
            continue;
        }
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| item.get("content").and_then(Value::as_str))
            .map(str::trim)
            .unwrap_or("");
        if text.is_empty() {
            continue;
        }
        picked.push((kind.to_string(), text.to_string()));
        if picked.len() >= max_messages {
            break;
        }
    }
    picked.reverse();
    let per_cap = (max_chars / picked.len().max(1)).max(200);
    let mut remaining = max_chars;
    let mut out = Vec::with_capacity(picked.len());
    for (kind, text) in picked {
        if remaining == 0 {
            break;
        }
        let budget = per_cap.min(remaining);
        let clipped = clip_chars(&text, budget);
        remaining = remaining.saturating_sub(clipped.chars().count());
        out.push(json!({ "role": kind, "text": clipped }));
    }
    out
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn match_workdir(actual: &str, filter: &str) -> bool {
    if history::same_dir(actual, filter) {
        return true;
    }
    let a = actual.trim_end_matches(['/', '\\']).to_lowercase();
    let f = filter.trim_end_matches(['/', '\\']).to_lowercase();
    !f.is_empty() && a.contains(&f)
}

fn snippet_around(haystack: &str, needle_lower: &str, radius: usize) -> String {
    let low = haystack.to_lowercase();
    let Some(byte_pos) = low.find(needle_lower) else {
        return clip_chars(haystack, radius * 2);
    };
    let char_idx = low[..byte_pos].chars().count();
    let chars: Vec<char> = haystack.chars().collect();
    let start = char_idx.saturating_sub(radius);
    let end = (char_idx + needle_lower.chars().count() + radius).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    s.replace('\n', " ")
}

// Local translated titles (also mirrored to the instance name) belong only
// to the UI. Filter before composing search snippets as well as list results.
fn model_metadata(app: &App, row: &crate::store::InstanceRow) -> (String, Option<Value>) {
    let mut brief = app.chat.brief(&row.id);
    if row.launch == "claude" && (app.translator.is_enabled() || crate::chat::binding(&app.store, &row.id)
        .and_then(|b| history::local_claude_title(&app.store, &b.session_id)).is_some()) {
        if let Some(Value::Object(fields)) = brief.as_mut() {
            fields.remove("title");
            fields.remove("first_prompt");
        }
        return (row.id.clone(), brief);
    }
    (row.name.clone(), brief)
}

fn register_sessions() {
    mcp::register(ToolGroup {
        name: "sessions",
        instructions: "Sessions (session_list, session_summary, session_search): ONLY call when the user asks about other Looklook sessions, what another session is working on, or context from another session.".into(),
        instructions_fn: None,
        visible: mcp::visible_to_all,
        tools: vec![
            Tool::new(
                json!({
                    "name": "session_list",
                    "title": "List Looklook sessions",
                    "description": "List Looklook sessions visible to the current member with board status (working/attn/ended/idle/stopped), title, workdir, and current activity. ONLY call when the user asks about other sessions.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "workdir": { "type": "string", "description": "Optional project directory filter" },
                            "running_only": { "type": "boolean", "description": "If true, only return currently running sessions (default false)" },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Max sessions to return (default 20, max 50)" }
                        }
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let workdir_filter = args.get("workdir").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                        let running_only = args.get("running_only").and_then(Value::as_bool).unwrap_or(false);
                        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize).clamp(1, 50);
                        let cur = current_session_id(&caller);
                        let all = app.instances.list().await?;
                        let mut rows: Vec<((i64, String), Value)> = Vec::new();
                        for v in all {
                            if !members::can(&app, &caller, Perm::ReadSession(&v.row.id)) {
                                continue;
                            }
                            if running_only && !v.running {
                                continue;
                            }
                            if let Some(wf) = workdir_filter {
                                if !match_workdir(&v.row.workdir, wf) {
                                    continue;
                                }
                            }
                            let (name, brief) = model_metadata(&app, &v.row);
                            let active_at = brief
                                .as_ref()
                                .and_then(|b| b["active_at"].as_i64())
                                .unwrap_or(0)
                                .max(app.chat.turn_at(&v.row.id));
                            let ts = v.started_at.clone().unwrap_or_else(|| v.row.created_at.clone());
                            let title = brief
                                .as_ref()
                                .and_then(|b| b["title"].as_str())
                                .map(String::from)
                                .unwrap_or_else(|| name.clone());
                            rows.push((
                                (active_at, ts),
                                json!({
                                    "id": v.row.id,
                                    "name": name,
                                    "title": title,
                                    "agent": v.row.launch,
                                    "workdir": v.row.workdir,
                                    "running": v.running,
                                    "board": brief.as_ref().and_then(|b| b["board"].as_str()),
                                    "doing": brief.as_ref().map(|b| b["doing"].clone()).unwrap_or(Value::Null),
                                    "task_id": v.task_id,
                                    "is_current": cur == Some(v.row.id.as_str()),
                                    "active_at": active_at,
                                    "created_at": v.row.created_at,
                                }),
                            ));
                        }
                        rows.sort_by(|a, b| b.0.cmp(&a.0));
                        rows.truncate(limit);
                        let sessions: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
                        Ok(json!({ "sessions": sessions, "count": sessions.len() }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "session_summary",
                    "title": "Get a Looklook session's summary and recent messages",
                    "description": "Read a Looklook session's board status, last turn outcome, and recent chat messages (capped). ONLY call when the user asks to inspect another session's progress or context.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "session_id": { "type": "string", "description": "Looklook session ID from session_list or session_search" },
                            "max_messages": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Max recent messages to include (default 6, max 20)" },
                            "max_chars": { "type": "integer", "minimum": 500, "maximum": 12000, "description": "Total character cap for message text (default 4000, max 12000)" }
                        },
                        "required": ["session_id"]
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let sid = args.get("session_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            .ok_or_else(|| ToolError::failed("INVALID_ARGUMENT", "session_id is required"))?;
                        members::require(&app, &caller, Perm::ReadSession(sid))?;
                        let view = app.instances.get(sid).await?;
                        let max_messages = (args.get("max_messages").and_then(Value::as_u64).unwrap_or(6) as usize).clamp(1, 20);
                        let max_chars = (args.get("max_chars").and_then(Value::as_u64).unwrap_or(4000) as usize).clamp(500, 12000);
                        let (name, brief) = model_metadata(&app, &view.row);
                        let messages = match app.chat.snapshot(sid).await {
                            Ok(snap) => extract_snapshot_messages(&snap, max_messages, max_chars),
                            Err(_) => vec![],
                        };
                        Ok(json!({
                            "id": view.row.id,
                            "name": name,
                            "agent": view.row.launch,
                            "workdir": view.row.workdir,
                            "running": view.running,
                            "task_id": view.task_id,
                            "brief": brief.unwrap_or(Value::Null),
                            "recent_messages": messages,
                        }))
                    })
                },
            ),
            Tool::new(
                json!({
                    "name": "session_search",
                    "title": "Search across Looklook sessions",
                    "description": "Search visible Looklook sessions by keywords across session titles, workdirs, board summaries, and recent chat messages. ONLY call when the user asks to find a past or sibling session.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Search keywords (all whitespace-separated words must match, case-insensitive)" },
                            "workdir": { "type": "string", "description": "Optional project directory filter" },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 30, "description": "Max matching sessions to return (default 10, max 30)" }
                        },
                        "required": ["query"]
                    },
                    "annotations": { "readOnlyHint": true }
                }),
                |app, caller, args| {
                    Box::pin(async move {
                        let query = args.get("query").and_then(Value::as_str).map(str::trim).unwrap_or("");
                        if query.is_empty() {
                            return Err(ToolError::failed("INVALID_ARGUMENT", "query is required"));
                        }
                        let terms: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
                        let workdir_filter = args.get("workdir").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize).clamp(1, 30);
                        let all = app.instances.list().await?;
                        let mut hits: Vec<((i64, String), Value)> = Vec::new();
                        for v in all {
                            if !members::can(&app, &caller, Perm::ReadSession(&v.row.id)) {
                                continue;
                            }
                            if let Some(wf) = workdir_filter {
                                if !match_workdir(&v.row.workdir, wf) {
                                    continue;
                                }
                            }
                            let (name, brief) = model_metadata(&app, &v.row);
                            let title = brief
                                .as_ref()
                                .and_then(|b| b["title"].as_str())
                                .map(String::from)
                                .unwrap_or_else(|| name.clone());
                            let meta_blob = format!(
                                "{} {} {} {}",
                                name,
                                title,
                                v.row.workdir,
                                brief
                                    .as_ref()
                                    .and_then(|b| b["turn"]["reply"].as_str())
                                    .unwrap_or("")
                            );
                            let meta_low = meta_blob.to_lowercase();
                            let mut matched_snippet: Option<String> = None;
                            if terms.iter().all(|t| meta_low.contains(t)) {
                                matched_snippet = Some(snippet_around(&meta_blob, &terms[0], 60));
                            } else if v.chat_ui {
                                // Opening a chat snapshot can spawn a worker for every cold session.
                                let Some(bound) = crate::chat::binding(&app.store, &v.row.id) else { continue };
                                let Some(combined) = history::bound_search_text(&v.row.launch, bound).await else { continue };
                                let full_low = format!("{meta_low}\n{}", combined.to_lowercase());
                                if terms.iter().all(|t| full_low.contains(t)) {
                                    matched_snippet = Some(snippet_around(&combined, &terms[0], 80));
                                }
                            }
                            if let Some(snippet) = matched_snippet {
                                let active_at = brief
                                    .as_ref()
                                    .and_then(|b| b["active_at"].as_i64())
                                    .unwrap_or(0)
                                    .max(app.chat.turn_at(&v.row.id));
                                let ts = v.started_at.clone().unwrap_or_else(|| v.row.created_at.clone());
                                hits.push((
                                    (active_at, ts),
                                    json!({
                                        "id": v.row.id,
                                        "name": name,
                                        "title": title,
                                        "agent": v.row.launch,
                                        "workdir": v.row.workdir,
                                        "running": v.running,
                                        "board": brief.as_ref().and_then(|b| b["board"].as_str()),
                                        "snippet": snippet,
                                        "active_at": active_at,
                                        "created_at": v.row.created_at,
                                    }),
                                ));
                            }
                        }
                        hits.sort_by(|a, b| b.0.cmp(&a.0));
                        hits.truncate(limit);
                        let items: Vec<Value> = hits.into_iter().map(|(_, v)| v).collect();
                        Ok(json!({ "hits": items, "count": items.len() }))
                    })
                },
            ),
        ],
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::members::{Member, Role, Source};

    fn test_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let app = crate::ssh_transfer::e2e::app(dir.path(), "http://127.0.0.1:9", "dev-mcp-ws", key);
        (dir, app)
    }

    fn member_caller(id: &str, role: Role, session: Option<&str>) -> Caller {
        Caller {
            member: Member {
                id: id.into(),
                open_id: None,
                name: id.into(),
                avatar: String::new(),
                role,
                source: Source::Invite,
                joined_at: 0,
                groups: vec![],
            },
            via: Via::Mcp { session: session.map(String::from) },
            solo: false,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_actions_list_and_viewer_forbidden() {
        register_mcp();
        let (dir, app) = test_app();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        run_actions::save(
            &app.store,
            proj.to_str().unwrap(),
            vec![run_actions::Saved {
                key: "dev".into(),
                name: "Dev server".into(),
                command: "echo hi".into(),
                icon: String::new(),
            }],
        )
        .unwrap();

        let owner = app.members.owner_caller();
        let out = mcp::call_tool_for_test(&app, &owner, "run_action_list", &json!({ "workdir": proj.to_str().unwrap() }))
            .await
            .unwrap();
        assert_eq!(out["actions"].as_array().unwrap().len(), 1);
        assert_eq!(out["actions"][0]["name"], "Dev server");

        let viewer = member_caller("ou_viewer", Role::Viewer, None);
        match mcp::call_tool_for_test(&app, &viewer, "run_action_list", &json!({ "workdir": proj.to_str().unwrap() })).await {
            Err(ToolError::Failed(v)) => assert_eq!(v["error"], "ROLE_FORBIDDEN"),
            other => panic!("expected ROLE_FORBIDDEN, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_reads_bound_logs_without_opening_chats() {
        use crate::chat::{binding_key, Binding};

        register_mcp();
        let (dir, app) = test_app();
        let caller = member_caller("ou_bob", Role::Member, None);
        let mut ids = vec![];
        for (agent, path, line) in [
            ("agy", "agy/00000000-0000-0000-0000-000000000001", None),
            ("claude", "projects/example/saved.jsonl", Some(json!({
                "type":"assistant", "message":{"content":[{"type":"text","text":"saved needle"},
                    {"type":"thinking","thinking":"hidden-marker"}]}
            }))),
            ("codex", "sessions/2026/01/01/rollout-saved.jsonl", Some(json!({
                "type":"response_item", "payload":{"type":"message","role":"user",
                    "content":[{"type":"input_text","text":"saved needle"}]}
            }))),
        ] {
            let v = app.instances.create(Input {
                launch: Some(agent.into()),
                workdir: Some(dir.path().to_string_lossy().into_owned()),
                chat_ui: Some(true),
                auto_start: Some(false),
                ..Default::default()
            }).await.unwrap();
            assert!(v.chat_ui && !v.running);
            let binding = if let Some(line) = line {
                let file = dir.path().join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, format!("{line}\n")).unwrap();
                Binding { session_id: "saved".into(), transcript_path: file }
            } else {
                Binding { session_id: path.strip_prefix("agy/").unwrap().into(), transcript_path: path.into() }
            };
            app.store.set(&binding_key(&v.row.id), &binding).unwrap();
            ids.push(v.row.id);
        }

        assert!(app.chat.ids().is_empty());
        for (args, count) in [
            (json!({"query":"absent", "limit":1}), 0),
            (json!({"query":"hidden-marker"}), 0),
            (json!({"query":"needle", "workdir":"unrelated-directory"}), 0),
            (json!({"query":"NEEDLE", "limit":1}), 1),
            (json!({"query":"saved needle"}), 2),
        ] {
            let result = mcp::call_tool_for_test(&app, &caller, "session_search", &args).await.unwrap();
            assert!(app.chat.ids().is_empty(), "search must not create live chat state");
            assert_eq!(result["count"], count, "{args}");
        }
        app.instances.set_created_by(&ids[1], "ou_alice").unwrap();
        app.instances.set_private(&ids[1], true).unwrap();
        let result = mcp::call_tool_for_test(&app, &caller, "session_search", &json!({"query":"needle"})).await.unwrap();
        assert_eq!(result["count"], 1);
        assert_eq!(result["hits"][0]["id"], ids[2]);
        assert!(result["hits"][0]["snippet"].as_str().unwrap().contains("needle"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_share_and_cross_session_respect_privacy() {
        register_mcp();
        let (dir, app) = test_app();
        let proj = dir.path().join("repo");
        std::fs::create_dir_all(&proj).unwrap();

        let pub_v = app
            .instances
            .create(Input {
                name: Some("Alpha Fix".into()),
                workdir: Some(proj.to_str().unwrap().into()),
                launch: Some("claude".into()),
                auto_start: Some(false),
                ..Default::default()
            })
            .await
            .unwrap();
        let priv_v = app
            .instances
            .create(Input {
                name: Some("Secret Plan".into()),
                workdir: Some(proj.to_str().unwrap().into()),
                launch: Some("codex".into()),
                auto_start: Some(false),
                ..Default::default()
            })
            .await
            .unwrap();
        app.instances.set_created_by(&priv_v.row.id, "ou_alice").unwrap();
        app.instances.set_private(&priv_v.row.id, true).unwrap();

        let alice = member_caller("ou_alice", Role::Member, Some(&priv_v.row.id));
        let bob = member_caller("ou_bob", Role::Member, Some(&pub_v.row.id));

        // Bob only sees Alpha Fix, not Alice's private session
        let bob_list = mcp::call_tool_for_test(&app, &bob, "session_list", &json!({})).await.unwrap();
        let bob_ids: Vec<&str> = bob_list["sessions"].as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
        assert!(bob_ids.contains(&pub_v.row.id.as_str()));
        assert!(!bob_ids.contains(&priv_v.row.id.as_str()));

        // Bob cannot read summary or search Alice's private session
        assert!(mcp::call_tool_for_test(&app, &bob, "session_summary", &json!({ "session_id": priv_v.row.id })).await.is_err());
        let bob_search = mcp::call_tool_for_test(&app, &bob, "session_search", &json!({ "query": "Secret" })).await.unwrap();
        assert_eq!(bob_search["count"], 0);

        // Alice can find her private session and create/revoke a share for current session by default
        let alice_search = mcp::call_tool_for_test(&app, &alice, "session_search", &json!({ "query": "Secret" })).await.unwrap();
        assert_eq!(alice_search["count"], 1);

        let created = mcp::call_tool_for_test(&app, &alice, "session_share_create", &json!({ "ttl_hours": 24 })).await.unwrap();
        let token = created["share"]["token"].as_str().unwrap().to_string();
        assert_eq!(created["share"]["instance_id"], priv_v.row.id);

        // Bob cannot revoke Alice's private session share
        assert!(mcp::call_tool_for_test(&app, &bob, "session_share_revoke", &json!({ "token": token })).await.is_err());

        // Alice can revoke it
        let revoked = mcp::call_tool_for_test(&app, &alice, "session_share_revoke", &json!({ "token": token })).await.unwrap();
        assert_eq!(revoked["revoked"], true);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn all_registered_instructions_fit_claude_limit() {
        mcp::register_sessions();
        crate::tasks::register_mcp();
        crate::feishu::mcp_people::register_mcp();
        crate::assistant_memory::register_mcp();
        register_mcp();

        let (_dir, app) = test_app();
        let owner = app.members.owner_caller();
        let cfg = mcp::McpConfig::default();
        let text = mcp::instructions_for_test(&app, &owner, &cfg);
        assert!(text.chars().count() < 2048, "instructions too long: {} chars\n{text}", text.chars().count());
        assert!(text.contains("ONLY"));
        assert!(text.contains("run_action_list"));
        assert!(text.contains("session_share_create"));
        assert!(text.contains("session_list"));
        assert!(text.contains("read_session"));
    }
}

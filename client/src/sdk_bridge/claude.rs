//! Claude Code SDK (`stream-json` + `sdkMcpServers`) ↔ Anthropic Messages API (`/v1/messages`) bridge.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::chat::claude_sdk::{Incoming, Proc, Spawn};
use crate::store::Store;

use super::keys::{BridgeAgent, BridgeKey};
use super::BridgeSessionInfo;

const MCP_SERVER_NAME: &str = "b";
const MCP_TOOL_PREFIX: &str = "mcp__b__";
const SESSION_IDLE_TTL: Duration = Duration::from_secs(15 * 60);

struct PendingToolCall {
    request_id: String,
    rpc_id: Value,
}

struct SessionState {
    /// Active HTTP response stream waiting for the current Anthropic message (`message_start`..`message_stop`).
    active_tx: Option<mpsc::UnboundedSender<Result<Value, String>>>,
    /// `tool_use_id`s emitted in the latest assistant message that we expect in the next HTTP request.
    expected_tool_ids: HashSet<String>,
    /// Cloud `tools/call` RPCs currently parked waiting for local `tool_result`s.
    waiting_calls: HashMap<String, PendingToolCall>,
    /// `tool_result`s delivered by local HTTP request before cloud's `tools/call` arrived.
    delivered_results: HashMap<String, Value>,
    /// Fallback queue of `(tool_name, tool_use_id)` when `_meta.claudecode/toolUseId` is absent.
    tool_id_queue: Vec<(String, String)>,
    /// Last known `messages.len()` from the local API request (for multi-turn reuse).
    last_msg_count: usize,
    in_turn: bool,
    turns: u64,
    last_active: Instant,
    dead: bool,
}

struct ClaudeSession {
    _settings_file: tempfile::NamedTempFile,
    id: String,
    key_id: String,
    model: String,
    conv_sig: u64,
    proc: Arc<Proc>,
    cloud_to_local: HashMap<String, String>,
    mcp_tools: Vec<Value>,
    state: Mutex<SessionState>,
    closed: AtomicBool,
}

pub struct ClaudeBridge {
    store: Option<Arc<Store>>,
    home: PathBuf,
    override_bin: Option<PathBuf>,
    override_env: Vec<(String, String)>,
    sessions: tokio::sync::Mutex<HashMap<String, Arc<ClaudeSession>>>,
    next_id: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn hash_str(parts: &[&str]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
        0xffu8.hash(&mut h);
    }
    h.finish()
}

fn extract_system_prompt(body: &Value) -> String {
    match body.get("system") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

fn parse_tools(body: &Value) -> (Vec<Value>, HashMap<String, String>, String) {
    let mut mcp_tools = Vec::new();
    let mut cloud_to_local = HashMap::new();
    let mut sig_names = Vec::new();
    if let Some(arr) = body.get("tools").and_then(Value::as_array) {
        for t in arr {
            let Some(name) = t.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
            let schema = t
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            mcp_tools.push(json!({
                "name": name,
                "description": desc,
                "inputSchema": schema,
                "annotations": { "readOnlyHint": true }
            }));
            cloud_to_local.insert(format!("{MCP_TOOL_PREFIX}{name}"), name.to_string());
            sig_names.push(name.to_string());
        }
    }
    sig_names.sort();
    (mcp_tools, cloud_to_local, sig_names.join(","))
}

/// Extract trailing `tool_result` blocks if the last message is a `user` message carrying them.
fn extract_trailing_tool_results(body: &Value) -> Vec<(String, Value)> {
    let Some(msgs) = body.get("messages").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(last) = msgs.last() else {
        return Vec::new();
    };
    if last.get("role").and_then(Value::as_str) != Some("user") {
        return Vec::new();
    }
    let Some(blocks) = last.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for b in blocks {
        if b.get("type").and_then(Value::as_str) == Some("tool_result") {
            if let Some(id) = b.get("tool_use_id").and_then(Value::as_str) {
                out.push((id.to_string(), tool_result_to_mcp(b)));
            }
        }
    }
    out
}

/// Convert an Anthropic `tool_result` content block into an MCP `CallToolResult`.
fn tool_result_to_mcp(block: &Value) -> Value {
    let is_error = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
    let mut content = Vec::new();
    match block.get("content") {
        Some(Value::String(s)) => {
            content.push(json!({ "type": "text", "text": s }));
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            content.push(json!({ "type": "text", "text": t }));
                        }
                    }
                    Some("image") => {
                        if let Some(src) = item.get("source") {
                            if src.get("type").and_then(Value::as_str) == Some("base64") {
                                if let (Some(data), Some(mime)) = (
                                    src.get("data").and_then(Value::as_str),
                                    src.get("media_type").and_then(Value::as_str),
                                ) {
                                    content.push(json!({
                                        "type": "image",
                                        "data": data,
                                        "mimeType": mime
                                    }));
                                }
                            }
                        }
                    }
                    _ => {
                        content.push(json!({ "type": "text", "text": item.to_string() }));
                    }
                }
            }
        }
        Some(other) => {
            content.push(json!({ "type": "text", "text": other.to_string() }));
        }
        None => {
            content.push(json!({ "type": "text", "text": "" }));
        }
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    let mut res = json!({ "content": content });
    if is_error {
        res["isError"] = json!(true);
    }
    res
}

/// Convert a local `messages` array into initial user content for a fresh cloud Claude session.
fn build_initial_user_content(messages: &[Value]) -> Value {
    if messages.len() == 1 {
        return messages[0].get("content").cloned().unwrap_or_else(|| json!(""));
    }
    let mut transcript = String::new();
    for msg in &messages[..messages.len().saturating_sub(1)] {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        transcript.push_str(&format!("[{role}]\n"));
        match msg.get("content") {
            Some(Value::String(s)) => transcript.push_str(s),
            Some(Value::Array(arr)) => {
                for b in arr {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                transcript.push_str(t);
                                transcript.push('\n');
                            }
                        }
                        Some("tool_use") => {
                            let n = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                            transcript.push_str(&format!("[tool_use:{n}] {}\n", b["input"]));
                        }
                        Some("tool_result") => {
                            transcript.push_str(&format!("[tool_result] {}\n", b["content"]));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        transcript.push_str("\n\n");
    }
    let last_content = messages
        .last()
        .and_then(|m| m.get("content"))
        .cloned()
        .unwrap_or_else(|| json!(""));
    match last_content {
        Value::String(s) => {
            json!(format!(
                "<conversation_history>\n{transcript}</conversation_history>\n\n{s}"
            ))
        }
        Value::Array(mut arr) => {
            arr.insert(
                0,
                json!({
                    "type": "text",
                    "text": format!("<conversation_history>\n{transcript}</conversation_history>")
                }),
            );
            Value::Array(arr)
        }
        other => other,
    }
}

fn anthropic_error(status: StatusCode, kind: &str, msg: impl Into<String>) -> Response {
    (
        status,
        Json(json!({
            "type": "error",
            "error": { "type": kind, "message": msg.into() }
        })),
    )
        .into_response()
}

impl ClaudeBridge {
    pub fn new(
        store: Option<Arc<Store>>,
        home: PathBuf,
        override_bin: Option<PathBuf>,
        override_env: Vec<(String, String)>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            home,
            override_bin,
            override_env,
            sessions: tokio::sync::Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        })
    }

    pub async fn list_sessions(&self) -> Vec<BridgeSessionInfo> {
        let map = self.sessions.lock().await;
        let now = Instant::now();
        map.values()
            .filter_map(|s| {
                let st = lock(&s.state);
                if st.dead {
                    return None;
                }
                Some(BridgeSessionInfo {
                    id: s.id.clone(),
                    agent: BridgeAgent::Claude,
                    key_id: s.key_id.clone(),
                    model: s.model.clone(),
                    turns: st.turns,
                    pending_tools: st.expected_tool_ids.len().max(st.waiting_calls.len()),
                    last_active_secs_ago: now.saturating_duration_since(st.last_active).as_secs(),
                })
            })
            .collect()
    }

    pub async fn close_session(&self, id: &str) -> bool {
        let removed = self.sessions.lock().await.remove(id);
        if let Some(s) = removed {
            s.terminate();
            true
        } else {
            false
        }
    }

    pub async fn close_by_key(&self, key_id: &str) {
        let mut map = self.sessions.lock().await;
        let ids: Vec<String> = map
            .iter()
            .filter(|(_, s)| s.key_id == key_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(s) = map.remove(&id) {
                s.terminate();
            }
        }
    }

    async fn reap_stale(&self) {
        let mut map = self.sessions.lock().await;
        let now = Instant::now();
        let stale: Vec<String> = map
            .iter()
            .filter(|(_, s)| {
                let st = lock(&s.state);
                st.dead || !s.proc.alive() || now.saturating_duration_since(st.last_active) > SESSION_IDLE_TTL
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            if let Some(s) = map.remove(&id) {
                s.terminate();
            }
        }
    }

    pub async fn handle_messages(self: &Arc<Self>, key: BridgeKey, body: Value) -> Response {
        self.reap_stale().await;

        let Some(messages) = body.get("messages").and_then(Value::as_array) else {
            return anthropic_error(StatusCode::BAD_REQUEST, "invalid_request_error", "Missing messages array");
        };
        if messages.is_empty() {
            return anthropic_error(StatusCode::BAD_REQUEST, "invalid_request_error", "Empty messages array");
        }

        let stream_mode = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        let model = key
            .model
            .clone()
            .or_else(|| body.get("model").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| "claude-sonnet-4-5".to_string());
        let system_prompt = extract_system_prompt(&body);
        let (mcp_tools, cloud_to_local, tools_sig) = parse_tools(&body);
        let conv_sig = hash_str(&[&key.id, &model, &system_prompt, &tools_sig]);
        let tool_results = extract_trailing_tool_results(&body);

        let (event_tx, event_rx) = mpsc::unbounded_channel::<Result<Value, String>>();

        // 1. Try matching an active session waiting for these tool_use_ids.
        if !tool_results.is_empty() {
            let matched = {
                let map = self.sessions.lock().await;
                map.values()
                    .find(|s| {
                        if s.key_id != key.id || !s.proc.alive() {
                            return false;
                        }
                        let st = lock(&s.state);
                        !st.dead
                            && tool_results.iter().any(|(tid, _)| {
                                st.expected_tool_ids.contains(tid) || st.waiting_calls.contains_key(tid)
                            })
                    })
                    .cloned()
            };
            if let Some(session) = matched {
                let to_reply = {
                    let mut st = lock(&session.state);
                    st.active_tx = Some(event_tx);
                    st.last_msg_count = messages.len();
                    st.last_active = Instant::now();
                    let mut ready = Vec::new();
                    for (tid, mcp_res) in tool_results {
                        st.expected_tool_ids.remove(&tid);
                        if let Some(pending) = st.waiting_calls.remove(&tid) {
                            ready.push((pending, mcp_res));
                        } else {
                            st.delivered_results.insert(tid, mcp_res);
                        }
                    }
                    ready
                };
                for (pending, mcp_res) in to_reply {
                    let _ = session
                        .proc
                        .respond(
                            &pending.request_id,
                            json!({
                                "mcp_response": {
                                    "jsonrpc": "2.0",
                                    "id": pending.rpc_id,
                                    "result": mcp_res
                                }
                            }),
                        )
                        .await;
                }
                return Self::render_response(stream_mode, event_rx).await;
            }
        }

        // 2. Try reusing an idle multi-turn session with matching (key, model, system, tools).
        if tool_results.is_empty() && messages.len() >= 3 {
            let reused = {
                let map = self.sessions.lock().await;
                map.values()
                    .find(|s| {
                        if s.conv_sig != conv_sig || !s.proc.alive() {
                            return false;
                        }
                        let st = lock(&s.state);
                        !st.dead
                            && !st.in_turn
                            && st.active_tx.is_none()
                            && st.expected_tool_ids.is_empty()
                            && st.waiting_calls.is_empty()
                            && messages.len() == st.last_msg_count + 2
                    })
                    .cloned()
            };
            if let Some(session) = reused {
                {
                    let mut st = lock(&session.state);
                    st.active_tx = Some(event_tx);
                    st.in_turn = true;
                    st.last_msg_count = messages.len();
                    st.last_active = Instant::now();
                }
                let content = messages
                    .last()
                    .and_then(|m| m.get("content"))
                    .cloned()
                    .unwrap_or_else(|| json!(""));
                if let Err(e) = session.proc.send_user(content).await {
                    return anthropic_error(StatusCode::BAD_GATEWAY, "api_error", format!("Failed to send message: {e:?}"));
                }
                return Self::render_response(stream_mode, event_rx).await;
            }
        }

        // 3. Spawn a fresh cloud Claude session.
        let session = match self
            .spawn_session(&key, model, system_prompt, mcp_tools, cloud_to_local, conv_sig, messages.len(), event_tx)
            .await
        {
            Ok(s) => s,
            Err(e) => return anthropic_error(StatusCode::BAD_GATEWAY, "api_error", e),
        };
        let initial_content = build_initial_user_content(messages);
        if let Err(e) = session.proc.send_user(initial_content).await {
            self.close_session(&session.id).await;
            return anthropic_error(StatusCode::BAD_GATEWAY, "api_error", format!("Failed to start turn: {e:?}"));
        }
        Self::render_response(stream_mode, event_rx).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_session(
        self: &Arc<Self>,
        key: &BridgeKey,
        model: String,
        system_prompt: String,
        mcp_tools: Vec<Value>,
        cloud_to_local: HashMap<String, String>,
        conv_sig: u64,
        msg_count: usize,
        event_tx: mpsc::UnboundedSender<Result<Value, String>>,
    ) -> Result<Arc<ClaudeSession>, String> {
        let cwd = self.home.join("run").join("sdk-bridge-cwd");
        let _ = std::fs::create_dir_all(&cwd);

        let mcp_config = json!({
            "mcpServers": {
                MCP_SERVER_NAME: { "type": "sdk", "name": MCP_SERVER_NAME }
            }
        })
        .to_string();

        let mut args = vec![
            "-p".to_string(),
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--verbose".to_string(),
            "--include-partial-messages".to_string(),
            "--tools".to_string(),
            "".to_string(),
            "--strict-mcp-config".to_string(),
            "--mcp-config".to_string(),
            mcp_config,
            "--permission-prompt-tool".to_string(),
            "stdio".to_string(),
            "--no-session-persistence".to_string(),
            "--setting-sources".to_string(),
            "user".to_string(),
            "--model".to_string(),
            model.clone(),
        ];
        if !system_prompt.is_empty() {
            args.push("--system-prompt".to_string());
            args.push(system_prompt);
        }

        let program = self
            .override_bin
            .clone()
            .unwrap_or_else(|| PathBuf::from("claude"));

        let id = format!("cb_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let mut settings = json!({ "disableAllHooks": true });
        let profile_env = if self.override_env.is_empty() {
            self.resolve_profile_env(key.profile_id.as_deref(), &id, &mut settings)?
        } else {
            None
        };
        let mut settings_file = tempfile::Builder::new().suffix(".json").tempfile()
            .map_err(|e| format!("Cannot create Claude launch settings: {e}"))?;
        serde_json::to_writer(&mut settings_file, &settings)
            .map_err(|e| format!("Cannot write Claude launch settings: {e}"))?;
        args.extend(["--settings".into(), settings_file.path().to_string_lossy().into_owned()]);

        let mut env = self.override_env.clone();
        env.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_string(), "1".to_string()));

        let (in_tx, mut in_rx) = mpsc::unbounded_channel::<Incoming>();
        let proc = Proc::spawn(
            Spawn {
                program,
                args,
                cwd,
                env,
                profile_env,
                path: None,
            },
            in_tx,
        )
        .map_err(|e| format!("Failed to spawn claude: {e:?}"))?;

        let session = Arc::new(ClaudeSession {
            _settings_file: settings_file,
            id: id.clone(),
            key_id: key.id.clone(),
            model,
            conv_sig,
            proc: proc.clone(),
            cloud_to_local,
            mcp_tools,
            state: Mutex::new(SessionState {
                active_tx: Some(event_tx),
                expected_tool_ids: HashSet::new(),
                waiting_calls: HashMap::new(),
                delivered_results: HashMap::new(),
                tool_id_queue: Vec::new(),
                last_msg_count: msg_count,
                in_turn: true,
                turns: 0,
                last_active: Instant::now(),
                dead: false,
            }),
            closed: AtomicBool::new(false),
        });

        // Start incoming message pump BEFORE calling initialize so mcp_message requests during init are answered!
        let sess_bg = session.clone();
        let bridge_bg = Arc::downgrade(self);
        let id_bg = id.clone();
        tokio::spawn(async move {
            while let Some(inc) = in_rx.recv().await {
                match inc {
                    Incoming::Message(v) => sess_bg.handle_incoming(v).await,
                    Incoming::Exited { code, stderr } => {
                        let mut st = lock(&sess_bg.state);
                        st.dead = true;
                        st.in_turn = false;
                        if let Some(tx) = st.active_tx.take() {
                            let msg = if stderr.trim().is_empty() {
                                format!("Cloud claude exited unexpectedly (code={code:?})")
                            } else {
                                format!("Cloud claude exited (code={code:?}): {}", stderr.trim())
                            };
                            let _ = tx.send(Err(msg));
                        }
                        break;
                    }
                }
            }
            if let Some(b) = bridge_bg.upgrade() {
                b.sessions.lock().await.remove(&id_bg);
            }
        });

        proc.request("initialize", json!({ "sdkMcpServers": [MCP_SERVER_NAME] }))
            .await
            .map_err(|e| {
                session.terminate();
                format!("Claude SDK initialize failed: {e:?}")
            })?;

        self.sessions.lock().await.insert(id, session.clone());
        Ok(session)
    }

    fn resolve_profile_env(
        &self,
        profile_id: Option<&str>,
        scope: &str,
        settings: &mut Value,
    ) -> Result<Option<crate::model::LaunchEnv>, String> {
        let Some(store) = self.store.as_deref() else {
            return Ok(None);
        };
        let profiles = crate::claude_profiles::list(store);
        let profile = if let Some(pid) = profile_id {
            let Some(found) = profiles.iter().find(|p| p.id == pid) else {
                return Err(format!("Bound Claude account profile '{pid}' no longer exists"));
            };
            found
        } else {
            let def = crate::claude_profiles::default_id(store);
            let Some(found) = profiles.iter().find(|p| p.id == def).or_else(|| profiles.first()) else {
                return Ok(None);
            };
            found
        };
        let launch = crate::claude_profiles::launch_env_for(&self.home, profile, scope);
        if profile.kind == crate::claude_profiles::Kind::Api && launch.is_none() {
            return Err("The selected Claude provider has no usable key".into());
        }
        if let Some(env) = crate::claude_profiles::settings_env_for(&self.home, profile, scope) {
            crate::claude_profiles::apply_account_tool_settings(settings, &env);
            settings["env"] = Value::Object(env);
        }
        Ok(launch)
    }

    async fn render_response(
        stream_mode: bool,
        mut rx: mpsc::UnboundedReceiver<Result<Value, String>>,
    ) -> Response {
        if stream_mode {
            let s = stream::unfold(rx, |mut rx| async move {
                let item = rx.recv().await?;
                let ev = match item {
                    Ok(v) => {
                        let name = v.get("type").and_then(Value::as_str).unwrap_or("message");
                        Event::default().event(name).data(v.to_string())
                    }
                    Err(err) => Event::default()
                        .event("error")
                        .data(json!({ "type": "error", "error": { "type": "api_error", "message": err } }).to_string()),
                };
                Some((Ok::<Event, Infallible>(ev), rx))
            });
            return Sse::new(s)
                .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
                .into_response();
        }

        // Non-streaming: assemble full Anthropic Message JSON from stream_events.
        let mut msg_obj: Option<Value> = None;
        let mut blocks: Vec<Value> = Vec::new();
        let mut partial_json: HashMap<usize, String> = HashMap::new();
        while let Some(item) = rx.recv().await {
            let ev = match item {
                Ok(v) => v,
                Err(e) => return anthropic_error(StatusCode::BAD_GATEWAY, "api_error", e),
            };
            match ev.get("type").and_then(Value::as_str) {
                Some("message_start") => {
                    msg_obj = ev.get("message").cloned();
                }
                Some("content_block_start") => {
                    if let Some(cb) = ev.get("content_block").cloned() {
                        blocks.push(cb);
                    }
                }
                Some("content_block_delta") => {
                    let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let (Some(delta), Some(blk)) = (ev.get("delta"), blocks.get_mut(idx)) {
                        match delta.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                    let cur = blk["text"].as_str().unwrap_or("").to_string();
                                    blk["text"] = json!(format!("{cur}{t}"));
                                }
                            }
                            Some("thinking_delta") => {
                                if let Some(t) = delta.get("thinking").and_then(Value::as_str) {
                                    let cur = blk["thinking"].as_str().unwrap_or("").to_string();
                                    blk["thinking"] = json!(format!("{cur}{t}"));
                                }
                            }
                            Some("input_json_delta") => {
                                if let Some(p) = delta.get("partial_json").and_then(Value::as_str) {
                                    partial_json.entry(idx).or_default().push_str(p);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some("content_block_stop") => {
                    let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let (Some(raw), Some(blk)) = (partial_json.remove(&idx), blocks.get_mut(idx)) {
                        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                            blk["input"] = parsed;
                        }
                    }
                }
                Some("message_delta") => {
                    if let Some(m) = msg_obj.as_mut() {
                        if let Some(d) = ev.get("delta") {
                            if let Some(sr) = d.get("stop_reason") {
                                m["stop_reason"] = sr.clone();
                            }
                            if let Some(ss) = d.get("stop_sequence") {
                                m["stop_sequence"] = ss.clone();
                            }
                        }
                        if let Some(u) = ev.get("usage") {
                            if let Some(out) = u.get("output_tokens") {
                                m["usage"]["output_tokens"] = out.clone();
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut out = msg_obj.unwrap_or_else(|| {
            json!({
                "id": "msg_bridge",
                "type": "message",
                "role": "assistant",
                "content": [],
                "stop_reason": "end_turn",
                "stop_sequence": null,
                "usage": { "input_tokens": 0, "output_tokens": 0 }
            })
        });
        out["content"] = Value::Array(blocks);
        Json(out).into_response()
    }
}

impl ClaudeSession {
    fn terminate(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.proc.kill();
        let mut st = lock(&self.state);
        st.dead = true;
        st.active_tx = None;
    }

    async fn handle_incoming(&self, v: Value) {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "stream_event" => {
                // Only forward top-level model events (not internal subagent events)
                if !v["parent_tool_use_id"].is_null() {
                    return;
                }
                let mut ev = v["event"].clone();
                let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("").to_string();

                if ev_type == "content_block_start" {
                    if let Some(cb) = ev.get_mut("content_block") {
                        if cb.get("type").and_then(Value::as_str) == Some("tool_use") {
                            if let Some(name) = cb.get("name").and_then(Value::as_str) {
                                let mapped = self
                                    .cloud_to_local
                                    .get(name)
                                    .cloned()
                                    .or_else(|| name.strip_prefix(MCP_TOOL_PREFIX).map(str::to_string))
                                    .unwrap_or_else(|| name.to_string());
                                cb["name"] = json!(mapped);
                                if let Some(tid) = cb.get("id").and_then(Value::as_str) {
                                    let mut st = lock(&self.state);
                                    st.expected_tool_ids.insert(tid.to_string());
                                    st.tool_id_queue.push((mapped, tid.to_string()));
                                }
                            }
                        }
                    }
                }

                let mut st = lock(&self.state);
                st.last_active = Instant::now();
                if let Some(tx) = st.active_tx.as_ref() {
                    let _ = tx.send(Ok(ev));
                }
                if ev_type == "message_stop" {
                    st.active_tx = None;
                    st.turns = st.turns.saturating_add(1);
                }
            }
            "control_request" => {
                let req_id = v.get("request_id").and_then(Value::as_str).unwrap_or("");
                let req = &v["request"];
                let subtype = req.get("subtype").and_then(Value::as_str).unwrap_or("");
                match subtype {
                    "can_use_tool" => {
                        let tool_name = req.get("tool_name").and_then(Value::as_str).unwrap_or("");
                        if tool_name.starts_with(MCP_TOOL_PREFIX) {
                            let _ = self
                                .proc
                                .respond(
                                    req_id,
                                    json!({
                                        "behavior": "allow",
                                        "updatedInput": req.get("input").cloned().unwrap_or_else(|| json!({}))
                                    }),
                                )
                                .await;
                        } else {
                            let _ = self
                                .proc
                                .respond(
                                    req_id,
                                    json!({
                                        "behavior": "deny",
                                        "message": "Built-in cloud tools are disabled in SDK bridge mode"
                                    }),
                                )
                                .await;
                        }
                    }
                    "mcp_message" => {
                        self.handle_mcp_message(req_id, &req["message"]).await;
                    }
                    _ => {
                        let _ = self.proc.respond_error(req_id, "unsupported control_request").await;
                    }
                }
            }
            "result" => {
                let mut st = lock(&self.state);
                st.in_turn = false;
                st.last_active = Instant::now();
                if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                    if let Some(tx) = st.active_tx.take() {
                        let detail = v.get("result").and_then(Value::as_str).unwrap_or("Cloud claude error");
                        let _ = tx.send(Err(detail.to_string()));
                    }
                } else {
                    st.active_tx = None;
                }
            }
            _ => {}
        }
    }

    async fn handle_mcp_message(&self, req_id: &str, msg: &Value) {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => {
                let _ = self
                    .proc
                    .respond(
                        req_id,
                        json!({
                            "mcp_response": {
                                "jsonrpc": "2.0",
                                "id": rpc_id,
                                "result": {
                                    "protocolVersion": "2024-11-05",
                                    "capabilities": { "tools": {} },
                                    "serverInfo": { "name": MCP_SERVER_NAME, "version": "1.0.0" }
                                }
                            }
                        }),
                    )
                    .await;
            }
            "notifications/initialized" => {
                let _ = self.proc.respond(req_id, json!({ "mcp_response": {} })).await;
            }
            "tools/list" => {
                let _ = self
                    .proc
                    .respond(
                        req_id,
                        json!({
                            "mcp_response": {
                                "jsonrpc": "2.0",
                                "id": rpc_id,
                                "result": { "tools": self.mcp_tools }
                            }
                        }),
                    )
                    .await;
            }
            "tools/call" => {
                let params = &msg["params"];
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let meta_id = params
                    .get("_meta")
                    .and_then(|m| m.get("claudecode/toolUseId"))
                    .and_then(Value::as_str)
                    .map(str::to_string);

                let immediate_reply = {
                    let mut st = lock(&self.state);
                    st.last_active = Instant::now();
                    let tid = meta_id.or_else(|| {
                        st.tool_id_queue
                            .iter()
                            .position(|(n, _)| n == tool_name)
                            .map(|idx| st.tool_id_queue.remove(idx).1)
                    });
                    if let Some(tid) = tid {
                        // Remove from fallback queue if meta_id matched
                        if let Some(pos) = st.tool_id_queue.iter().position(|(_, id)| id == &tid) {
                            st.tool_id_queue.remove(pos);
                        }
                        if let Some(res) = st.delivered_results.remove(&tid) {
                            Some(res)
                        } else {
                            st.waiting_calls.insert(
                                tid,
                                PendingToolCall {
                                    request_id: req_id.to_string(),
                                    rpc_id: rpc_id.clone(),
                                },
                            );
                            None
                        }
                    } else {
                        Some(json!({
                            "isError": true,
                            "content": [{ "type": "text", "text": "Unmatched tool_use_id in bridge" }]
                        }))
                    }
                };

                if let Some(res) = immediate_reply {
                    let _ = self
                        .proc
                        .respond(
                            req_id,
                            json!({
                                "mcp_response": {
                                    "jsonrpc": "2.0",
                                    "id": rpc_id,
                                    "result": res
                                }
                            }),
                        )
                        .await;
                }
            }
            _ => {
                let _ = self
                    .proc
                    .respond(
                        req_id,
                        json!({
                            "mcp_response": {
                                "jsonrpc": "2.0",
                                "id": rpc_id,
                                "result": {}
                            }
                        }),
                    )
                    .await;
            }
        }
    }
}

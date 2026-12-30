//! Codex `app-server` (`isolatedDynamicTools` + `dynamicTools` + `experimentalRawEvents`)
//! ↔ OpenAI Responses API (`/responses`) bridge.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::{mpsc, oneshot};

use crate::store::Store;

use super::keys::{BridgeAgent, BridgeKey};
use super::BridgeSessionInfo;

const SESSION_IDLE_TTL: Duration = Duration::from_secs(15 * 60);
const RPC_TIMEOUT: Duration = Duration::from_secs(60);

struct ActiveStep {
    tx: mpsc::UnboundedSender<Result<Value, String>>,
    response_id: String,
    model: String,
    seq: u64,
    output_index: usize,
    /// Open streaming message items (`item_id -> (output_index, accumulated_text)`).
    open_messages: HashMap<String, (usize, String)>,
    /// Open streaming reasoning items (`item_id -> (output_index, accumulated_summary)`).
    open_reasoning: HashMap<String, (usize, String)>,
    /// Completed output items for the final `response.completed` payload.
    output: Vec<Value>,
}

impl ActiveStep {
    fn new(tx: mpsc::UnboundedSender<Result<Value, String>>, response_id: String, model: String) -> Self {
        let mut s = Self {
            tx,
            response_id,
            model,
            seq: 0,
            output_index: 0,
            open_messages: HashMap::new(),
            open_reasoning: HashMap::new(),
            output: Vec::new(),
        };
        let resp = json!({
            "id": s.response_id,
            "object": "response",
            "status": "in_progress",
            "model": s.model,
            "output": []
        });
        s.emit(json!({ "type": "response.created", "response": resp }));
        s.emit(json!({
            "type": "response.in_progress",
            "response": {
                "id": s.response_id,
                "object": "response",
                "status": "in_progress",
                "model": s.model,
                "output": []
            }
        }));
        s
    }

    fn emit(&mut self, mut ev: Value) {
        ev["sequence_number"] = json!(self.seq);
        self.seq = self.seq.saturating_add(1);
        let _ = self.tx.send(Ok(ev));
    }

    fn emit_error(&self, msg: String) {
        let _ = self.tx.send(Err(msg));
    }
}

struct SessionState {
    active_step: Option<ActiveStep>,
    expected_call_ids: HashSet<String>,
    /// Parked `item/tool/call` JSON-RPC request IDs keyed by `callId`.
    waiting_calls: HashMap<String, Value>,
    /// Tool results delivered before `item/tool/call` arrived.
    delivered_results: HashMap<String, Value>,
    last_response_id: Option<String>,
    in_turn: bool,
    turns: u64,
    last_active: Instant,
    dead: bool,
}

struct CodexSession {
    id: String,
    key_id: String,
    model: String,
    thread_id: std::sync::OnceLock<String>,
    custom_tools: HashSet<String>,
    stdin: tokio::sync::Mutex<ChildStdin>,
    waiting_rpc: Mutex<HashMap<i64, oneshot::Sender<Result<Value, Value>>>>,
    next_rpc_id: AtomicI64,
    state: Mutex<SessionState>,
    closed: AtomicBool,
    pid: Option<u32>,
}

pub struct CodexBridge {
    store: Option<Arc<Store>>,
    home: PathBuf,
    override_bin: Option<PathBuf>,
    override_args: Vec<String>,
    override_env: Vec<(String, String)>,
    sessions: tokio::sync::Mutex<HashMap<String, Arc<CodexSession>>>,
    next_id: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn openai_error(status: StatusCode, code: &str, msg: impl Into<String>) -> Response {
    (
        status,
        Json(json!({
            "error": { "type": code, "code": code, "message": msg.into() }
        })),
    )
        .into_response()
}

fn convert_tools(body: &Value) -> (Vec<Value>, HashSet<String>) {
    let mut dynamic_tools = Vec::new();
    let mut custom_tools = HashSet::new();
    if let Some(arr) = body.get("tools").and_then(Value::as_array) {
        for t in arr {
            let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
            match ty {
                "function" => {
                    let Some(name) = t.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
                    let schema = t
                        .get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    dynamic_tools.push(json!({
                        "type": "function",
                        "name": name,
                        "description": desc,
                        "inputSchema": schema
                    }));
                }
                "custom" => {
                    let Some(name) = t.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
                    custom_tools.insert(name.to_string());
                    dynamic_tools.push(json!({
                        "type": "function",
                        "name": name,
                        "description": desc,
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "input": { "type": "string", "description": "Raw tool input" }
                            },
                            "required": ["input"]
                        }
                    }));
                }
                _ => {}
            }
        }
    }
    (dynamic_tools, custom_tools)
}

fn tool_output_to_dynamic_result(output: &Value) -> Value {
    let mut items = Vec::new();
    match output {
        Value::String(s) => items.push(json!({ "type": "inputText", "text": s })),
        Value::Array(arr) => {
            for item in arr {
                match item.get("type").and_then(Value::as_str) {
                    Some("input_text") | Some("text") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            items.push(json!({ "type": "inputText", "text": t }));
                        }
                    }
                    Some("input_image") => {
                        if let Some(url) = item.get("image_url").and_then(Value::as_str) {
                            items.push(json!({ "type": "inputImage", "imageUrl": url }));
                        }
                    }
                    _ => items.push(json!({ "type": "inputText", "text": item.to_string() })),
                }
            }
        }
        other => items.push(json!({ "type": "inputText", "text": other.to_string() })),
    }
    if items.is_empty() {
        items.push(json!({ "type": "inputText", "text": "" }));
    }
    json!({
        "success": true,
        "contentItems": items
    })
}

/// Extract trailing `function_call_output` / `custom_tool_call_output` items from `input`.
fn extract_trailing_tool_outputs(body: &Value) -> Vec<(String, Value)> {
    let Some(arr) = body.get("input").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().rev() {
        let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
        if ty == "function_call_output" || ty == "custom_tool_call_output" {
            if let Some(cid) = item.get("call_id").and_then(Value::as_str) {
                let res = tool_output_to_dynamic_result(item.get("output").unwrap_or(&Value::Null));
                out.push((cid.to_string(), res));
            }
        } else {
            break;
        }
    }
    out.reverse();
    out
}

fn extract_developer_instructions(body: &Value) -> String {
    let Some(arr) = body.get("input").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "developer" || role == "system" {
            match item.get("content") {
                Some(Value::String(s)) => parts.push(s.clone()),
                Some(Value::Array(c)) => {
                    for b in c {
                        if let Some(t) = b.get("text").and_then(Value::as_str) {
                            parts.push(t.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    parts.join("\n\n")
}

fn extract_user_inputs(body: &Value) -> Vec<Value> {
    let Some(input) = body.get("input") else {
        return vec![json!({ "type": "text", "text": "" })];
    };
    if let Some(s) = input.as_str() {
        return vec![json!({ "type": "text", "text": s })];
    }
    let Some(arr) = input.as_array() else {
        return vec![json!({ "type": "text", "text": input.to_string() })];
    };
    // Find the last user message; if there is earlier non-developer history, include a concise transcript.
    let mut user_items = Vec::new();
    if let Some(last_user) = arr
        .iter()
        .rev()
        .find(|i| i.get("role").and_then(Value::as_str) == Some("user"))
    {
        match last_user.get("content") {
            Some(Value::String(s)) => user_items.push(json!({ "type": "text", "text": s })),
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("input_text") | Some("text") => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                user_items.push(json!({ "type": "text", "text": t }));
                            }
                        }
                        Some("input_image") => {
                            if let Some(url) = b.get("image_url").and_then(Value::as_str) {
                                user_items.push(json!({ "type": "image", "url": url }));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if user_items.is_empty() {
        user_items.push(json!({ "type": "text", "text": "" }));
    }
    user_items
}

impl CodexBridge {
    pub fn new(
        store: Option<Arc<Store>>,
        home: PathBuf,
        override_bin: Option<PathBuf>,
        override_args: Vec<String>,
        override_env: Vec<(String, String)>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            home,
            override_bin,
            override_args,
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
                    agent: BridgeAgent::Codex,
                    key_id: s.key_id.clone(),
                    model: s.model.clone(),
                    turns: st.turns,
                    pending_tools: st.expected_call_ids.len().max(st.waiting_calls.len()),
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
                st.dead || now.saturating_duration_since(st.last_active) > SESSION_IDLE_TTL
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            if let Some(s) = map.remove(&id) {
                s.terminate();
            }
        }
    }

    pub async fn handle_responses(self: &Arc<Self>, key: BridgeKey, body: Value) -> Response {
        self.reap_stale().await;

        let stream_mode = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        let model = key
            .model
            .clone()
            .or_else(|| body.get("model").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| "gpt-5.4".to_string());
        let effort = body
            .get("reasoning")
            .and_then(|r| r.get("effort"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let prev_resp_id = body
            .get("previous_response_id")
            .and_then(Value::as_str)
            .map(str::to_string);

        let tool_outputs = extract_trailing_tool_outputs(&body);
        let (event_tx, event_rx) = mpsc::unbounded_channel::<Result<Value, String>>();
        let step_resp_id = format!("resp_ll_{}", self.next_id.fetch_add(1, Ordering::Relaxed));

        // 1. Match active session waiting for these call_ids.
        if !tool_outputs.is_empty() {
            let matched = {
                let map = self.sessions.lock().await;
                map.values()
                    .find(|s| {
                        if s.key_id != key.id {
                            return false;
                        }
                        let st = lock(&s.state);
                        !st.dead
                            && tool_outputs.iter().any(|(cid, _)| {
                                st.expected_call_ids.contains(cid) || st.waiting_calls.contains_key(cid)
                            })
                    })
                    .cloned()
            };
            if let Some(session) = matched {
                let to_reply = {
                    let mut st = lock(&session.state);
                    st.active_step = Some(ActiveStep::new(event_tx, step_resp_id, session.model.clone()));
                    st.last_active = Instant::now();
                    let mut ready = Vec::new();
                    for (cid, result_val) in tool_outputs {
                        st.expected_call_ids.remove(&cid);
                        if let Some(rpc_id) = st.waiting_calls.remove(&cid) {
                            ready.push((rpc_id, result_val));
                        } else {
                            st.delivered_results.insert(cid, result_val);
                        }
                    }
                    ready
                };
                for (rpc_id, result_val) in to_reply {
                    let _ = session.send_rpc_result(rpc_id, result_val).await;
                }
                return Self::render_response(stream_mode, event_rx).await;
            }
        }

        // 2. Match idle session by `previous_response_id`.
        if let Some(ref prev_id) = prev_resp_id {
            let reused = {
                let map = self.sessions.lock().await;
                map.values()
                    .find(|s| {
                        if s.key_id != key.id {
                            return false;
                        }
                        let st = lock(&s.state);
                        !st.dead
                            && !st.in_turn
                            && st.active_step.is_none()
                            && st.last_response_id.as_deref() == Some(prev_id.as_str())
                    })
                    .cloned()
            };
            if let Some(session) = reused {
                {
                    let mut st = lock(&session.state);
                    st.active_step = Some(ActiveStep::new(event_tx, step_resp_id, session.model.clone()));
                    st.in_turn = true;
                    st.last_active = Instant::now();
                }
                let mut turn_params = json!({
                    "threadId": session.thread_id.get().map(String::as_str).unwrap_or(""),
                    "input": extract_user_inputs(&body),
                });
                if let Some(ef) = effort {
                    turn_params["effort"] = json!(ef);
                }
                if let Err(e) = session.call("turn/start", turn_params).await {
                    return openai_error(StatusCode::BAD_GATEWAY, "server_error", format!("Codex turn/start failed: {e}"));
                }
                return Self::render_response(stream_mode, event_rx).await;
            }
        }

        // 3. Spawn a fresh cloud Codex app-server session & thread.
        let base_instructions = body
            .get("instructions")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("You are a helpful assistant.")
            .to_string();
        let dev_instructions = extract_developer_instructions(&body);
        let (dynamic_tools, custom_tools) = convert_tools(&body);

        let session = match self
            .spawn_session(
                &key,
                model,
                base_instructions,
                dev_instructions,
                dynamic_tools,
                custom_tools,
                step_resp_id,
                event_tx,
            )
            .await
        {
            Ok(s) => s,
            Err(e) => return openai_error(StatusCode::BAD_GATEWAY, "server_error", e),
        };

        let mut turn_params = json!({
            "threadId": session.thread_id.get().map(String::as_str).unwrap_or(""),
            "input": extract_user_inputs(&body),
        });
        if let Some(ef) = effort {
            turn_params["effort"] = json!(ef);
        }
        if let Err(e) = session.call("turn/start", turn_params).await {
            self.close_session(&session.id).await;
            return openai_error(StatusCode::BAD_GATEWAY, "server_error", format!("Codex turn/start failed: {e}"));
        }
        Self::render_response(stream_mode, event_rx).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_session(
        self: &Arc<Self>,
        key: &BridgeKey,
        model: String,
        base_instructions: String,
        dev_instructions: String,
        dynamic_tools: Vec<Value>,
        custom_tools: HashSet<String>,
        step_resp_id: String,
        event_tx: mpsc::UnboundedSender<Result<Value, String>>,
    ) -> Result<Arc<CodexSession>, String> {
        let cwd = self.home.join("run").join("sdk-bridge-cwd");
        let _ = std::fs::create_dir_all(&cwd);

        let program = self
            .override_bin
            .clone()
            .unwrap_or_else(|| PathBuf::from("codex"));

        let id = format!("xb_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (profile_env, effective_model) = if self.override_env.is_empty() {
            self.resolve_profile_env(key.profile_id.as_deref(), &id, &model)?
        } else {
            (None, model.clone())
        };

        let mut cmd = tokio::process::Command::new(&program);
        cmd.arg("app-server").arg("--stdio");
        for a in &self.override_args {
            cmd.arg(a);
        }
        cmd.current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(le) = profile_env {
            let _ = le.apply(&mut cmd);
        } else {
            for (k, v) in &self.override_env {
                cmd.env(k, v);
            }
        }
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn codex app-server ({}): {e}", program.display()))?;
        let pid = child.id();
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");

        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                tracing::debug!(target: "sdk_bridge_codex", "stderr: {l}");
            }
        });

        let session = Arc::new(CodexSession {
            id: id.clone(),
            key_id: key.id.clone(),
            model: effective_model.clone(),
            thread_id: std::sync::OnceLock::new(),
            custom_tools,
            stdin: tokio::sync::Mutex::new(stdin),
            waiting_rpc: Mutex::new(HashMap::new()),
            next_rpc_id: AtomicI64::new(1),
            state: Mutex::new(SessionState {
                active_step: None,
                expected_call_ids: HashSet::new(),
                waiting_calls: HashMap::new(),
                delivered_results: HashMap::new(),
                last_response_id: None,
                in_turn: false,
                turns: 0,
                last_active: Instant::now(),
                dead: false,
            }),
            closed: AtomicBool::new(false),
            pid,
        });

        let sess_bg = session.clone();
        let bridge_bg = Arc::downgrade(self);
        let id_bg = id.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
                    continue;
                };
                sess_bg.handle_wire(v).await;
            }
            let _ = child.wait().await;
            {
                let mut st = lock(&sess_bg.state);
                st.dead = true;
                st.in_turn = false;
                if let Some(step) = st.active_step.take() {
                    step.emit_error("Cloud codex app-server exited unexpectedly".to_string());
                }
            }
            for (_, tx) in lock(&sess_bg.waiting_rpc).drain() {
                let _ = tx.send(Err(json!({ "message": "codex app-server exited" })));
            }
            if let Some(b) = bridge_bg.upgrade() {
                b.sessions.lock().await.remove(&id_bg);
            }
        });

        session
            .call(
                "initialize",
                json!({
                    "clientInfo": { "name": "looklook-bridge", "version": "1" },
                    "capabilities": { "experimentalApi": true }
                }),
            )
            .await
            .map_err(|e| {
                session.terminate();
                format!("Codex initialize failed: {e}")
            })?;
        session.notify("initialized", Value::Null).await?;

        let started = session
            .call(
                "thread/start",
                json!({
                    "ephemeral": true,
                    "experimentalRawEvents": true,
                    "isolatedDynamicTools": true,
                    "environments": [],
                    "baseInstructions": base_instructions,
                    "developerInstructions": dev_instructions,
                    "dynamicTools": dynamic_tools,
                    "model": effective_model,
                }),
            )
            .await
            .map_err(|e| {
                session.terminate();
                format!("Codex thread/start failed: {e}")
            })?;

        let thread_id = started
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                session.terminate();
                "Codex thread/start did not return thread.id".to_string()
            })?
            .to_string();

        let _ = session.thread_id.set(thread_id);
        {
            let mut st = lock(&session.state);
            st.active_step = Some(ActiveStep::new(event_tx, step_resp_id, model));
            st.in_turn = true;
            st.last_active = Instant::now();
        }
        self.sessions.lock().await.insert(id, session.clone());
        Ok(session)
    }

    fn resolve_profile_env(
        &self,
        profile_id: Option<&str>,
        scope: &str,
        requested_model: &str,
    ) -> Result<(Option<crate::model::LaunchEnv>, String), String> {
        let Some(store) = self.store.as_deref() else {
            return Ok((None, requested_model.to_string()));
        };
        let profiles = crate::codex_profiles::list(store);
        let profile = if let Some(pid) = profile_id {
            let Some(found) = profiles.iter().find(|p| p.id == pid) else {
                return Err(format!("Bound Codex account profile '{pid}' no longer exists"));
            };
            found
        } else {
            let def = crate::codex_profiles::default_id(store);
            let Some(found) = profiles.iter().find(|p| p.id == def).or_else(|| profiles.first()) else {
                return Ok((None, requested_model.to_string()));
            };
            found
        };
        let mapped = profile.remote(requested_model);
        Ok((
            crate::codex_profiles::launch_env_for(&self.home, profile, scope),
            mapped,
        ))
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
                        .data(json!({ "type": "error", "error": { "type": "server_error", "message": err } }).to_string()),
                };
                Some((Ok::<Event, Infallible>(ev), rx))
            });
            return Sse::new(s)
                .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
                .into_response();
        }

        let mut completed: Option<Value> = None;
        while let Some(item) = rx.recv().await {
            match item {
                Ok(ev) => {
                    if ev.get("type").and_then(Value::as_str) == Some("response.completed") {
                        completed = ev.get("response").cloned();
                    } else if ev.get("type").and_then(Value::as_str) == Some("response.failed") {
                        let msg = ev
                            .pointer("/response/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex response failed");
                        return openai_error(StatusCode::BAD_GATEWAY, "server_error", msg);
                    }
                }
                Err(e) => return openai_error(StatusCode::BAD_GATEWAY, "server_error", e),
            }
        }
        Json(completed.unwrap_or_else(|| {
            json!({
                "id": "resp_bridge",
                "object": "response",
                "status": "completed",
                "output": []
            })
        }))
        .into_response()
    }
}

impl CodexSession {
    fn terminate(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
            }
        }
        let mut st = lock(&self.state);
        st.dead = true;
        st.active_step = None;
    }

    async fn write_json(&self, v: &Value) -> Result<(), String> {
        let mut line = serde_json::to_vec(v).map_err(|e| e.to_string())?;
        line.push(b'\n');
        let mut w = self.stdin.lock().await;
        w.write_all(&line).await.map_err(|e| e.to_string())?;
        w.flush().await.map_err(|e| e.to_string())
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = if params.is_null() {
            json!({ "jsonrpc": "2.0", "method": method })
        } else {
            json!({ "jsonrpc": "2.0", "method": method, "params": params })
        };
        self.write_json(&msg).await
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting_rpc).insert(id, tx);
        if let Err(e) = self
            .write_json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await
        {
            lock(&self.waiting_rpc).remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(RPC_TIMEOUT, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(err))) => Err(err.to_string()),
            Ok(Err(_)) => Err("codex app-server closed".to_string()),
            Err(_) => {
                lock(&self.waiting_rpc).remove(&id);
                Err(format!("codex RPC timeout: {method}"))
            }
        }
    }

    async fn send_rpc_result(&self, id: Value, result: Value) -> Result<(), String> {
        self.write_json(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            .await
    }

    async fn handle_wire(&self, v: Value) {
        // 1. JSON-RPC response to one of our calls
        if v.get("method").is_none() && v.get("id").is_some() {
            if let Some(id) = v.get("id").and_then(Value::as_i64) {
                if let Some(tx) = lock(&self.waiting_rpc).remove(&id) {
                    if let Some(err) = v.get("error") {
                        let _ = tx.send(Err(err.clone()));
                    } else {
                        let _ = tx.send(Ok(v.get("result").cloned().unwrap_or(Value::Null)));
                    }
                }
            }
            return;
        }

        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        let params = v.get("params").cloned().unwrap_or(Value::Null);

        // 2. Server-initiated JSON-RPC request (`item/tool/call`, etc.)
        if let Some(req_id) = v.get("id").cloned() {
            if method == "item/tool/call" {
                let call_id = params
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let immediate = {
                    let mut st = lock(&self.state);
                    st.last_active = Instant::now();
                    if let Some(res) = st.delivered_results.remove(&call_id) {
                        Some(res)
                    } else {
                        st.waiting_calls.insert(call_id, req_id.clone());
                        None
                    }
                };
                if let Some(res) = immediate {
                    let _ = self.send_rpc_result(req_id, res).await;
                }
            } else {
                // Deny any unexpected built-in approval requests in bridge mode.
                let _ = self
                    .send_rpc_result(req_id, json!({ "decision": "decline" }))
                    .await;
            }
            return;
        }

        // 3. Notifications -> translate into OpenAI Responses SSE events.
        let mut st = lock(&self.state);
        st.last_active = Instant::now();

        match method {
            "item/agentMessage/delta" => {
                if let Some(step) = st.active_step.as_mut() {
                    let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or("msg").to_string();
                    let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                    let out_idx = if let Some((idx, acc)) = step.open_messages.get_mut(&item_id) {
                        acc.push_str(delta);
                        *idx
                    } else {
                        let idx = step.output_index;
                        step.output_index += 1;
                        step.open_messages.insert(item_id.clone(), (idx, delta.to_string()));
                        step.emit(json!({
                            "type": "response.output_item.added",
                            "output_index": idx,
                            "item": {
                                "id": item_id,
                                "type": "message",
                                "status": "in_progress",
                                "role": "assistant",
                                "content": []
                            }
                        }));
                        step.emit(json!({
                            "type": "response.content_part.added",
                            "item_id": item_id,
                            "output_index": idx,
                            "content_index": 0,
                            "part": { "type": "output_text", "text": "", "annotations": [] }
                        }));
                        idx
                    };
                    step.emit(json!({
                        "type": "response.output_text.delta",
                        "item_id": item_id,
                        "output_index": out_idx,
                        "content_index": 0,
                        "delta": delta
                    }));
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let Some(step) = st.active_step.as_mut() {
                    let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or("rs").to_string();
                    let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                    let summary_idx = params.get("summaryIndex").and_then(Value::as_u64).unwrap_or(0);
                    let out_idx = if let Some((idx, acc)) = step.open_reasoning.get_mut(&item_id) {
                        acc.push_str(delta);
                        *idx
                    } else {
                        let idx = step.output_index;
                        step.output_index += 1;
                        step.open_reasoning.insert(item_id.clone(), (idx, delta.to_string()));
                        step.emit(json!({
                            "type": "response.output_item.added",
                            "output_index": idx,
                            "item": {
                                "id": item_id,
                                "type": "reasoning",
                                "summary": []
                            }
                        }));
                        step.emit(json!({
                            "type": "response.reasoning_summary_part.added",
                            "item_id": item_id,
                            "output_index": idx,
                            "summary_index": summary_idx,
                            "part": { "type": "summary_text", "text": "" }
                        }));
                        idx
                    };
                    step.emit(json!({
                        "type": "response.reasoning_summary_text.delta",
                        "item_id": item_id,
                        "output_index": out_idx,
                        "summary_index": summary_idx,
                        "delta": delta
                    }));
                }
            }
            "item/completed" => {
                if let Some(step) = st.active_step.as_mut() {
                    let item = &params["item"];
                    match item.get("type").and_then(Value::as_str) {
                        Some("agentMessage") => {
                            let item_id = item.get("id").and_then(Value::as_str).unwrap_or("msg").to_string();
                            let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                            let out_idx = if let Some((idx, _)) = step.open_messages.remove(&item_id) {
                                idx
                            } else {
                                let idx = step.output_index;
                                step.output_index += 1;
                                step.emit(json!({
                                    "type": "response.output_item.added",
                                    "output_index": idx,
                                    "item": {
                                        "id": item_id,
                                        "type": "message",
                                        "status": "in_progress",
                                        "role": "assistant",
                                        "content": []
                                    }
                                }));
                                step.emit(json!({
                                    "type": "response.content_part.added",
                                    "item_id": item_id,
                                    "output_index": idx,
                                    "content_index": 0,
                                    "part": { "type": "output_text", "text": "", "annotations": [] }
                                }));
                                if !text.is_empty() {
                                    step.emit(json!({
                                        "type": "response.output_text.delta",
                                        "item_id": item_id,
                                        "output_index": idx,
                                        "content_index": 0,
                                        "delta": text
                                    }));
                                }
                                idx
                            };
                            let done_item = json!({
                                "id": item_id,
                                "type": "message",
                                "status": "completed",
                                "role": "assistant",
                                "content": [{ "type": "output_text", "text": text, "annotations": [] }]
                            });
                            step.emit(json!({
                                "type": "response.output_text.done",
                                "item_id": item_id,
                                "output_index": out_idx,
                                "content_index": 0,
                                "text": text
                            }));
                            step.emit(json!({
                                "type": "response.content_part.done",
                                "item_id": item_id,
                                "output_index": out_idx,
                                "content_index": 0,
                                "part": { "type": "output_text", "text": text, "annotations": [] }
                            }));
                            step.emit(json!({
                                "type": "response.output_item.done",
                                "output_index": out_idx,
                                "item": done_item
                            }));
                            step.output.push(done_item);
                        }
                        Some("reasoning") => {
                            let item_id = item.get("id").and_then(Value::as_str).unwrap_or("rs").to_string();
                            if let Some((out_idx, acc)) = step.open_reasoning.remove(&item_id) {
                                let done_item = json!({
                                    "id": item_id,
                                    "type": "reasoning",
                                    "summary": [{ "type": "summary_text", "text": acc }]
                                });
                                step.emit(json!({
                                    "type": "response.output_item.done",
                                    "output_index": out_idx,
                                    "item": done_item
                                }));
                                step.output.push(done_item);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "rawResponseItem/completed" => {
                let item = &params["item"];
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("").to_string();
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let arguments = item.get("arguments").and_then(Value::as_str).unwrap_or("{}").to_string();
                    let fc_id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("fc_{call_id}"));

                    if !call_id.is_empty() {
                        st.expected_call_ids.insert(call_id.clone());
                    }

                    if let Some(step) = st.active_step.as_mut() {
                        let out_idx = step.output_index;
                        step.output_index += 1;
                        if self.custom_tools.contains(&name) {
                            let raw_input = serde_json::from_str::<Value>(&arguments)
                                .ok()
                                .and_then(|v| v.get("input").and_then(Value::as_str).map(str::to_string))
                                .unwrap_or(arguments);
                            let done_item = json!({
                                "id": fc_id,
                                "type": "custom_tool_call",
                                "status": "completed",
                                "call_id": call_id,
                                "name": name,
                                "input": raw_input
                            });
                            step.emit(json!({
                                "type": "response.output_item.added",
                                "output_index": out_idx,
                                "item": {
                                    "id": fc_id,
                                    "type": "custom_tool_call",
                                    "status": "in_progress",
                                    "call_id": call_id,
                                    "name": name,
                                    "input": ""
                                }
                            }));
                            step.emit(json!({
                                "type": "response.output_item.done",
                                "output_index": out_idx,
                                "item": done_item
                            }));
                            step.output.push(done_item);
                        } else {
                            let done_item = json!({
                                "id": fc_id,
                                "type": "function_call",
                                "status": "completed",
                                "call_id": call_id,
                                "name": name,
                                "arguments": arguments
                            });
                            step.emit(json!({
                                "type": "response.output_item.added",
                                "output_index": out_idx,
                                "item": {
                                    "id": fc_id,
                                    "type": "function_call",
                                    "status": "in_progress",
                                    "call_id": call_id,
                                    "name": name,
                                    "arguments": ""
                                }
                            }));
                            step.emit(json!({
                                "type": "response.function_call_arguments.delta",
                                "item_id": fc_id,
                                "output_index": out_idx,
                                "delta": arguments
                            }));
                            step.emit(json!({
                                "type": "response.function_call_arguments.done",
                                "item_id": fc_id,
                                "output_index": out_idx,
                                "arguments": arguments
                            }));
                            step.emit(json!({
                                "type": "response.output_item.done",
                                "output_index": out_idx,
                                "item": done_item
                            }));
                            step.output.push(done_item);
                        }
                    }
                }
            }
            "rawResponse/completed" => {
                if let Some(mut step) = st.active_step.take() {
                    let resp_id = params
                        .get("responseId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| step.response_id.clone());
                    let usage = params.get("usage").map(|u| {
                        let input_tokens = u.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
                        let cached = u.get("cachedInputTokens").and_then(Value::as_u64).unwrap_or(0);
                        let output_tokens = u.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
                        let reasoning = u.get("reasoningOutputTokens").and_then(Value::as_u64).unwrap_or(0);
                        let total = u
                            .get("totalTokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(input_tokens + output_tokens);
                        json!({
                            "input_tokens": input_tokens,
                            "input_tokens_details": { "cached_tokens": cached },
                            "output_tokens": output_tokens,
                            "output_tokens_details": { "reasoning_tokens": reasoning },
                            "total_tokens": total
                        })
                    });
                    let mut resp = json!({
                        "id": resp_id,
                        "object": "response",
                        "status": "completed",
                        "model": step.model,
                        "output": step.output
                    });
                    if let Some(u) = usage {
                        resp["usage"] = u;
                    }
                    step.emit(json!({
                        "type": "response.completed",
                        "response": resp
                    }));
                    st.last_response_id = Some(resp_id);
                    st.turns = st.turns.saturating_add(1);
                }
            }
            "turn/completed" => {
                st.in_turn = false;
                let status = params
                    .pointer("/turn/status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                if let Some(mut step) = st.active_step.take() {
                    if status == "failed" {
                        let msg = params
                            .pointer("/turn/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex turn failed");
                        step.emit(json!({
                            "type": "response.failed",
                            "response": {
                                "id": step.response_id,
                                "object": "response",
                                "status": "failed",
                                "model": step.model,
                                "error": { "code": "server_error", "message": msg },
                                "output": step.output
                            }
                        }));
                    } else {
                        let resp_id = step.response_id.clone();
                        let resp = json!({
                            "id": resp_id,
                            "object": "response",
                            "status": "completed",
                            "model": step.model,
                            "output": step.output
                        });
                        step.emit(json!({
                            "type": "response.completed",
                            "response": resp
                        }));
                        st.last_response_id = Some(resp_id);
                        st.turns = st.turns.saturating_add(1);
                    }
                }
            }
            _ => {}
        }
    }
}

//! End-to-end tests for the SDK ↔ API protocol bridge using the real `claude` and `codex` CLIs
//! backed by deterministic mock upstream model servers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::to_bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::keys::{BridgeAgent, IssueKeyReq};
use super::{extract_bridge_token, RuntimeOverrides, SdkBridge};

fn parse_sse_events(raw: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let mut ev_name = String::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(name) = line.strip_prefix("event:") {
            ev_name = name.trim().to_string();
        } else if let Some(data) = line.strip_prefix("data:") {
            let d = data.trim();
            if let Ok(v) = serde_json::from_str::<Value>(d) {
                out.push((ev_name.clone(), v));
            }
        }
    }
    out
}

#[test]
fn extract_token_rejects_origin_and_supports_both_headers() {
    let mut h = HeaderMap::new();
    h.insert("x-api-key", "llbr_abc".parse().unwrap());
    assert_eq!(extract_bridge_token(&h).unwrap(), "llbr_abc");

    h.insert("origin", "https://evil.example".parse().unwrap());
    assert!(extract_bridge_token(&h).is_err());

    let mut h2 = HeaderMap::new();
    h2.insert("authorization", "Bearer llbr_xyz".parse().unwrap());
    assert_eq!(extract_bridge_token(&h2).unwrap(), "llbr_xyz");
}

#[tokio::test]
async fn claude_bridge_e2e_parallel_tools_and_multiturn() {
    // Only run if `claude` is installed in PATH.
    if tokio::process::Command::new("claude")
        .arg("--version")
        .output()
        .await
        .is_err()
    {
        return;
    }

    let seen_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let call_num = Arc::new(AtomicUsize::new(0));

    let seen_clone = seen_requests.clone();
    let call_clone = call_num.clone();
    let mock_upstream = Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let seen = seen_clone.clone();
            let calls = call_clone.clone();
            async move {
                seen.lock().unwrap().push(body.clone());
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                let tool_name = body["tools"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|t| t["name"].as_str())
                    .unwrap_or("mcp__b__Read")
                    .to_string();

                let mut sse = String::new();
                let mut push = |ev: &str, v: Value| {
                    sse.push_str(&format!("event: {ev}\ndata: {v}\n\n"));
                };

                if n == 1 {
                    push(
                        "message_start",
                        json!({
                            "type": "message_start",
                            "message": {
                                "id": "msg_u1", "type": "message", "role": "assistant", "content": [],
                                "model": "claude-sonnet-4-5", "stop_reason": null, "stop_sequence": null,
                                "usage": { "input_tokens": 12, "output_tokens": 1 }
                            }
                        }),
                    );
                    push("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }));
                    push("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Reading two files." } }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 0 }));

                    push("content_block_start", json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_a", "name": tool_name, "input": {} } }));
                    push("content_block_delta", json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": r#"{"path":"a.txt"}"# } }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 1 }));

                    push("content_block_start", json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_b", "name": tool_name, "input": {} } }));
                    push("content_block_delta", json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": r#"{"path":"b.txt"}"# } }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 2 }));

                    push("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use", "stop_sequence": null }, "usage": { "output_tokens": 25 } }));
                    push("message_stop", json!({ "type": "message_stop" }));
                } else if n == 2 {
                    push(
                        "message_start",
                        json!({
                            "type": "message_start",
                            "message": {
                                "id": "msg_u2", "type": "message", "role": "assistant", "content": [],
                                "model": "claude-sonnet-4-5", "stop_reason": null, "stop_sequence": null,
                                "usage": { "input_tokens": 40, "output_tokens": 1 }
                            }
                        }),
                    );
                    push("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }));
                    push("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Both files read!" } }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 0 }));
                    push("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn", "stop_sequence": null }, "usage": { "output_tokens": 8 } }));
                    push("message_stop", json!({ "type": "message_stop" }));
                } else {
                    push(
                        "message_start",
                        json!({
                            "type": "message_start",
                            "message": {
                                "id": "msg_u3", "type": "message", "role": "assistant", "content": [],
                                "model": "claude-sonnet-4-5", "stop_reason": null, "stop_sequence": null,
                                "usage": { "input_tokens": 60, "output_tokens": 1 }
                            }
                        }),
                    );
                    push("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }));
                    push("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Follow-up answered!" } }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 0 }));
                    push("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn", "stop_sequence": null }, "usage": { "output_tokens": 6 } }));
                    push("message_stop", json!({ "type": "message_stop" }));
                }

                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    sse,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_upstream).await;
    });

    let dir = tempfile::tempdir().unwrap();
    let bridge = SdkBridge::with_overrides(
        None,
        dir.path().to_path_buf(),
        RuntimeOverrides {
            claude_env: vec![
                ("ANTHROPIC_BASE_URL".into(), format!("http://{addr}")),
                ("ANTHROPIC_API_KEY".into(), "sk-ant-mock".into()),
            ],
            ..Default::default()
        },
    );
    let key = bridge.keys.issue(IssueKeyReq {
        agent: BridgeAgent::Claude,
        label: "test-claude".into(),
        model: None,
        profile_id: None,
        member: None,
        max_requests: None,
        ttl_secs: None,
        origin: None,
    });

    let tools = json!([{
        "name": "Read",
        "description": "Read a local file",
        "input_schema": {
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }
    }]);

    // Turn 1: initial user prompt -> expects rewritten `Read` tool_use blocks (2 parallel)
    let resp1 = bridge
        .claude
        .handle_messages(
            key.clone(),
            json!({
                "model": "claude-sonnet-4-5",
                "stream": true,
                "system": "LOCAL_SYSTEM_PROMPT",
                "tools": tools,
                "messages": [{ "role": "user", "content": "Read a.txt and b.txt" }]
            }),
        )
        .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1 = String::from_utf8(to_bytes(resp1.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap();
    let evs1 = parse_sse_events(&body1);
    let tool_uses: Vec<(String, String)> = evs1
        .iter()
        .filter(|(n, v)| n == "content_block_start" && v["content_block"]["type"] == "tool_use")
        .map(|(_, v)| (v["content_block"]["id"].as_str().unwrap().to_string(), v["content_block"]["name"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(
        tool_uses,
        vec![("toolu_a".into(), "Read".into()), ("toolu_b".into(), "Read".into())],
        "expected both parallel tool_use blocks with stripped Read name; raw={body1}"
    );
    assert!(evs1.iter().any(|(n, _)| n == "message_stop"));

    // Verify upstream only saw mcp__b__Read and NO built-in tools
    {
        let reqs = seen_requests.lock().unwrap();
        let names: Vec<&str> = reqs[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["mcp__b__Read"]);
    }

    // Turn 1 continuation: send both tool_results -> expects final text on SAME session
    let resp2 = bridge
        .claude
        .handle_messages(
            key.clone(),
            json!({
                "model": "claude-sonnet-4-5",
                "stream": true,
                "system": "LOCAL_SYSTEM_PROMPT",
                "tools": tools,
                "messages": [
                    { "role": "user", "content": "Read a.txt and b.txt" },
                    { "role": "assistant", "content": [
                        { "type": "text", "text": "Reading two files." },
                        { "type": "tool_use", "id": "toolu_a", "name": "Read", "input": { "path": "a.txt" } },
                        { "type": "tool_use", "id": "toolu_b", "name": "Read", "input": { "path": "b.txt" } }
                    ]},
                    { "role": "user", "content": [
                        { "type": "tool_result", "tool_use_id": "toolu_a", "content": "ALPHA" },
                        { "type": "tool_result", "tool_use_id": "toolu_b", "content": "BETA" }
                    ]}
                ]
            }),
        )
        .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = String::from_utf8(to_bytes(resp2.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(body2.contains("Both files read!"), "body2={body2}");
    assert_eq!(bridge.list_sessions().await.len(), 1, "should reuse the same warm cloud session");

    // Verify 2nd upstream request contained both ALPHA and BETA tool results
    {
        let reqs = seen_requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        let req2_str = reqs[1].to_string();
        assert!(req2_str.contains("ALPHA") && req2_str.contains("BETA"), "req2={req2_str}");
    }

    // Turn 2: non-streaming follow-up on the SAME warm session
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let resp3 = bridge
        .claude
        .handle_messages(
            key.clone(),
            json!({
                "model": "claude-sonnet-4-5",
                "stream": false,
                "system": "LOCAL_SYSTEM_PROMPT",
                "tools": tools,
                "messages": [
                    { "role": "user", "content": "Read a.txt and b.txt" },
                    { "role": "assistant", "content": [{ "type": "text", "text": "Reading two files." }] },
                    { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_a", "content": "ALPHA" }] },
                    { "role": "assistant", "content": [{ "type": "text", "text": "Both files read!" }] },
                    { "role": "user", "content": "Thanks, follow up!" }
                ]
            }),
        )
        .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3: Value = serde_json::from_slice(&to_bytes(resp3.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(body3["content"][0]["text"], "Follow-up answered!");
    assert_eq!(bridge.list_sessions().await.len(), 1);

    bridge.close_key_sessions(&key.id).await;
    assert!(bridge.list_sessions().await.is_empty());
    srv.abort();
}


#[tokio::test]
async fn codex_bridge_e2e_parallel_tools_and_multiturn() {
    if tokio::process::Command::new("codex")
        .arg("--version")
        .output()
        .await
        .is_err()
    {
        return;
    }

    let seen_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let call_num = Arc::new(AtomicUsize::new(0));

    let seen_clone = seen_requests.clone();
    let call_clone = call_num.clone();
    let mock_upstream = Router::new().route(
        "/responses",
        post(move |Json(body): Json<Value>| {
            let seen = seen_clone.clone();
            let calls = call_clone.clone();
            async move {
                seen.lock().unwrap().push(body);
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                let mut sse = String::new();
                let mut push = |ev: &str, v: Value| {
                    sse.push_str(&format!("event: {ev}\ndata: {v}\n\n"));
                };

                if n == 1 {
                    push("response.created", json!({ "type": "response.created", "response": { "id": "resp_up_1", "status": "in_progress" } }));
                    push("response.output_item.added", json!({ "type": "response.output_item.added", "item": { "type": "message", "id": "m1", "role": "assistant", "content": [] } }));
                    push("response.output_text.delta", json!({ "type": "response.output_text.delta", "item_id": "m1", "delta": "Checking both..." }));
                    push("response.output_item.done", json!({ "type": "response.output_item.done", "item": { "type": "message", "id": "m1", "role": "assistant", "content": [{ "type": "output_text", "text": "Checking both..." }] } }));

                    push("response.output_item.added", json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": "fc1", "call_id": "call_a", "name": "Read", "arguments": "" } }));
                    push("response.function_call_arguments.delta", json!({ "type": "response.function_call_arguments.delta", "item_id": "fc1", "delta": r#"{"path":"a.txt"}"# }));
                    push("response.output_item.done", json!({ "type": "response.output_item.done", "item": { "type": "function_call", "id": "fc1", "call_id": "call_a", "name": "Read", "arguments": r#"{"path":"a.txt"}"# } }));

                    push("response.output_item.added", json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": "fc2", "call_id": "call_b", "name": "Read", "arguments": "" } }));
                    push("response.function_call_arguments.delta", json!({ "type": "response.function_call_arguments.delta", "item_id": "fc2", "delta": r#"{"path":"b.txt"}"# }));
                    push("response.output_item.done", json!({ "type": "response.output_item.done", "item": { "type": "function_call", "id": "fc2", "call_id": "call_b", "name": "Read", "arguments": r#"{"path":"b.txt"}"# } }));

                    push("response.completed", json!({ "type": "response.completed", "response": { "id": "resp_up_1", "status": "completed", "usage": { "input_tokens": 100, "output_tokens": 30, "total_tokens": 130 } } }));
                } else if n == 2 {
                    push("response.created", json!({ "type": "response.created", "response": { "id": "resp_up_2", "status": "in_progress" } }));
                    push("response.output_item.added", json!({ "type": "response.output_item.added", "item": { "type": "message", "id": "m2", "role": "assistant", "content": [] } }));
                    push("response.output_text.delta", json!({ "type": "response.output_text.delta", "item_id": "m2", "delta": "Codex done!" }));
                    push("response.output_item.done", json!({ "type": "response.output_item.done", "item": { "type": "message", "id": "m2", "role": "assistant", "content": [{ "type": "output_text", "text": "Codex done!" }] } }));
                    push("response.completed", json!({ "type": "response.completed", "response": { "id": "resp_up_2", "status": "completed", "usage": { "input_tokens": 150, "output_tokens": 12, "total_tokens": 162 } } }));
                } else {
                    push("response.created", json!({ "type": "response.created", "response": { "id": "resp_up_3", "status": "in_progress" } }));
                    push("response.output_item.added", json!({ "type": "response.output_item.added", "item": { "type": "message", "id": "m3", "role": "assistant", "content": [] } }));
                    push("response.output_text.delta", json!({ "type": "response.output_text.delta", "item_id": "m3", "delta": "Turn two!" }));
                    push("response.output_item.done", json!({ "type": "response.output_item.done", "item": { "type": "message", "id": "m3", "role": "assistant", "content": [{ "type": "output_text", "text": "Turn two!" }] } }));
                    push("response.completed", json!({ "type": "response.completed", "response": { "id": "resp_up_3", "status": "completed", "usage": { "input_tokens": 180, "output_tokens": 5, "total_tokens": 185 } } }));
                }

                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    sse,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_upstream).await;
    });

    let dir = tempfile::tempdir().unwrap();
    let bridge = SdkBridge::with_overrides(
        None,
        dir.path().to_path_buf(),
        RuntimeOverrides {
            codex_args: vec![
                "-c".into(), r#"model_providers.mock.name="mock""#.into(),
                "-c".into(), format!(r#"model_providers.mock.base_url="http://{addr}""#),
                "-c".into(), r#"model_providers.mock.wire_api="responses""#.into(),
                "-c".into(), r#"model_provider="mock""#.into(),
                "-c".into(), r#"model="gpt-5""#.into(),
            ],
            codex_env: vec![("OPENAI_API_KEY".into(), "sk-mock".into())],
            ..Default::default()
        },
    );
    let key = bridge.keys.issue(IssueKeyReq {
        agent: BridgeAgent::Codex,
        label: "test-codex".into(),
        model: None,
        profile_id: None,
        member: None,
        max_requests: None,
        ttl_secs: None,
        origin: None,
    });

    let tools = json!([{
        "type": "function",
        "name": "Read",
        "description": "Read a file",
        "parameters": {
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }
    }]);

    // Turn 1: initial request -> expects 2 parallel function_call items + response.completed
    let resp1 = bridge
        .codex
        .handle_responses(
            key.clone(),
            json!({
                "model": "gpt-5",
                "stream": true,
                "instructions": "LOCAL_CODEX_INSTRUCTIONS",
                "tools": tools,
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "Read a.txt and b.txt" }] }]
            }),
        )
        .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1 = String::from_utf8(to_bytes(resp1.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap();
    let evs1 = parse_sse_events(&body1);
    let completed1 = evs1
        .iter()
        .find(|(n, _)| n == "response.completed")
        .map(|(_, v)| v["response"].clone())
        .expect("missing response.completed");
    let fcs: Vec<&str> = completed1["output"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["type"] == "function_call")
        .filter_map(|i| i["call_id"].as_str())
        .collect();
    assert_eq!(fcs, vec!["call_a", "call_b"], "completed1={completed1}");
    assert_eq!(completed1["usage"]["total_tokens"], 130);

    // Verify upstream ONLY saw `Read` tool (no built-in Codex tools)
    {
        let reqs = seen_requests.lock().unwrap();
        let names: Vec<&str> = reqs[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["Read"]);
    }

    // Turn 1 continuation: send both function_call_output items -> expects final text on SAME thread
    let resp2 = bridge
        .codex
        .handle_responses(
            key.clone(),
            json!({
                "model": "gpt-5",
                "stream": true,
                "tools": tools,
                "input": [
                    { "type": "function_call_output", "call_id": "call_a", "output": "ALPHA_CODEX" },
                    { "type": "function_call_output", "call_id": "call_b", "output": "BETA_CODEX" }
                ]
            }),
        )
        .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = String::from_utf8(to_bytes(resp2.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(body2.contains("Codex done!"), "body2={body2}");
    let evs2 = parse_sse_events(&body2);
    let resp2_id = evs2
        .iter()
        .find(|(n, _)| n == "response.completed")
        .and_then(|(_, v)| v["response"]["id"].as_str())
        .unwrap()
        .to_string();
    assert_eq!(bridge.list_sessions().await.len(), 1);

    // Verify upstream 2nd call received both ALPHA_CODEX and BETA_CODEX
    {
        let reqs = seen_requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        let req2_str = reqs[1].to_string();
        assert!(req2_str.contains("ALPHA_CODEX") && req2_str.contains("BETA_CODEX"), "req2={req2_str}");
    }

    // Turn 2: non-streaming follow-up via previous_response_id on the SAME warm thread
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let resp3 = bridge
        .codex
        .handle_responses(
            key.clone(),
            json!({
                "model": "gpt-5",
                "stream": false,
                "previous_response_id": resp2_id,
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "Second turn" }] }]
            }),
        )
        .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3: Value = serde_json::from_slice(&to_bytes(resp3.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert!(body3.to_string().contains("Turn two!"), "body3={body3}");
    assert_eq!(bridge.list_sessions().await.len(), 1);

    bridge.close_key_sessions(&key.id).await;
    assert!(bridge.list_sessions().await.is_empty());
    srv.abort();
}

/// Full double-real-CLI test: real local `claude -p` -> HTTP `/bridge/claude/v1/messages` ->
/// real cloud `claude` (`stream-json` + `sdkMcpServers`) -> mock Anthropic upstream.
/// Proves that local `claude` executes its own native `Read` tool on a file invisible to cloud `claude`.
#[tokio::test]
async fn real_local_claude_cli_through_bridge_executes_local_read() {
    if tokio::process::Command::new("claude")
        .arg("--version")
        .output()
        .await
        .is_err()
    {
        return;
    }

    let local_dir = tempfile::tempdir().unwrap();
    let secret_path = local_dir.path().join("secret.txt");
    std::fs::write(&secret_path, "LOCAL_SECRET_42\n").unwrap();
    let secret_path_str = secret_path.to_string_lossy().to_string();

    let saw_secret = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_secret_c = saw_secret.clone();
    let call_num = Arc::new(AtomicUsize::new(0));
    let call_c = call_num.clone();

    let mock_upstream = Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let saw = saw_secret_c.clone();
            let calls = call_c.clone();
            let sp = secret_path_str.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                let mut sse = String::new();
                let mut push = |ev: &str, v: Value| {
                    sse.push_str(&format!("event: {ev}\ndata: {v}\n\n"));
                };
                if n == 1 {
                    let read_tool = body["tools"]
                        .as_array()
                        .and_then(|arr| {
                            arr.iter()
                                .filter_map(|t| t["name"].as_str())
                                .find(|name| *name == "mcp__b__Read")
                        })
                        .expect("expected mcp__b__Read in cloud tools")
                        .to_string();
                    push("message_start", json!({
                        "type": "message_start",
                        "message": {
                            "id": "msg_r1", "type": "message", "role": "assistant", "content": [],
                            "model": "claude-sonnet-4-5", "stop_reason": null, "stop_sequence": null,
                            "usage": { "input_tokens": 20, "output_tokens": 1 }
                        }
                    }));
                    push("content_block_start", json!({
                        "type": "content_block_start", "index": 0,
                        "content_block": { "type": "tool_use", "id": "toolu_local_read", "name": read_tool, "input": {} }
                    }));
                    let args_json = json!({ "file_path": sp }).to_string();
                    push("content_block_delta", json!({
                        "type": "content_block_delta", "index": 0,
                        "delta": { "type": "input_json_delta", "partial_json": args_json }
                    }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 0 }));
                    push("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use", "stop_sequence": null }, "usage": { "output_tokens": 15 } }));
                    push("message_stop", json!({ "type": "message_stop" }));
                } else {
                    if body.to_string().contains("LOCAL_SECRET_42") {
                        saw.store(true, Ordering::SeqCst);
                    }
                    push("message_start", json!({
                        "type": "message_start",
                        "message": {
                            "id": "msg_r2", "type": "message", "role": "assistant", "content": [],
                            "model": "claude-sonnet-4-5", "stop_reason": null, "stop_sequence": null,
                            "usage": { "input_tokens": 40, "output_tokens": 1 }
                        }
                    }));
                    push("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }));
                    push("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "GOT: LOCAL_SECRET_42" } }));
                    push("content_block_stop", json!({ "type": "content_block_stop", "index": 0 }));
                    push("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn", "stop_sequence": null }, "usage": { "output_tokens": 8 } }));
                    push("message_stop", json!({ "type": "message_stop" }));
                }
                (StatusCode::OK, [("content-type", "text/event-stream")], sse).into_response()
            }
        }),
    );

    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_srv = tokio::spawn(async move {
        let _ = axum::serve(up_listener, mock_upstream).await;
    });

    let cloud_home = tempfile::tempdir().unwrap();
    let bridge = SdkBridge::with_overrides(
        None,
        cloud_home.path().to_path_buf(),
        RuntimeOverrides {
            claude_env: vec![
                ("ANTHROPIC_BASE_URL".into(), format!("http://{up_addr}")),
                ("ANTHROPIC_API_KEY".into(), "sk-ant-cloud-secret".into()),
            ],
            ..Default::default()
        },
    );
    let key = bridge.keys.issue(IssueKeyReq {
        agent: BridgeAgent::Claude,
        label: "real-local-cli".into(),
        model: None,
        profile_id: None,
        member: None,
        max_requests: None,
        ttl_secs: None,
        origin: None,
    });

    // Expose the bridge over real HTTP just like Looklook Gateway
    let b1 = bridge.clone();
    let b2 = bridge.clone();
    let bridge_router = Router::new()
        .route(
            "/bridge/claude/v1/messages",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let b = b1.clone();
                async move {
                    let tok = match extract_bridge_token(&headers) {
                        Ok(t) => t,
                        Err(e) => return super::auth_error_response(BridgeAgent::Claude, e),
                    };
                    let k = match b.keys.authenticate(&tok, BridgeAgent::Claude, true) {
                        Ok(k) => k,
                        Err(e) => return super::auth_error_response(BridgeAgent::Claude, e),
                    };
                    b.claude.handle_messages(k, body).await
                }
            }),
        )
        .route(
            "/bridge/claude/v1/messages/count_tokens",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let b = b2.clone();
                async move {
                    let tok = match extract_bridge_token(&headers) {
                        Ok(t) => t,
                        Err(e) => return super::auth_error_response(BridgeAgent::Claude, e),
                    };
                    if let Err(e) = b.keys.authenticate(&tok, BridgeAgent::Claude, false) {
                        return super::auth_error_response(BridgeAgent::Claude, e);
                    }
                    let est = (body.to_string().len() / 4).max(1) as u64;
                    Json(json!({ "input_tokens": est })).into_response()
                }
            }),
        );

    let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    let gw_srv = tokio::spawn(async move {
        let _ = axum::serve(gw_listener, bridge_router).await;
    });

    // Run REAL local `claude -p` pointing ONLY at our bridge URL + temporary bridge token!
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::process::Command::new("claude")
            .args([
                "-p",
                "--output-format",
                "text",
                "--model",
                "claude-sonnet-4-5",
                "--tools",
                "Read",
                "--allowedTools",
                "Read",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "Read secret.txt and tell me its contents.",
            ])
            .current_dir(local_dir.path())
            .env("ANTHROPIC_BASE_URL", format!("http://{gw_addr}/bridge/claude"))
            .env("ANTHROPIC_API_KEY", &key.token)
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .output(),
    )
    .await
    .expect("local claude timed out")
    .expect("failed to run local claude");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "local claude failed: status={:?} stdout={stdout} stderr={stderr}",
        out.status
    );
    assert!(stdout.contains("GOT: LOCAL_SECRET_42"), "stdout={stdout} stderr={stderr}");
    assert!(saw_secret.load(Ordering::SeqCst), "cloud upstream never received LOCAL_SECRET_42");

    bridge.close_key_sessions(&key.id).await;
    gw_srv.abort();
    up_srv.abort();
}

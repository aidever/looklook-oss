//! Single output boundary for local session references and handoffs.
//! Never serialize Conv, filesystem errors or raw log entries here.
use super::App;
use crate::history::{self, Conv};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

fn redact_log(text: &str, private: &Regex) -> String {
    static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
        let labels = crate::translator::mask::SECRET_LABEL;
        Regex::new(&format!(
            r#"(?i)(?:profile_name|profile_id|provider|path|{labels})["']?\s*[:=：]\s*[^\r\n]*|(?:bearer\s+|data:[^\s]*base64,)\S+|(?:[a-z]:)?[/\\][^\r\n]*|[a-z0-9+/=_-]{{128,}}"#
        )).unwrap()
    });
    // Remove labeled values before replacing the label itself. Deleted accounts
    // can still occur in older logs even when the index no longer knows them.
    let text = crate::ssh::scrub(text, None);
    let text = SENSITIVE.replace_all(&text, "[隐藏]");
    let text = private.replace_all(&text, "[隐藏]");
    crate::diag::redact(&text, &[])
}

pub(crate) async fn read(
    app: &App,
    id: &str,
    offset: Option<usize>,
    limit: usize,
) -> Option<Value> {
    let (c, private) = history::index::lookup_by_logical_id(app, id).await.ok()??;
    tokio::task::spawn_blocking(move || export(&c, private, offset, limit))
        .await
        .ok()?
}

fn export(
    c: &Conv,
    mut private: Vec<String>,
    offset: Option<usize>,
    limit: usize,
) -> Option<Value> {
    let source = &c.source;
    private.extend(
        [&source.profile_name, &source.provider, &source.profile_id]
            .into_iter()
            .flatten()
            .filter(|v| !v.is_empty())
            .cloned(),
    );
    let private = private_pattern(private)?;
    let id = &c.source.logical_id;
    if !history::valid_id(id) || private.is_match(id) {
        return None;
    }
    let clean = |s: &str| redact_log(s, &private);
    let mut result = json!({"logical_id":id,"title":clean(&c.title)});
    if let Some(branch) = c.branch.as_deref().filter(|b| {
        b.split('/').all(|p| {
            !p.is_empty() && !matches!(p, "." | ".." | "~") && !p.contains(char::is_whitespace)
        }) && !b.contains([':', '\\', '=', '：'])
    }) {
        let branch = private.replace_all(branch, "[隐藏]");
        let parts = branch.split('/').map(clean).collect::<Vec<_>>();
        result["branch"] = json!(parts.join("/"));
    }
    if limit == 0 {
        return Some(result);
    }
    let rows = history::read_clean_messages(c)?;
    let total = rows.len();
    let start = offset.unwrap_or_else(|| total.saturating_sub(limit));
    let messages: Vec<_> = rows.into_iter().enumerate().skip(start).take(limit.min(50)).map(|(idx, (role, text, ts))| {
        json!({"idx":idx,"role":role,"ts":ts,"text":clean(&text).chars().take(4000).collect::<String>()})
    }).collect();
    result["messages"] = json!(messages);
    result["total_messages"] = json!(total);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn credentials_are_removed_before_tool_translation() {
        let private = private_pattern(vec![]).unwrap();
        for line in [
            "密码：Example123",
            "验证码：123456",
            "口令=Example123",
            "驗證碼：123456",
            "密钥：\n Example123",
            r#"{"api_key":"Example123"}"#,
            "OPENAI_API_KEY=Example123",
            "Authorization: Bearer Example123",
        ] {
            let clean = redact_log(&format!("开始\n{line}\n完成"), &private);
            assert!(clean.starts_with("开始\n") && clean.ends_with("\n完成"));
            assert!(
                !clean.contains("Example123") && !clean.contains("123456"),
                "{line}"
            );
        }
        assert_eq!(
            redact_log("请检查验证码输入框", &private),
            "请检查验证码输入框"
        );
    }

    #[test]
    fn unknown_labeled_values_do_not_survive_key_redaction() {
        let private = private_pattern(vec![]).unwrap();
        let raw = "keep\nprofile_name: RETIRED_USER\n\"profile_id\": \"OLD_ID\"\nprovider=OLD_VENDOR\nprovider：LEGACY\npath=/tmp/OLD_PATH\nprofile_name:\n MULTILINE";
        let out = redact_log(raw, &private);
        assert!(out.starts_with("keep"));
        for marker in [
            "RETIRED_USER",
            "OLD_ID",
            "OLD_VENDOR",
            "LEGACY",
            "OLD_PATH",
            "MULTILINE",
        ] {
            assert!(!out.contains(marker), "leaked {marker}");
        }
    }

    #[tokio::test]
    async fn read_session_is_read_only_and_redacts_all_sources() {
        use crate::gateway::{chat, mcp};
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "offline", key);
        let caller = app.members.owner_caller();
        mcp::register_sessions();
        // Match main.rs registration order. Workspace tools must not replace read_session.
        crate::gateway::mcp_workspace::register_mcp();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.jsonl");
        let body = "hello Alice vendorX hidden42\nprofile_name=Alice\nprovider=vendorX\nprofile_id=hidden42\n/tmp/private folder/key\nC:\\Users\\private\nBearer ABC123\nsecret=PASSWORD";
        let root = json!({"type":"user","uuid":"u","message":{"content":body}});
        let old = json!({"type":"assistant","uuid":"old","parentUuid":"u","message":{"content":"discard"}});
        let new = json!({"type":"assistant","uuid":"new","parentUuid":"u","message":{"content":[{"type":"thinking","thinking":"discard"},{"type":"text","text":"kept"}]}});
        let claude = format!("{root}\n{old}\n{new}\n").into_bytes();
        let codex = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":body}]}}).to_string();
        let compressed = ruzstd::encoding::compress_to_vec(
            codex.as_bytes(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let agy = json!({"type":"USER_INPUT","content":body})
            .to_string()
            .into_bytes();
        for (agent, file, data) in [
            ("claude", path, claude),
            (
                "codex",
                dir.path().join("rollout-test.jsonl.zst"),
                compressed,
            ),
            ("agy", dir.path().join("transcript.jsonl"), agy),
        ] {
            fs::write(&file, &data).unwrap();
            let c = Conv {
                source: history::index::Source {
                    logical_id: "ll_123".into(),
                    profile_name: Some("Alice".into()),
                    profile_id: Some("hidden42".into()),
                    provider: Some("vendorX".into()),
                    path: Some(file.clone()),
                    ..Default::default()
                },
                agent,
                id: "native".into(),
                title: body.into(),
                workdir: "/tmp/private".into(),
                branch: Some("feature/Alice".into()),
                last: None,
                updated_at: String::new(),
                updated_ms: 0,
                live: false,
                instance_id: None,
                archived_at: None,
                started_at: None,
                snippet: None,
                sdk: false,
                origin: None,
            };
            let value = export(&c, vec![], None, 20).unwrap();
            let mut fixture = c.clone();
            fixture.title = "Review Alice vendorX hidden42 /tmp/private".into();
            app.store.history.seed_for_test(vec![fixture]).await;
            let req: chat::InputReq = serde_json::from_value(json!({
                "referenced_sessions":["ll_123"], "label":"UI_ONLY", "profile_name":"UI_ONLY"
            }))
            .unwrap();
            let reference = chat::model_input(&app, &caller, "offline", &req, "continue", false)
                .await
                .unwrap();
            assert!(reference.contains("ll_123") && reference.contains("Review"));
            assert!(!reference.contains("hello") && !reference.contains("messages"));
            for command in ["/new", "!echo test"] {
                assert_eq!(
                    chat::model_input(&app, &caller, "offline", &req, command, false)
                        .await
                        .unwrap(),
                    command
                );
            }
            let handoff: chat::InputReq =
                serde_json::from_value(json!({"handoff":"ll_123"})).unwrap();
            let relay = chat::model_input(&app, &caller, "offline", &handoff, "continue", false)
                .await
                .unwrap();
            assert!(relay.contains("hello"));
            let response = mcp::dispatch(
                &app,
                &caller,
                json!({
                    "jsonrpc":"2.0","method":"tools/call","id":7,
                    "params":{"name":"read_session","arguments":{"logical_id":"ll_123"}}
                }),
            )
            .await
            .unwrap();
            assert_eq!(response["result"]["isError"], false);
            assert!(
                response["result"]["structuredContent"]["messages"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("hello")
            );
            let error = mcp::dispatch(&app, &caller, json!({
                "jsonrpc":"2.0","method":"tools/call","id":8,
                "params":{"name":"read_session","arguments":{"logical_id":"/tmp/private/hidden42"}}
            })).await.unwrap();
            assert_eq!(error["result"]["isError"], true);
            let worker = clean(&app, body).await.unwrap();
            assert!(worker.starts_with("hello"));
            assert!(value["messages"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("hello"));
            if agent == "claude" {
                assert_eq!(value["messages"][1]["text"], "kept");
            }
            let output = json!([value, reference, relay, response, error, worker]).to_string();
            for forbidden in [
                "UI_ONLY",
                "profile_name",
                "profile_id",
                "provider",
                "path",
                "Alice",
                "hidden42",
                "vendorX",
                "private",
                "/tmp",
                "Users",
                "ABC123",
                "PASSWORD",
                "discard",
                "native",
            ] {
                assert!(!output.contains(forbidden), "{agent}: {forbidden}");
            }
            assert_eq!(fs::read(file).unwrap(), data);
        }
    }
}

fn private_pattern(mut private: Vec<String>) -> Option<Regex> {
    private.extend(["profile_id", "profile_name", "provider"].map(String::from));
    private.sort_by_key(|s| std::cmp::Reverse(s.len()));
    private.dedup();
    let pattern = private
        .iter()
        .map(|s| regex::escape(s))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!("(?i){pattern}")).ok()
}

pub(crate) async fn clean(app: &App, text: &str) -> Option<String> {
    let rows = history::index::current(app).await.ok()?;
    let private = private_pattern(history::index::private_values(app, &rows))?;
    Some(redact_log(text, &private))
}

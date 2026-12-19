//! 测试第三方接口：每个档位的模型发一句话，看能不能正常回。
//!
//! - **Claude Code**：真的跑 `claude -p`（和会话里一样的请求：同样的 beta 头、思考、强度参数），每个档位一个进程并行跑。
//!   服务商回的错误 Claude Code 只说一句“模型有问题”，原话在 `--debug-file` 里（`[ERROR] API error …: 404 {…}`），从那里取。
//!   用 `--setting-sources ""`：不读用户的 settings（CC Switch 写的服务商、hooks 都不掺进来），只测这个配置。
//! - **Codex**：直接请求服务商的 Responses 接口（`POST {base}/responses`，流式，和 Codex 发的一样的形状），
//!   每个要测的模型一个请求。

use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde_json::{json, Value};

/// 一个档位最多等多久
const WAIT: Duration = Duration::from_secs(90);
const PROMPT: &str = "Reply with exactly: OK";

/// 一个档位的结果：`slot`、请求的模型（没指定 = null，由 Claude Code / 接口自己对应）、`ok`、毫秒、出错时的原话
fn row(slot: &str, model: Option<&str>, ok: bool, ms: u128, actual: Option<String>, error: Option<String>) -> Value {
    json!({ "slot": slot, "model": model, "ok": ok, "ms": ms as u64, "actual": actual, "error": error })
}

/// 错误原话太长时截短（服务商有时回一整页 HTML）
fn short(s: &str) -> String {
    let s = s.trim();
    let mut out: String = s.chars().take(400).collect();
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

/// `--debug-file` 里最后一条接口错误：`[ERROR] API error (attempt 1/11): 404 404 {"type":"error","error":{"message":"…"}}`
fn api_error(log: &str) -> Option<String> {
    let line = log.lines().rev().find(|l| l.contains("API error"))?;
    let rest = line.split_once("): ").map(|(_, r)| r).unwrap_or(line);
    let status = rest.split_whitespace().next().filter(|s| s.chars().all(|c| c.is_ascii_digit()));
    let msg = rest.find('{').and_then(|i| serde_json::from_str::<Value>(&rest[i..]).ok()).and_then(|v| {
        v["error"]["message"].as_str().or_else(|| v["message"].as_str()).or_else(|| v["error"].as_str()).map(String::from)
    });
    Some(short(&match (status, msg) {
        (Some(s), Some(m)) => format!("{s} {m}"),
        (_, Some(m)) => m,
        _ => rest.to_string(),
    }))
}

/// Claude Code：每个档位跑一次 `claude -p`。`env`：这个配置的启动环境（见 `claude_profiles::test_env`）
pub async fn claude(shell: &str, home: &Path, env: &crate::model::LaunchEnv, slots: &[(&'static str, Option<&str>)]) -> Value {
    let Some(program) = crate::chat::claude_sdk::program(shell).await else {
        return json!({ "error": "claude_missing", "results": [] });
    };
    let path = crate::chat::codex_app::launch_path(shell, &program).await;
    let dir = home.join("run").join("model-test");
    let cwd = home.join("run").join("no-project");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::create_dir_all(&cwd);
    let runs = slots.iter().map(|&(slot, model)| {
        let (program, path, dir, cwd) = (program.clone(), path.clone(), dir.clone(), cwd.clone());
        async move {
            let log = dir.join(format!("{}.log", crate::util::random_id(10)));
            let mut cmd = crate::chat::claude_sdk::command(&program);
            cmd.args(["-p", "--output-format", "json", "--no-session-persistence", "--setting-sources", "", "--strict-mcp-config", "--tools", "", "--disable-slash-commands"]);
            if slot != "main" {
                cmd.args(["--model", slot]);
            }
            cmd.arg("--debug-file").arg(&log).arg(PROMPT);
            cmd.current_dir(&cwd).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
            if let Some(p) = path {
                cmd.env("PATH", p);
            }
            cmd.env_remove(crate::chat::hooks::INSTANCE_ENV).env_remove("TMUX").env_remove("TMUX_PANE");
            // 出错马上报（429、5xx 默认要重试十次，等很久）
            cmd.env("CLAUDE_CODE_MAX_RETRIES", "0");
            if let Err(e) = env.apply(&mut cmd) { return row(slot, model, false, 0, None, Some(e.code)); }
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            let start = Instant::now();
            let out = match cmd.spawn() {
                Ok(child) => tokio::time::timeout(WAIT, child.wait_with_output()).await,
                Err(e) => return row(slot, model, false, 0, None, Some(e.to_string())),
            };
            let ms = start.elapsed().as_millis();
            let debug = std::fs::read_to_string(&log).unwrap_or_default();
            let _ = std::fs::remove_file(&log);
            let out = match out {
                Ok(Ok(o)) => o,
                Ok(Err(e)) => return row(slot, model, false, ms, None, Some(e.to_string())),
                Err(_) => return row(slot, model, false, ms, None, Some("timeout".into())),
            };
            let text = String::from_utf8_lossy(&out.stdout);
            let v = text.find('{').and_then(|i| serde_json::from_str::<Value>(&text[i..]).ok()).unwrap_or(Value::Null);
            // 实际请求的模型：modelUsage 的键（Claude Code 按请求的模型记）
            let actual = v["modelUsage"].as_object().and_then(|m| m.keys().next().cloned());
            if v["is_error"] == false && v["subtype"] == "success" {
                return row(slot, model, true, ms, actual, None);
            }
            let why = api_error(&debug)
                .or_else(|| v["result"].as_str().filter(|s| !s.is_empty()).map(short))
                .or_else(|| Some(short(&String::from_utf8_lossy(&out.stderr))).filter(|s| !s.is_empty()))
                .unwrap_or_else(|| "failed".into());
            row(slot, model, false, ms, actual, Some(why))
        }
    });
    json!({ "results": join_all(runs).await })
}

/// Codex：`models` 是要测的（档位名 = 界面上的名字，模型 = 发给服务商的）
pub async fn codex(base_url: &str, key: &str, models: &[(String, String)]) -> Value {
    let client = match reqwest::Client::builder().timeout(WAIT).build() {
        Ok(c) => c,
        Err(e) => return json!({ "error": e.to_string(), "results": [] }),
    };
    let url = format!("{}/responses", base_url.trim_end_matches('/'));
    let runs = models.iter().map(|(slot, model)| {
        let (client, url) = (client.clone(), url.clone());
        async move {
            let body = json!({
                "model": model,
                "instructions": "You are a connectivity test.",
                "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": PROMPT }] }],
                "stream": true,
                "store": false,
            });
            let start = Instant::now();
            let r = client.post(&url).bearer_auth(key).json(&body).send().await;
            let res = match r {
                Err(e) => Err(request_error(e)),
                Ok(r) => read_codex_result(r).await,
            };
            let ms = start.elapsed().as_millis();
            match res {
                Ok(actual) => row(slot, Some(model), true, ms, actual, None),
                Err(e) => row(slot, Some(model), false, ms, None, Some(e)),
            }
        }
    });
    json!({ "results": join_all(runs).await })
}

fn request_error(e: reqwest::Error) -> String {
    if e.is_timeout() { "timeout".into() } else { short(&e.without_url().to_string()) }
}

type TestResult = Result<Option<String>, String>;

fn error_message(v: &Value) -> Option<&str> {
    v["error"]["message"].as_str().or_else(|| v["message"].as_str()).or_else(|| v["detail"].as_str()).or_else(|| v["error"].as_str())
}

/// 已收到错误状态时只短暂等待错误正文，避免服务商长时间不关连接。
async fn http_error(mut response: reqwest::Response) -> String {
    let status = response.status();
    let mut body = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        const LIMIT: usize = 16384;
        while let Ok(Some(chunk)) = response.chunk().await {
            body.extend_from_slice(&chunk[..chunk.len().min(LIMIT - body.len())]);
            if body.len() == LIMIT || serde_json::from_slice::<Value>(&body).is_ok() {
                break;
            }
        }
    }).await;
    let json = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    let text = String::from_utf8_lossy(&body);
    short(&format!("{} {}", status.as_u16(), error_message(&json).unwrap_or(&text)))
}

/// 只认终态，不把第一个 token 或 [DONE] 当成功。失败也不用等连接关闭。
fn terminal(data: &str) -> Option<TestResult> {
    if data.trim() == "[DONE]" {
        return Some(Err("stream ended without response.completed".into()));
    }
    let v = serde_json::from_str::<Value>(data).ok()?;
    let response = &v["response"];
    match v["type"].as_str() {
        Some("response.completed") => Some(Ok(response["model"].as_str().map(String::from))),
        Some("response.failed" | "response.cancelled" | "response.incomplete" | "error") => {
            let msg = error_message(response)
                .or_else(|| response["incomplete_details"]["reason"].as_str())
                .or_else(|| error_message(&v))
                .unwrap_or(v["type"].as_str()?);
            Some(Err(short(msg)))
        }
        _ if !v["error"].is_null() => Some(Err(short(error_message(&v).unwrap_or("error")))),
        _ => None,
    }
}

/// 以字节保留跨 chunk 的行（包括拆开的 UTF-8）；每读完一行就检查，兼容不发空行的服务商。
#[derive(Default)]
struct ProbeStream {
    line: Vec<u8>,
    data: String,
    received: usize,
    previous_cr: bool,
}

impl ProbeStream {
    fn push(&mut self, chunk: &[u8]) -> Option<TestResult> {
        for part in chunk.split_inclusive(|b| *b == b'\n' || *b == b'\r') {
            self.received += part.len();
            // 探针只要求回复 OK，不能让无终态的错误页面或持续输出耗尽内存。
            if self.received > 1024 * 1024 {
                return Some(Err("test response exceeds 1 MiB".into()));
            }
            let crlf = self.previous_cr && part == b"\n";
            self.previous_cr = part.ends_with(b"\r");
            if crlf {
                continue;
            }
            self.line.extend_from_slice(part);
            if !matches!(part.last(), Some(b'\n' | b'\r')) {
                continue;
            }
            let line = String::from_utf8_lossy(&self.line);
            let line = line.trim_end();
            if line.is_empty() {
                if self.data.contains('\n') {
                    if let Some(result) = terminal(&self.data) {
                        return Some(result);
                    }
                }
                self.data.clear();
            } else if let Some(data) = line.strip_prefix("data:") {
                if let Some(result) = terminal(data) {
                    return Some(result);
                }
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.trim_start());
            } else if line.starts_with('{') {
                if let Some(result) = terminal(line) {
                    return Some(result);
                }
            }
            self.line.clear();
        }
        None
    }
}

async fn read_codex_result(mut response: reqwest::Response) -> TestResult {
    if !response.status().is_success() {
        return Err(http_error(response).await);
    }
    let mut stream = ProbeStream::default();
    while let Some(chunk) = response.chunk().await.map_err(request_error)? {
        if let Some(result) = stream.push(&chunk) {
            return result;
        }
    }
    if stream.received == 0 {
        return Err("empty response".into());
    }
    stream.push(b"\n\n\n").unwrap_or_else(|| Err("stream ended without response.completed".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_debug_error() {
        let log = "x\n2026-11-26T06:52:38.630Z [ERROR] API error (attempt 1/11): 404 404 {\"type\":\"error\",\"error\":{\"type\":\"not_found_error\",\"message\":\"channel not found\"}}\n";
        assert_eq!(api_error(log).as_deref(), Some("404 channel not found"));
        assert_eq!(api_error("[ERROR] API error (attempt 1/1): Connection error.").as_deref(), Some("Connection error."));
        assert_eq!(api_error("nothing"), None);
    }

    #[test]
    fn parses_sse() {
        let ok = "event: response.created\ndata: {\"type\":\"response.created\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"model\":\"kimi-k3\"}}\n";
        assert_eq!(ProbeStream::default().push(ok.as_bytes()), Some(Ok(Some("kimi-k3".into()))));
        let bad = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"no such model\"}}}\n";
        assert_eq!(ProbeStream::default().push(bad.as_bytes()), Some(Err("no such model".into())));
        assert!(ProbeStream::default().push(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"OK\"}\n\n").is_none());
        assert_eq!(terminal(r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#), Some(Err("max_output_tokens".into())));
        assert!(matches!(terminal("[DONE]"), Some(Err(_))));
        assert!(matches!(ProbeStream::default().push(&vec![b'a'; 1024 * 1024 + 1]), Some(Err(_))));
    }

    #[test]
    fn handles_split_sse_and_utf8() {
        let data = ": keepalive\r\n\r\ndata: {\"type\":\"error\",\r\ndata: \"message\":\"已停用\"}\r\n\r\n";
        let mut stream = ProbeStream::default();
        let result = data.as_bytes().chunks(1).find_map(|chunk| stream.push(chunk));
        assert_eq!(result, Some(Err("已停用".into())));
    }

    #[tokio::test]
    async fn returns_before_upstream_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        for (status, data, expected) in [
            ("200 OK", "data: {\"type\":\"response.completed\",\"response\":{\"model\":\"demo\"}}\n\n", Ok(Some("demo".into()))),
            ("200 OK", "data: {\"type\":\"error\",\"message\":\"denied\"}\n\n", Err("denied".into())),
            ("429 Too Many Requests", "{\"error\":{\"message\":\"limit\"}}", Err("429 limit".into())),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read(&mut [0; 4096]).await.unwrap();
                socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 10000\r\n\r\n{data}").as_bytes()).await.unwrap();
                std::future::pending::<()>().await;
            });
            let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
            let response = client.get(format!("http://{addr}/responses")).send().await.unwrap();
            let result = tokio::time::timeout(Duration::from_secs(1), read_codex_result(response)).await;
            server.abort();
            assert_eq!(result.unwrap(), expected);
        }
    }
}

//! `looklook mcp-stdio <地址>`：把 stdio 的 MCP 转成对看看本机 HTTP 接口的请求（agy 的 ACP 只收 stdio 的 MCP 服务，
//! 助理工具在 `/mcp/assistant`，见 `assistant::agy_session_extra`）。
//!
//! 一行一条 JSON-RPC，原样 POST 过去，回来的原样写回一行；通知（202、没有内容）不回。请求各自并发发出（派活这类工具要跑一阵，
//! 不挡住后面的），回答按到的先后写回。令牌从环境变量 [`AUTH_ENV`] 读，不放命令行。只连本机，不走代理。

use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

/// `Authorization` 头的值（`Bearer …`）
pub const AUTH_ENV: &str = "LOOKLOOK_MCP_AUTH";
/// 子命令名（`main.rs` 最先认出来）
pub const SUBCOMMAND: &str = "mcp-stdio";

/// 只转发到本机（使用完整 URL 解析，防止 userinfo 如 `http://127.0.0.1@evil/` 绕过）
fn local_url(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    u.scheme() == "http"
        && u.username().is_empty()
        && u.password().is_none()
        && matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// 请求失败时替它回一条错误（有 id 的才回）
fn error_reply(msg: &Value, why: &str) -> Option<Value> {
    let id = msg.get("id").filter(|v| !v.is_null())?;
    Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": format!("Looklook is not reachable: {why}") } }))
}

pub async fn run(url: String) -> anyhow::Result<()> {
    anyhow::ensure!(local_url(&url), "mcp-stdio only forwards to this computer (http://127.0.0.1:…)");
    let auth = std::env::var(AUTH_ENV).unwrap_or_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let out = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let (client, out, url, auth) = (client.clone(), out.clone(), url.clone(), auth.clone());
        tokio::spawn(async move {
            let msg: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            let mut req = client.post(&url).header("content-type", "application/json").header("accept", "application/json").body(line);
            if !auth.is_empty() {
                req = req.header("authorization", auth);
            }
            let reply = match req.send().await {
                Ok(r) if r.status().is_success() => match r.bytes().await {
                    Ok(b) if b.iter().all(u8::is_ascii_whitespace) => None,
                    Ok(b) => match serde_json::from_slice::<Value>(&b) {
                        Ok(v) => Some(v),
                        Err(e) => error_reply(&msg, &e.to_string()),
                    },
                    Err(e) => error_reply(&msg, &e.to_string()),
                },
                Ok(r) => error_reply(&msg, &format!("HTTP {}", r.status().as_u16())),
                Err(e) => error_reply(&msg, &e.to_string()),
            };
            // 一批请求的回答是数组：拆开一条一行
            let items = match reply {
                Some(Value::Array(a)) => a,
                Some(v) => vec![v],
                None => vec![],
            };
            let mut o = out.lock().await;
            for v in items {
                let _ = o.write_all(format!("{v}\n").as_bytes()).await;
            }
            let _ = o.flush().await;
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local() {
        assert!(local_url("http://127.0.0.1:1234/mcp/assistant"));
        assert!(local_url("http://localhost:1234/x"));
        assert!(local_url("http://[::1]:1234/x"));
        assert!(!local_url("https://127.0.0.1:1234/x"));
        assert!(!local_url("http://example.com/x"));
        assert!(!local_url("http://127.0.0.1.evil.com:80/x"));
        assert!(!local_url("http://127.0.0.1:80@evil.com/mcp"));
        assert!(!local_url("http://localhost@evil.com/mcp"));
    }

    #[test]
    fn errors_only_for_requests() {
        assert!(error_reply(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), "x").is_none());
        assert_eq!(error_reply(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }), "x").unwrap()["id"], 3);
    }
}

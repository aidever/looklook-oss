//! 测试用的假飞书：开放接口（记下每个请求，按路径给固定的回答）+ 长连接（发事件、收应答）。
//! 照官方文档的请求和回应格式写，和真飞书对不上的地方要靠真机发现（docs/FEISHU_BOT.md §6）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use super::ws::{Frame, METHOD_CONTROL, METHOD_DATA};

/// 收到的一个开放接口请求
#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    /// 带查询串
    pub path: String,
    pub body: Vec<u8>,
}

impl Req {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }

    /// 消息、卡片的 content（是一段 JSON 字符串）
    pub fn content(&self) -> Value {
        let v = self.json();
        let raw = v["content"].as_str().or(v["data"].as_str()).or(v["card"]["data"].as_str()).unwrap_or_default().to_string();
        serde_json::from_str(&raw).unwrap_or(Value::String(raw))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Option<Value>>>>>;

pub struct Fake {
    pub base: String,
    pub reqs: Arc<Mutex<Vec<Req>>>,
    events: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    pub connected: Arc<AtomicBool>,
    seq: AtomicUsize,
    /// 假群标签页：chat_id → tabs
    pub tabs: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    /// 假任务：guid → task JSON
    pub tasks: Arc<Mutex<HashMap<String, Value>>>,
    /// 假会议录制调用次数（测试 124002 重试）
    pub recording_calls: Arc<Mutex<HashMap<String, usize>>>,
}

/// 下载图片时给的：一张 16×16 的红色 PNG（和 chat_e2e_codex 用的同一张）
pub fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAF0lEQVR4nGP4z8BAEiJN9aiGUQ1DSgMAkPn/Afnh+ngAAAAASUVORK5CYII=").unwrap()
}

impl Fake {
    pub async fn start() -> Arc<Self> {
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", http.local_addr().unwrap());
        let ws_url = format!("ws://{}/?device_id=d&service_id=33", ws.local_addr().unwrap());
        let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let fake = Arc::new(Fake {
            base,
            reqs: Default::default(),
            events: tx,
            pending: Default::default(),
            connected: Default::default(),
            seq: AtomicUsize::new(0),
            tabs: Default::default(),
            tasks: Default::default(),
            recording_calls: Default::default(),
        });
        let counter = Arc::new(AtomicUsize::new(0));
        let text_calls = Arc::new(AtomicUsize::new(0));
        let reqs = fake.reqs.clone();
        let tabs = fake.tabs.clone();
        let tasks = fake.tasks.clone();
        let recording_calls = fake.recording_calls.clone();
        let router = axum::Router::new().fallback(move |method: axum::http::Method, uri: axum::http::Uri, headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let (reqs, counter, text_calls, ws_url, tabs, tasks, recording_calls) =
                (reqs.clone(), counter.clone(), text_calls.clone(), ws_url.clone(), tabs.clone(), tasks.clone(), recording_calls.clone());
            async move {
                let path = uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
                reqs.lock().unwrap().push(Req { method: method.to_string(), path: path.clone(), body: body.to_vec() });
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let p = uri.path();
                use axum::response::IntoResponse;
                let ok = |data: Value| axum::Json(json!({ "code": 0, "msg": "success", "data": data })).into_response();
                if p.contains("/resources/") {
                    return ([(axum::http::header::CONTENT_TYPE, "image/png")], png()).into_response();
                }
                match (method.as_str(), p) {
                    (_, "/open-apis/auth/v3/tenant_access_token/internal") => axum::Json(json!({ "code": 0, "msg": "ok", "tenant_access_token": "t-1", "expire": 7200 })).into_response(),
                    (_, "/callback/ws/endpoint") => ok(json!({ "URL": ws_url, "ClientConfig": { "PingInterval": 30 } })),
                    (_, "/open-apis/bot/v3/info") => axum::Json(json!({ "code": 0, "msg": "ok", "bot": { "open_id": "ou_bot", "app_name": "看看" } })).into_response(),
                    ("POST", "/open-apis/cardkit/v1/cards") => ok(json!({ "card_id": format!("c{n}") })),
                    ("PUT", p) if p.contains("/elements/") => {
                        // 第 3 次推文本时假装流式已经自动关了（200850），看会不会重新打开再推
                        if text_calls.fetch_add(1, Ordering::SeqCst) == 2 {
                            return axum::Json(json!({ "code": 200850, "msg": "streaming timeout" })).into_response();
                        }
                        ok(json!({}))
                    }
                    ("POST", p) if p.ends_with("/reactions") => ok(json!({ "reaction_id": format!("r{n}") })),
                    ("POST", "/open-apis/im/v1/chats") => ok(json!({ "chat_id": "oc_proj" })),
                    ("GET", "/open-apis/im/v1/chats") => ok(json!({
                        "items": [
                            { "chat_id": "oc_group", "name": "产品研发群", "avatar": "", "description": "项目群" },
                            { "chat_id": "oc_design", "name": "设计讨论群", "avatar": "", "description": "" },
                        ],
                        "has_more": false,
                    })),
                    // 群标签页（feishu/tabs.rs）
                    ("POST", p) if p.starts_with("/open-apis/im/v1/chats/") && p.ends_with("/chat_tabs") => {
                        let chat = p.strip_prefix("/open-apis/im/v1/chats/").unwrap().strip_suffix("/chat_tabs").unwrap().to_string();
                        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let mut g = tabs.lock().unwrap();
                        let list = g.entry(chat).or_default();
                        let mut created = Vec::new();
                        for (idx, item) in v["chat_tabs"].as_array().into_iter().flatten().enumerate() {
                            let mut t = item.clone();
                            t["tab_id"] = json!(format!("tab_{n}_{idx}"));
                            list.push(t.clone());
                            created.push(t);
                        }
                        ok(json!({ "chat_tabs": created }))
                    }
                    ("DELETE", p) if p.starts_with("/open-apis/im/v1/chats/") && p.ends_with("/chat_tabs/delete_tabs") => {
                        let chat = p.strip_prefix("/open-apis/im/v1/chats/").unwrap().strip_suffix("/chat_tabs/delete_tabs").unwrap().to_string();
                        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let drop_ids: Vec<String> = v["tab_ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
                        let mut g = tabs.lock().unwrap();
                        let list = g.entry(chat).or_default();
                        list.retain(|t| !drop_ids.iter().any(|id| t["tab_id"].as_str() == Some(id.as_str())));
                        ok(json!({ "chat_tabs": list.clone() }))
                    }
                    ("GET", p) if p.starts_with("/open-apis/im/v1/chats/") && p.ends_with("/chat_tabs/list_tabs") => {
                        let chat = p.strip_prefix("/open-apis/im/v1/chats/").unwrap().strip_suffix("/chat_tabs/list_tabs").unwrap().to_string();
                        let list = tabs.lock().unwrap().get(&chat).cloned().unwrap_or_default();
                        ok(json!({ "chat_tabs": list }))
                    }
                    // 通讯录按 open_id 取用户信息
                    ("GET", p) if p.starts_with("/open-apis/contact/v3/users/") => {
                        let oid = p.strip_prefix("/open-apis/contact/v3/users/").unwrap_or_default();
                        ok(json!({ "user": { "open_id": oid, "name": format!("用户{oid}"), "avatar": { "avatar_72": format!("https://avatar.test/{oid}.png") } } }))
                    }
                    // 会议录制（feishu/minutes.rs）：meeting_retry 前 2 次返回 124002，第 3 次成功；meeting_denied 返回不允许导出的妙记链接
                    ("GET", p) if p.starts_with("/open-apis/vc/v1/meetings/") && p.ends_with("/recording") => {
                        let mid = p.strip_prefix("/open-apis/vc/v1/meetings/").unwrap().strip_suffix("/recording").unwrap().to_string();
                        let mut calls = recording_calls.lock().unwrap();
                        let c = calls.entry(mid.clone()).or_insert(0);
                        *c += 1;
                        if mid.starts_with("meeting_retry") && *c <= 2 {
                            return axum::Json(json!({ "code": 124002, "msg": "recording is still generating" })).into_response();
                        }
                        let token = if mid.starts_with("meeting_denied") { "obcn_denied_001" } else if mid.starts_with("meeting_retry") { "obcn_retry_001" } else { "obcn_ok_001" };
                        ok(json!({ "recording": { "url": format!("https://demo.feishu.cn/minutes/{token}"), "duration": "1200000" } }))
                    }
                    // 妙记导出逐字稿（feishu/minutes.rs）
                    ("GET", p) if p.starts_with("/open-apis/minutes/v1/minutes/") && p.ends_with("/transcript") => {
                        let token = p.strip_prefix("/open-apis/minutes/v1/minutes/").unwrap().strip_suffix("/transcript").unwrap();
                        if token.contains("denied") {
                            return axum::Json(json!({ "code": 2091005, "msg": "transcript export not allowed" })).into_response();
                        }
                        let transcript = "张三 00:00:05\n今天同步一下团队版进度。\n\n李四 00:01:12\n飞书群绑定和妙记自动导入本周完成。";
                        ([(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], transcript).into_response()
                    }
                    // 飞书任务 v2（feishu/tasks.rs）
                    ("POST", "/open-apis/task/v2/tasks") => {
                        let mut v: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let guid = format!("task_guid_{n}");
                        v["guid"] = json!(guid);
                        if v.get("completed_at").is_none() {
                            v["completed_at"] = json!("0");
                        }
                        tasks.lock().unwrap().insert(guid.clone(), v.clone());
                        ok(json!({ "task": v }))
                    }
                    ("POST", p) if p.starts_with("/open-apis/task/v2/tasks/") && p.ends_with("/add_members") => {
                        let guid = p.strip_prefix("/open-apis/task/v2/tasks/").unwrap().strip_suffix("/add_members").unwrap().to_string();
                        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let mut g = tasks.lock().unwrap();
                        if let Some(t) = g.get_mut(&guid) {
                            t["members"] = v["members"].clone();
                            return ok(json!({ "task": t.clone() }));
                        }
                        axum::Json(json!({ "code": 1470404, "msg": "task not found" })).into_response()
                    }
                    ("PATCH", p) if p.starts_with("/open-apis/task/v2/tasks/") => {
                        let guid = p.strip_prefix("/open-apis/task/v2/tasks/").unwrap().to_string();
                        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let mut g = tasks.lock().unwrap();
                        if let Some(t) = g.get_mut(&guid) {
                            if let Some(obj) = v["task"].as_object() {
                                for (k, val) in obj {
                                    t[k] = val.clone();
                                }
                            }
                            return ok(json!({ "task": t.clone() }));
                        }
                        axum::Json(json!({ "code": 1470404, "msg": "task not found" })).into_response()
                    }
                    ("GET", p) if p.starts_with("/open-apis/task/v2/tasks/") => {
                        let guid = p.strip_prefix("/open-apis/task/v2/tasks/").unwrap().to_string();
                        if let Some(t) = tasks.lock().unwrap().get(&guid).cloned() {
                            return ok(json!({ "task": t }));
                        }
                        axum::Json(json!({ "code": 1470404, "msg": "task not found" })).into_response()
                    }
                    // 合并转发：一条转发 + 两条子消息（张三说的）；同一个人的第二段
                    ("GET", "/open-apis/im/v1/messages/om_fwd") => ok(json!({ "items": [
                        { "message_id": "om_fwd", "msg_type": "merge_forward", "body": { "content": "Merged and Forwarded Message" } },
                        { "message_id": "om_fwd1", "upper_message_id": "om_fwd", "chat_id": "oc_dm", "sender": { "id": "ou_zhang", "id_type": "open_id", "sender_type": "user" }, "msg_type": "text", "body": { "content": "{\"text\":\"线上登录 500\"}" } },
                        { "message_id": "om_fwd2", "upper_message_id": "om_fwd", "chat_id": "oc_dm", "sender": { "id": "ou_zhang", "id_type": "open_id", "sender_type": "user" }, "msg_type": "text", "body": { "content": "{\"text\":\"暗号是 ZEBRA\"}" } },
                    ] })),
                    ("GET", "/open-apis/im/v1/messages/om_fwd_b") => ok(json!({ "items": [
                        { "message_id": "om_fwd_b", "msg_type": "merge_forward", "body": { "content": "Merged and Forwarded Message" } },
                        { "message_id": "om_fwd_b1", "upper_message_id": "om_fwd_b", "chat_id": "oc_dm", "sender": { "id": "ou_zhang", "id_type": "open_id", "sender_type": "user" }, "msg_type": "text", "body": { "content": "{\"text\":\"第二个暗号是 OTTER\"}" } },
                    ] })),
                    // 群里被引用的一条：张三 @ 了用户本人问问题
                    ("GET", "/open-apis/im/v1/messages/om_q") => ok(json!({ "items": [
                        { "message_id": "om_q", "msg_type": "text", "chat_id": "oc_group", "sender": { "id": "ou_zhang", "id_type": "open_id", "sender_type": "user" }, "mentions": [{ "key": "@_user_1", "id": "ou_me", "id_type": "open_id", "name": "我" }], "body": { "content": "{\"text\":\"@_user_1 发布脚本在哪个目录？\"}" } },
                    ] })),
                    // 机器人自己之前在群里的回复
                    ("GET", p) if p.starts_with("/open-apis/im/v1/messages/om_b") => ok(json!({ "items": [
                        { "message_id": p.rsplit('/').next().unwrap_or_default(), "msg_type": "post", "chat_id": "oc_group", "sender": { "id": "cli_test", "id_type": "app_id", "sender_type": "app" }, "body": { "content": "{\"title\":\"\",\"content\":[[{\"tag\":\"text\",\"text\":\"在 scripts/ 下\"}]]}" } },
                    ] })),
                    // 飞书登录（feishu/auth.rs）：code abc → 令牌 u-abc → 用户 ou_abc
                    ("POST", "/open-apis/authen/v2/oauth/token") => {
                        let code = serde_json::from_slice::<Value>(&body).unwrap_or_default()["code"].as_str().unwrap_or_default().to_string();
                        axum::Json(json!({ "code": 0, "access_token": format!("u-{code}"), "expires_in": 7200, "token_type": "Bearer" })).into_response()
                    }
                    ("GET", "/open-apis/authen/v1/user_info") => {
                        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
                        let who = auth.strip_prefix("Bearer u-").unwrap_or("nobody");
                        ok(json!({ "open_id": format!("ou_{who}"), "name": format!("名{who}"), "avatar_thumb": "" }))
                    }
                    ("GET", p) if p.starts_with("/open-apis/im/v1/chats/") && p.ends_with("/members") => {
                        if path.contains("page_token=p2") {
                            ok(json!({ "items": [{ "member_id": "ou_abc", "name": "abc" }], "has_more": false }))
                        } else {
                            ok(json!({ "items": [{ "member_id": "ou_grp", "name": "群友" }], "has_more": true, "page_token": "p2" }))
                        }
                    }
                    ("POST", "/open-apis/im/v1/images") => ok(json!({ "image_key": format!("img_up{n}") })),
                    ("POST", "/open-apis/im/v1/files") => ok(json!({ "file_key": format!("file_up{n}") })),
                    // 发给人（私聊）的带上私聊的 chat_id
                    ("POST", p) if p.starts_with("/open-apis/im/v1/messages") => ok(json!({ "message_id": format!("om_b{n}"), "chat_id": if path.contains("receive_id_type=open_id") { "oc_dm" } else { "" } })),
                    _ => ok(json!({})),
                }
            }
        });
        tokio::spawn(async move { axum::serve(http, router).await.unwrap() });
        // 长连接：只接一条（看看每台电脑连一条）
        let (pending, connected) = (fake.pending.clone(), fake.connected.clone());
        tokio::spawn(async move {
            let mut rx = rx;
            loop {
                let Ok((tcp, _)) = ws.accept().await else { return };
                let Ok(sock) = tokio_tungstenite::accept_async(tcp).await else { continue };
                connected.store(true, Ordering::SeqCst);
                let (mut out, mut inp) = sock.split();
                loop {
                    tokio::select! {
                        ev = rx.recv() => {
                            let Some(b) = ev else { return };
                            if out.send(Message::Binary(b.into())).await.is_err() { break }
                        }
                        m = inp.next() => {
                            let Some(Ok(Message::Binary(b))) = m else { break };
                            let Ok(f) = Frame::decode(&b) else { continue };
                            if f.method == METHOD_CONTROL {
                                let pong = Frame { method: METHOD_CONTROL, service: 33, headers: vec![("type".into(), "pong".into())], ..Default::default() };
                                let _ = out.send(Message::Binary(pong.encode().into())).await;
                                continue;
                            }
                            let id = f.header("message_id").unwrap_or_default().to_string();
                            let resp: Value = f.payload.as_deref().and_then(|p| serde_json::from_slice(p).ok()).unwrap_or_default();
                            let data = resp["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()).and_then(|d| serde_json::from_slice::<Value>(&d).ok());
                            if let Some(tx) = pending.lock().unwrap().remove(&id) {
                                let _ = tx.send(data);
                            }
                        }
                    }
                }
                connected.store(false, Ordering::SeqCst);
            }
        });
        fake
    }

    /// 经长连接发一条事件或回调，等应答（卡片回调的 toast、新卡片）
    pub async fn push(&self, kind: &str, v: Value) -> Option<Value> {
        let id = format!("m{}", self.seq.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let f = Frame { method: METHOD_DATA, service: 33, headers: vec![("type".into(), kind.into()), ("message_id".into(), id)], payload: Some(v.to_string().into_bytes()), ..Default::default() };
        self.events.send(f.encode()).unwrap();
        // 飞书要求 3 秒内应答
        tokio::time::timeout(Duration::from_secs(3), rx).await.expect("回调 3 秒内没应答").unwrap()
    }

    pub fn reqs(&self) -> Vec<Req> {
        self.reqs.lock().unwrap().clone()
    }

    /// 只看第 `from` 个之后的请求
    pub async fn wait_after(&self, from: usize, what: &str, secs: u64, f: impl Fn(&Req) -> bool) -> Req {
        for _ in 0..secs * 5 {
            if let Some(r) = self.reqs().into_iter().skip(from).find(|r| f(r)) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        for r in self.reqs().into_iter().skip(from) {
            eprintln!("  {} {} {}", r.method, r.path, r.text().chars().take(400).collect::<String>());
        }
        panic!("等不到：{what}");
    }
}

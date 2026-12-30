//! 推送取代轮询（docs/TRANSPORT_DESIGN_2026-12-09.md §6）：`GET /api/<x>/events` 是一条 SSE 流，
//! 先发一份快照，之后内容变了才再发（事件名 `snapshot`，`id` 与内容里的 `ver` 是内容摘要）。
//!
//! 快照就是原来轮询接口的应答（同一个处理函数算出来，权限过滤一致）。什么时候重算：有变化信号就重算（多个信号 300 ms 内合并），
//! 没有信号的部分按兜底间隔在本机重算——本机算一下很便宜，没变就不发，线路上只剩真正的变化。
//! 带 `?since=<ver>` 订阅时，第一份快照和页面手里的一样就不发。

use std::convert::Infallible;
use std::future::Future;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

/// 变化信号接连来时，等这么久再算（合并成一次）
const SETTLE: Duration = Duration::from_millis(300);

#[derive(Deserialize, Default)]
pub struct Since {
    #[serde(default)]
    pub since: Option<String>,
    pub delta: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// 每次算都会变、本身不算“变化”的字段（照发，但不进版本）
const VOLATILE: &[&str] = &["server_time", "metrics"];

/// 内容摘要（16 位十六进制），同样的内容同样的版本；[`VOLATILE`] 里的字段不算。
/// 流式直接哈希 JSON 值，零深拷贝、零中间大字符串分配。
pub fn ver_of(v: &Value) -> String {
    fn feed(v: &Value, h: &mut Sha256) {
        match v {
            Value::Null => h.update(b"N"),
            Value::Bool(b) => h.update(if *b { b"T" } else { b"F" }),
            Value::Number(n) => {
                h.update(b"#");
                let s = n.to_string();
                h.update((s.len() as u64).to_le_bytes());
                h.update(s.as_bytes());
            }
            Value::String(s) => {
                h.update(b"S");
                h.update((s.len() as u64).to_le_bytes());
                h.update(s.as_bytes());
            }
            Value::Array(a) => {
                h.update(b"[");
                h.update((a.len() as u64).to_le_bytes());
                for item in a {
                    feed(item, h);
                }
                h.update(b"]");
            }
            Value::Object(m) => {
                h.update(b"{");
                for (k, val) in m {
                    if VOLATILE.contains(&k.as_str()) {
                        continue;
                    }
                    h.update((k.len() as u64).to_le_bytes());
                    h.update(k.as_bytes());
                    h.update(b":");
                    feed(val, h);
                }
                h.update(b"}");
            }
        }
    }
    let mut h = Sha256::new();
    feed(v, &mut h);
    let d = h.finalize();
    data_encoding::HEXLOWER.encode(&d[..8])
}

struct St<F> {
    f: F,
    wake: Vec<watch::Receiver<u64>>,
    every: Duration,
    last: Option<String>,
    first: bool,
}

/// 快照流的事件序列（不含 SSE 包装，测试直接用）：`(ver, 内容)`。`f` 返回 `None` 表示这次没算出来（下次再试）。
pub fn changes<F, Fut>(since: Option<String>, wake: Vec<watch::Receiver<u64>>, every: Duration, f: F) -> impl Stream<Item = (String, Value)> + Send
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Value>> + Send + 'static,
{
    let st = St { f, wake, every, last: since.filter(|s| !s.is_empty()), first: true };
    futures_util::stream::unfold(st, |mut st| async move {
        loop {
            if !st.first {
                let woke = if st.wake.is_empty() {
                    tokio::time::sleep(st.every).await;
                    false
                } else {
                    let got = {
                        let any = futures_util::future::select_all(st.wake.iter_mut().map(|w| Box::pin(w.changed())));
                        tokio::select! {
                            _ = tokio::time::sleep(st.every) => None,
                            (r, i, _) = any => Some((r.is_ok(), i)),
                        }
                    };
                    match got {
                        Some((true, _)) => true,
                        Some((false, i)) => {
                            // 发送端没了：这个信号不再用
                            st.wake.remove(i);
                            false
                        }
                        None => false,
                    }
                };
                if woke {
                    tokio::time::sleep(SETTLE).await;
                    for w in &mut st.wake {
                        w.borrow_and_update();
                    }
                }
            }
            st.first = false;
            let Some(v) = (st.f)().await else { continue };
            let ver = ver_of(&v);
            if st.last.as_deref() == Some(ver.as_str()) {
                continue;
            }
            st.last = Some(ver.clone());
            return Some(((ver, v), st));
        }
    })
}

/// 包成 SSE：`event: snapshot`、`id: <ver>`、`data: {"ver":…,"data":…}`。
pub fn sse<F, Fut>(since: Option<String>, wake: Vec<watch::Receiver<u64>>, every: Duration, f: F) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Value>> + Send + 'static,
{
    use futures_util::StreamExt;
    let s = changes(since, wake, every, f).map(|(ver, v)| Ok(Event::default().event("snapshot").id(ver.clone()).data(json!({ "ver": ver, "data": v }).to_string())));
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

fn keyed_delta(key_field: &str, base: &str, old: &Value, ver: &str, new: &Value) -> Option<String> {
    use std::collections::HashMap;
    let before = old["items"].as_array()?;
    let after = new["items"].as_array()?;
    let mut rows = HashMap::with_capacity(before.len());
    for row in before {
        rows.insert(row[key_field].as_str()?, row);
    }
    let mut changed = Vec::new();
    for row in after {
        if rows.get(row[key_field].as_str()?).copied() != Some(row) {
            changed.push(row);
        }
    }
    if !after.is_empty() && changed.len() == after.len() {
        return None;
    }
    let mut patch = json!({"base":base, "ver":ver, "items":changed});
    if !before.iter().map(|r| &r[key_field]).eq(after.iter().map(|r| &r[key_field])) {
        patch["order"] = Value::Array(after.iter().map(|r| r[key_field].clone()).collect());
    }
    if let Some(obj) = new.as_object() {
        for (k, v) in obj {
            if k != "items" && old.get(k) != Some(v) {
                patch[k] = v.clone();
            }
        }
    }
    Some(patch.to_string())
}

fn instance_delta(base: &str, old: &Value, ver: &str, new: &Value) -> Option<String> {
    keyed_delta("id", base, old, ver, new)
}

fn folder_delta(base: &str, old: &Value, ver: &str, new: &Value) -> Option<String> {
    keyed_delta("workdir", base, old, ver, new)
}

const DELTA_RING_CAP: usize = 64;

#[derive(Default)]
pub struct DeltaRing {
    inner: std::sync::Mutex<std::collections::VecDeque<(String, String, String)>>,
}

impl DeltaRing {
    pub fn record(&self, base: String, ver: String, patch: String) {
        let mut q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if q.back().is_some_and(|(b, v, _)| b == &base && v == &ver) {
            return;
        }
        if q.len() >= DELTA_RING_CAP {
            q.pop_front();
        }
        q.push_back((base, ver, patch));
    }

    pub fn chain_from(&self, since: &str, target: &str) -> Option<Vec<(String, String)>> {
        if since == target {
            return Some(Vec::new());
        }
        let q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut cur = since;
        for (b, v, patch) in q.iter() {
            if b == cur {
                out.push((v.clone(), patch.clone()));
                cur = v.as_str();
                if cur == target {
                    return Some(out);
                }
            }
        }
        None
    }
}

pub fn instances_sse<F, Fut>(q: Since, wake: Vec<watch::Receiver<u64>>, every: Duration, f: F) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Value>> + Send + 'static,
{
    instances_sse_with_ring(q, wake, every, None, f)
}

pub fn instances_sse_with_ring<F, Fut>(
    q: Since,
    wake: Vec<watch::Receiver<u64>>,
    every: Duration,
    ring: Option<std::sync::Arc<DeltaRing>>,
    f: F,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Value>> + Send + 'static,
{
    use futures_util::StreamExt;
    let delta = q.delta.as_deref() == Some("1");
    let initial_since = q.since.clone().filter(|s| !s.is_empty());
    let mut previous: Option<(String, Value)> = None;
    let mut first = true;
    let stream = changes(q.since, wake, every, f).flat_map(move |(ver, data)| {
        let mut events: Vec<Result<Event, Infallible>> = Vec::new();
        let mut handled_by_ring = false;
        if first && delta {
            if let (Some(since), Some(r)) = (initial_since.as_deref(), ring.as_ref()) {
                if let Some(chain) = r.chain_from(since, &ver) {
                    for (v, body) in chain {
                        events.push(Ok(Event::default().id(v).event("delta").data(body)));
                    }
                    handled_by_ring = true;
                }
            }
        }
        first = false;
        if !handled_by_ring {
            let patch = previous.as_ref().and_then(|(base, old)| {
                let p = instance_delta(base, old, &ver, &data)?;
                if let Some(r) = ring.as_ref() {
                    r.record(base.clone(), ver.clone(), p.clone());
                }
                Some(p)
            });
            let event = Event::default().id(ver.clone());
            let event = match patch {
                Some(body) => event.event("delta").data(body),
                None => event.event("snapshot").data(json!({"ver":ver, "data":data}).to_string()),
            };
            events.push(Ok(event));
        }
        if delta {
            previous = Some((ver, data));
        }
        futures_util::stream::iter(events)
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

pub fn folders_sse<F, Fut>(q: Since, wake: Vec<watch::Receiver<u64>>, every: Duration, f: F) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Value>> + Send + 'static,
{
    use futures_util::StreamExt;
    let delta = q.delta.as_deref() == Some("1");
    let mut previous: Option<(String, Value)> = None;
    let stream = changes(q.since, wake, every, f).map(move |(ver, data)| {
        let patch = previous.as_ref().and_then(|(base, old)| folder_delta(base, old, &ver, &data));
        let event = Event::default().id(ver.clone());
        let event = match patch {
            Some(body) => event.event("delta").data(body),
            None => event.event("snapshot").data(json!({"ver":ver, "data":data}).to_string()),
        };
        if delta {
            previous = Some((ver, data));
        }
        Ok(event)
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    #[tokio::test(start_paused = true)]
    async fn sends_only_changes_and_wakes_on_signal() {
        let n = Arc::new(AtomicU64::new(0));
        let (tx, rx) = watch::channel(0u64);
        let m = n.clone();
        let s = changes(None, vec![rx], Duration::from_secs(60), move || {
            let v = m.load(Ordering::SeqCst);
            async move { Some(json!({ "n": v })) }
        });
        tokio::pin!(s);
        let (v0, d0) = s.next().await.unwrap();
        assert_eq!(d0, json!({ "n": 0 }));
        assert_eq!(v0, ver_of(&d0));

        // 有信号但内容没变：不发；内容变了再来信号：发
        tx.send_modify(|v| *v += 1);
        let none = tokio::time::timeout(Duration::from_secs(5), s.next()).await;
        assert!(none.is_err(), "没变不发");
        n.store(1, Ordering::SeqCst);
        tx.send_modify(|v| *v += 1);
        let (_, d1) = tokio::time::timeout(Duration::from_secs(5), s.next()).await.unwrap().unwrap();
        assert_eq!(d1, json!({ "n": 1 }));

        // 没信号的变化靠兜底间隔
        n.store(2, Ordering::SeqCst);
        let (_, d2) = tokio::time::timeout(Duration::from_secs(61), s.next()).await.unwrap().unwrap();
        assert_eq!(d2, json!({ "n": 2 }));
    }

    #[test]
    fn volatile_fields_do_not_change_version() {
        let a = json!({ "account": { "server_time": "1", "x": 1 }, "metrics": { "cpu": 10, "mem": 20 } });
        let b = json!({ "account": { "server_time": "2", "x": 1 }, "metrics": { "cpu": 85, "mem": 90 } });
        assert_eq!(ver_of(&a), ver_of(&b));
        assert_ne!(ver_of(&a), ver_of(&json!({ "account": { "server_time": "1", "x": 2 }, "metrics": { "cpu": 10 } })));
    }

    #[tokio::test(start_paused = true)]
    async fn since_skips_first_snapshot_the_page_has() {
        let n = Arc::new(AtomicU64::new(0));
        let m = n.clone();
        let have = ver_of(&json!({ "n": 0 }));
        let s = changes(Some(have), vec![], Duration::from_secs(10), move || {
            let v = m.load(Ordering::SeqCst);
            async move { Some(json!({ "n": v })) }
        });
        tokio::pin!(s);
        assert!(tokio::time::timeout(Duration::from_secs(25), s.next()).await.is_err(), "页面已有的版本不重发");
        n.store(3, Ordering::SeqCst);
        let (_, d) = tokio::time::timeout(Duration::from_secs(11), s.next()).await.unwrap().unwrap();
        assert_eq!(d, json!({ "n": 3 }));
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;
    use axum::response::IntoResponse;
    use futures_util::StreamExt;

    #[tokio::test(start_paused = true)]
    async fn instance_stream_wire_size_and_legacy_compatibility() {
        let rows: Vec<_> = (0..126).map(|i| json!({"id":i.to_string(),"command":"x".repeat(890),"running":false})).collect();
        let first = json!({"items":rows});
        let mut second = first.clone();
        second["items"][42]["running"] = json!(true);
        let mut sizes = [0, 0];
        for i in 0..22 {
            let delta = i / 11;
            let q = Since { since: None, delta: (delta == 1).then(|| "1".into()), scope: None };
            let mut values = [first.clone(), second.clone()].into_iter();
            let mut body = instances_sse(q, vec![], Duration::from_secs(2), move || std::future::ready(values.next()))
                .into_response().into_body().into_data_stream();
            let initial = body.next().await.unwrap().unwrap();
            assert!(std::str::from_utf8(&initial).unwrap().contains("event: snapshot"));
            let change = body.next().await.unwrap().unwrap();
            sizes[delta] += change.len();
            let wire = std::str::from_utf8(&change).unwrap();
            let payload: Value = serde_json::from_str(wire.lines().find_map(|l| l.strip_prefix("data: ")).unwrap()).unwrap();
            if delta == 1 {
                assert!(wire.contains("event: delta"));
                assert_eq!(payload, json!({"base":ver_of(&first),"ver":ver_of(&second),"items":[second["items"][42]]}));
            } else {
                assert_eq!(payload["data"], second);
            }
        }
        println!("11 SSE streams, one changed row: {} -> {} bytes", sizes[0], sizes[1]);
        assert!(sizes[1] * 100 < sizes[0]);
    }

    #[test]
    fn order_tracks_new_visible_rows_and_removals() {
        let old = json!({"items":[{"id":"a"},{"id":"b"},{"id":"c"}]});
        let new = json!({"items":[{"id":"c"},{"id":"d"},{"id":"a"}]});
        let body = instance_delta("1", &old, "2", &new).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({
            "base":"1","ver":"2","items":[{"id":"d"}],"order":["c","d","a"]
        }));
        assert!(instance_delta("2", &new, "3", &json!({"items":[]})).is_some());
    }

    #[test]
    fn folder_delta_sends_only_changed_workdir() {
        let old = json!({"items":[{"workdir":"/a","count":1},{"workdir":"/b","count":2}],"persistent":true,"unindexed":[]});
        let new = json!({"items":[{"workdir":"/a","count":1},{"workdir":"/b","count":3}],"persistent":true,"unindexed":[]});
        let body = folder_delta("v1", &old, "v2", &new).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({
            "base":"v1","ver":"v2","items":[{"workdir":"/b","count":3}]
        }));
    }

    #[test]
    fn delta_ring_chains_missed_versions() {
        let ring = DeltaRing::default();
        ring.record("v1".into(), "v2".into(), r#"{"base":"v1","ver":"v2","items":[{"id":"a"}]}"#.into());
        ring.record("v2".into(), "v3".into(), r#"{"base":"v2","ver":"v3","items":[{"id":"b"}]}"#.into());
        let chain = ring.chain_from("v1", "v3").unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].0, "v2");
        assert_eq!(chain[1].0, "v3");
        assert!(ring.chain_from("v0", "v3").is_none());
    }
}

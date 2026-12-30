use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Instant;

use serde_json::{json, Value};

const HIGH_RATE_WARN_BYTES_PER_HOUR: u64 = 50 * 1024 * 1024;
const MAX_ROUTES: usize = 128;
const MAX_CONNS: usize = 256;

struct RouteCounters {
    requests: AtomicU64,
    raw_bytes: AtomicU64,
    wire_bytes: AtomicU64,
}

impl RouteCounters {
    fn new() -> Self {
        Self {
            requests: AtomicU64::new(0),
            raw_bytes: AtomicU64::new(0),
            wire_bytes: AtomicU64::new(0),
        }
    }
}

struct ConnCounters {
    started: Instant,
    raw_bytes: AtomicU64,
    wire_bytes: AtomicU64,
    warned: AtomicBool,
}

impl ConnCounters {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            raw_bytes: AtomicU64::new(0),
            wire_bytes: AtomicU64::new(0),
            warned: AtomicBool::new(false),
        }
    }
}

struct TrafficHub {
    started: Instant,
    total_raw: AtomicU64,
    total_wire: AtomicU64,
    routes: RwLock<HashMap<String, Arc<RouteCounters>>>,
    conns: RwLock<HashMap<String, Arc<ConnCounters>>>,
}

fn hub() -> &'static TrafficHub {
    static HUB: OnceLock<TrafficHub> = OnceLock::new();
    HUB.get_or_init(|| TrafficHub {
        started: Instant::now(),
        total_raw: AtomicU64::new(0),
        total_wire: AtomicU64::new(0),
        routes: RwLock::new(HashMap::new()),
        conns: RwLock::new(HashMap::new()),
    })
}

pub fn normalize_route(path: &str) -> String {
    let base = path.split('?').next().unwrap_or(path);
    let mut parts: Vec<&str> = base.split('/').collect();
    if parts.len() >= 4 && parts[1] == "api" && parts[2] == "instances" && parts[3] != "events" && parts[3] != "archived" && parts[3] != "idle" {
        parts[3] = ":id";
    } else if parts.len() >= 3 && parts[1] == "i" {
        parts[2] = ":id";
    }
    parts.join("/")
}

fn route_entry(key: &str) -> Arc<RouteCounters> {
    let h = hub();
    if let Some(e) = h.routes.read().unwrap_or_else(|e| e.into_inner()).get(key) {
        return e.clone();
    }
    let mut map = h.routes.write().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_ROUTES && !map.contains_key(key) {
        return map.entry("_other".into()).or_insert_with(|| Arc::new(RouteCounters::new())).clone();
    }
    map.entry(key.to_string()).or_insert_with(|| Arc::new(RouteCounters::new())).clone()
}

fn conn_entry(conn_id: &str) -> Arc<ConnCounters> {
    let h = hub();
    if let Some(e) = h.conns.read().unwrap_or_else(|e| e.into_inner()).get(conn_id) {
        return e.clone();
    }
    let mut map = h.conns.write().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_CONNS && !map.contains_key(conn_id) {
        if let Some(oldest) = map.iter().min_by_key(|(_, v)| v.started).map(|(k, _)| k.clone()) {
            map.remove(&oldest);
        }
    }
    map.entry(conn_id.to_string()).or_insert_with(|| Arc::new(ConnCounters::new())).clone()
}

pub fn record_request(path: &str) {
    let key = normalize_route(path);
    route_entry(&key).requests.fetch_add(1, Ordering::Relaxed);
}

pub fn record_bytes(conn_id: &str, path: &str, raw_bytes: u64, wire_bytes: u64) {
    if raw_bytes == 0 && wire_bytes == 0 {
        return;
    }
    let h = hub();
    h.total_raw.fetch_add(raw_bytes, Ordering::Relaxed);
    h.total_wire.fetch_add(wire_bytes, Ordering::Relaxed);

    let key = normalize_route(path);
    let r = route_entry(&key);
    r.raw_bytes.fetch_add(raw_bytes, Ordering::Relaxed);
    r.wire_bytes.fetch_add(wire_bytes, Ordering::Relaxed);

    if !conn_id.is_empty() {
        let c = conn_entry(conn_id);
        c.raw_bytes.fetch_add(raw_bytes, Ordering::Relaxed);
        let total = c.wire_bytes.fetch_add(wire_bytes, Ordering::Relaxed) + wire_bytes;
        let elapsed_secs = c.started.elapsed().as_secs().max(60);
        let hourly = total.saturating_mul(3600) / elapsed_secs;
        if total >= HIGH_RATE_WARN_BYTES_PER_HOUR && hourly >= HIGH_RATE_WARN_BYTES_PER_HOUR && !c.warned.swap(true, Ordering::Relaxed) {
            tracing::warn!(conn = conn_id, wire_mb = total / (1024 * 1024), hourly_mb = hourly / (1024 * 1024), route = %key, "单连接流量偏高");
        }
    }
}

pub fn close_conn(conn_id: &str) {
    if conn_id.is_empty() {
        return;
    }
    hub().conns.write().unwrap_or_else(|e| e.into_inner()).remove(conn_id);
}

pub fn snapshot() -> Value {
    let h = hub();
    let total_raw = h.total_raw.load(Ordering::Relaxed);
    let total_wire = h.total_wire.load(Ordering::Relaxed);
    let ratio = if total_wire > 0 {
        ((total_raw as f64 / total_wire as f64) * 100.0).round() / 100.0
    } else {
        1.0
    };

    let mut routes: Vec<Value> = h
        .routes
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(k, v)| {
            let raw = v.raw_bytes.load(Ordering::Relaxed);
            let wire = v.wire_bytes.load(Ordering::Relaxed);
            json!({
                "route": k,
                "requests": v.requests.load(Ordering::Relaxed),
                "raw_bytes": raw,
                "wire_bytes": wire,
            })
        })
        .collect();
    routes.sort_by(|a, b| b["wire_bytes"].as_u64().cmp(&a["wire_bytes"].as_u64()));

    let mut conns: Vec<Value> = h
        .conns
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(k, v)| {
            let secs = v.started.elapsed().as_secs();
            let wire = v.wire_bytes.load(Ordering::Relaxed);
            json!({
                "conn": k,
                "secs": secs,
                "raw_bytes": v.raw_bytes.load(Ordering::Relaxed),
                "wire_bytes": wire,
                "bps": wire / secs.max(1),
            })
        })
        .collect();
    conns.sort_by(|a, b| b["wire_bytes"].as_u64().cmp(&a["wire_bytes"].as_u64()));

    json!({
        "uptime_secs": h.started.elapsed().as_secs(),
        "total_raw_bytes": total_raw,
        "total_wire_bytes": total_wire,
        "compression_ratio": ratio,
        "routes": routes,
        "conns": conns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_instance_and_terminal_paths() {
        assert_eq!(normalize_route("/api/instances/abc123/chat/events?delta=1"), "/api/instances/:id/chat/events");
        assert_eq!(normalize_route("/api/instances/events?delta=1"), "/api/instances/events");
        assert_eq!(normalize_route("/api/history/folders/events?scope=projects"), "/api/history/folders/events");
        assert_eq!(normalize_route("/i/xyz999/ws"), "/i/:id/ws");
    }
}

//! 运维健康面板接口（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §12）：
//!
//! - `GET /api/ops/health`（仅管理员）：一屏 6 盏状态灯（绿/黄/红），汇总 AI 工具版本、模型额度、AI 网络、
//!   飞书长连接、磁盘空间、运行中会话与内存占用，尽量复用缓存与本地状态，避免阻塞。
//! - `POST /api/ops/feishu/reconnect`（仅管理员）：红灯一键重连飞书长连接。

use std::path::Path;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde_json::{json, Value};
use sysinfo::{Disks, System};

use super::App;
use crate::error::LocalError;
use crate::members::{self, Caller, Perm};

type R<T> = Result<T, LocalError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Light {
    Green,
    Yellow,
    Red,
}

impl Light {
    fn worst(self, other: Self) -> Self {
        match (self, other) {
            (Light::Red, _) | (_, Light::Red) => Light::Red,
            (Light::Yellow, _) | (_, Light::Yellow) => Light::Yellow,
            _ => Light::Green,
        }
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/ops/health", get(health))
        .route("/ops/feishu/reconnect", post(feishu_reconnect))
}

/// 运维健康总览：6 盏灯 + 整体状态 + 采样时间
async fn health(State(app): State<App>, caller: Caller) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    Ok(Json(snapshot(&app).await))
}

/// 一键重连飞书长连接（清掉错误状态，后台循环下一拍立即重连）
async fn feishu_reconnect(State(app): State<App>, caller: Caller) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    app.notify.reset();
    Ok(Json(feishu_light(&app)))
}

pub async fn snapshot(app: &App) -> Value {
    let (agents_v, instances) = tokio::join!(
        crate::agent_update::view(&app.store, &app.instances, &app.chat),
        app.instances.list(),
    );
    let home = app.paths.home.clone();
    let disk_raw = tokio::task::spawn_blocking(move || read_disk(&home)).await.ok().flatten();

    let (al, agents) = eval_agents(&agents_v);
    let (ql, quota) = eval_quota(app);
    let (nl, network) = eval_network(crate::ai_net_check::last_report().as_ref());
    let (fl, feishu) = eval_feishu(app);
    let (dl, disk) = eval_disk(disk_raw.as_ref());
    let inst_list = instances.unwrap_or_default();
    let (sl, sessions) = eval_sessions(app, &inst_list);

    let overall = [al, ql, nl, fl, dl, sl].into_iter().fold(Light::Green, Light::worst);
    json!({
        "checked_at": crate::util::system_ms(),
        "overall": overall,
        "agents": agents,
        "quota": quota,
        "network": network,
        "feishu": feishu,
        "disk": disk,
        "sessions": sessions,
    })
}

fn eval_agents(view: &Value) -> (Light, Value) {
    let items = view["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut installed = 0usize;
    let mut updates = 0usize;
    let mut broken = 0usize;
    let mut list = Vec::with_capacity(items.len());
    for item in items {
        let tool = item["tool"].as_str().unwrap_or("");
        let inst = &item["installed"];
        let is_inst = !inst.is_null();
        let is_broken = inst["broken"].as_bool().unwrap_or(false);
        let version = inst["version"].as_str();
        let latest = item["latest"].as_str();
        let has_update = item["update_available"].as_bool().unwrap_or(false);
        if is_inst {
            installed += 1;
        }
        if is_broken {
            broken += 1;
        }
        if has_update {
            updates += 1;
        }
        list.push(json!({
            "tool": tool,
            "installed": is_inst,
            "version": version,
            "latest": latest,
            "update_available": has_update,
            "broken": is_broken,
        }));
    }
    let light = if installed == 0 || broken > 0 {
        Light::Red
    } else if updates > 0 {
        Light::Yellow
    } else {
        Light::Green
    };
    (
        light,
        json!({
            "status": light,
            "installed": installed,
            "updates": updates,
            "broken": broken,
            "checked_at": view["checked_at"],
            "items": list,
        }),
    )
}

fn eval_quota(app: &App) -> (Light, Value) {
    let claude = crate::claude_profiles::list(&app.store);
    let codex = crate::codex_profiles::list(&app.store);
    let agy = crate::agy_profiles::list(&app.store);

    let mut api_profiles = 0usize;
    let mut missing_keys = 0usize;
    let mut max_used: Option<f64> = None;
    let mut providers: Vec<Value> = Vec::new();

    for p in &claude {
        if p.kind == crate::claude_profiles::Kind::Api {
            api_profiles += 1;
            let key_path = crate::claude_profiles::key_path(&app.paths.home, &p.id);
            let key = std::fs::read_to_string(&key_path).unwrap_or_default();
            let has_key = !key.trim().is_empty();
            if !has_key {
                missing_keys += 1;
            }
            if let Some(url) = p.base_url.as_deref() {
                if has_key && crate::provider_quota::supported(url) {
                    if let Some(limits) = crate::provider_quota::cached(url, key.trim()) {
                        let u5 = limits["five_hour"]["used"].as_f64();
                        let u7 = limits["seven_day"]["used"].as_f64();
                        for u in [u5, u7].into_iter().flatten() {
                            max_used = Some(max_used.map_or(u, |m| m.max(u)));
                        }
                        providers.push(json!({ "agent": "claude", "name": p.name, "provider": limits["provider"], "five_hour": u5, "seven_day": u7 }));
                    }
                }
            }
        }
    }
    for p in &codex {
        if p.is_api() {
            api_profiles += 1;
            let key_path = crate::codex_profiles::key_path(&app.paths.home, &p.id);
            let key = std::fs::read_to_string(&key_path).unwrap_or_default();
            if key.trim().is_empty() {
                missing_keys += 1;
            }
        }
    }

    let total = claude.len() + codex.len() + agy.len();
    let light = classify_quota(total, missing_keys, max_used);
    (
        light,
        json!({
            "status": light,
            "profiles": { "claude": claude.len(), "codex": codex.len(), "agy": agy.len(), "api": api_profiles },
            "missing_keys": missing_keys,
            "max_used_pct": max_used,
            "providers": providers,
        }),
    )
}

fn classify_quota(total_profiles: usize, missing_keys: usize, max_used_pct: Option<f64>) -> Light {
    if total_profiles == 0 || missing_keys > 0 || max_used_pct.is_some_and(|u| u >= 95.0) {
        Light::Red
    } else if max_used_pct.is_some_and(|u| u >= 80.0) {
        Light::Yellow
    } else {
        Light::Green
    }
}

fn eval_network(report: Option<&crate::ai_net_check::CheckReport>) -> (Light, Value) {
    let Some(r) = report else {
        return (
            Light::Yellow,
            json!({
                "status": Light::Yellow,
                "checked": false,
                "ok": 0,
                "blocked": 0,
                "total": 0,
            }),
        );
    };
    let total = r.items.len();
    let ok = r.items.iter().filter(|i| i.status == "ok").count();
    let inconclusive = r.items.iter().filter(|i| i.is_inconclusive()).count();
    let blocked = total - ok - inconclusive;
    let light = if total == 0 {
        Light::Yellow
    } else if blocked == total {
        Light::Red
    } else if blocked > 0 || inconclusive > 0 {
        Light::Yellow
    } else {
        Light::Green
    };
    (
        light,
        json!({
            "status": light,
            "checked": true,
            "checked_at": r.checked_at,
            "ok": ok,
            "blocked": blocked,
            "inconclusive": inconclusive,
            "total": total,
        }),
    )
}

fn feishu_light(app: &App) -> Value {
    eval_feishu(app).1
}

fn eval_feishu(app: &App) -> (Light, Value) {
    let f = crate::notify::load_feishu(&app.store);
    let st = app.notify.status();
    let groups_bound = app.members.bound_groups().len();
    let configured = f.is_some();
    let bound = f.as_ref().is_some_and(|x| x.open_id.is_some());
    let (light, state) = classify_feishu(configured, st.connected, st.error.is_some());
    (
        light,
        json!({
            "status": light,
            "state": state,
            "configured": configured,
            "bound": bound,
            "connected": st.connected,
            "error": st.error,
            "sent_at": st.sent_at,
            "groups_bound": groups_bound,
        }),
    )
}

fn classify_feishu(configured: bool, connected: bool, has_error: bool) -> (Light, &'static str) {
    if !configured {
        (Light::Yellow, "unconfigured")
    } else if !connected {
        (Light::Red, "disconnected")
    } else if has_error {
        (Light::Yellow, "degraded")
    } else {
        (Light::Green, "connected")
    }
}

#[derive(Debug, Clone)]
struct DiskSample {
    mount: String,
    total: u64,
    available: u64,
}

fn read_disk(home: &Path) -> Option<DiskSample> {
    let canonical = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let disks = Disks::new_with_refreshed_list();
    let mut best: Option<(usize, DiskSample)> = None;
    let mut fallback: Option<DiskSample> = None;
    for d in disks.list() {
        let total = d.total_space();
        if total == 0 {
            continue;
        }
        let mount = d.mount_point();
        let sample = DiskSample { mount: mount.display().to_string(), total, available: d.available_space() };
        if !d.is_removable() && fallback.is_none() {
            fallback = Some(sample.clone());
        }
        if canonical.starts_with(mount) {
            let depth = mount.as_os_str().len();
            if best.as_ref().is_none_or(|(b, _)| depth > *b) {
                best = Some((depth, sample));
            }
        }
    }
    best.map(|(_, s)| s).or(fallback)
}

fn eval_disk(sample: Option<&DiskSample>) -> (Light, Value) {
    let Some(d) = sample else {
        return (
            Light::Yellow,
            json!({ "status": Light::Yellow, "mount": null, "free_gb": null, "used_pct": null, "total_bytes": 0, "available_bytes": 0 }),
        );
    };
    let free_gb = (d.available as f64 / (1024.0 * 1024.0 * 1024.0) * 10.0).round() / 10.0;
    let used = d.total.saturating_sub(d.available);
    let used_pct = if d.total > 0 { ((used as f64 / d.total as f64) * 1000.0).round() / 10.0 } else { 0.0 };
    let light = classify_disk(free_gb, used_pct);
    (
        light,
        json!({
            "status": light,
            "mount": d.mount,
            "free_gb": free_gb,
            "used_pct": used_pct,
            "total_bytes": d.total,
            "available_bytes": d.available,
        }),
    )
}

fn classify_disk(free_gb: f64, used_pct: f64) -> Light {
    if used_pct >= 90.0 || free_gb < 2.0 {
        Light::Red
    } else if used_pct >= 80.0 || free_gb < 10.0 {
        Light::Yellow
    } else {
        Light::Green
    }
}

fn eval_sessions(app: &App, instances: &[crate::instances::View]) -> (Light, Value) {
    let total = instances.len();
    let running = instances.iter().filter(|v| v.running).count();
    let waiting = instances
        .iter()
        .filter(|v| v.running && app.chat.brief(&v.row.id).is_some_and(|b| b["board"] == "attn"))
        .count();

    let (mem_used, mem_total) = app
        .metrics
        .brief()
        .and_then(|b| Some((b["mem_used"].as_u64()?, b["mem_total"].as_u64()?)))
        .filter(|(_, tot)| *tot > 0)
        .unwrap_or_else(|| {
            let mut sys = System::new();
            sys.refresh_memory();
            (sys.used_memory(), sys.total_memory())
        });
    let mem_pct = if mem_total > 0 { ((mem_used as f64 / mem_total as f64) * 1000.0).round() / 10.0 } else { 0.0 };
    let light = classify_sessions(running, waiting, mem_pct);
    (
        light,
        json!({
            "status": light,
            "total": total,
            "running": running,
            "waiting": waiting,
            "mem_used": mem_used,
            "mem_total": mem_total,
            "mem_pct": mem_pct,
        }),
    )
}

fn classify_sessions(running: usize, waiting: usize, mem_pct: f64) -> Light {
    if mem_pct >= 92.0 || running >= 20 {
        Light::Red
    } else if waiting > 0 || mem_pct >= 80.0 || running >= 10 {
        Light::Yellow
    } else {
        Light::Green
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_net_check::{CheckReport, ProbeResult};
    use crate::members::{Member, Role, Source, OWNER};

    fn who(id: &str, role: Role) -> Caller {
        Caller::internal(
            Member { id: id.into(), open_id: None, name: id.into(), avatar: String::new(), role, source: Source::Invite, joined_at: 0, groups: vec![] },
            false,
        )
    }

    #[test]
    fn classifiers_cover_green_yellow_red() {
        assert_eq!(classify_quota(1, 0, Some(40.0)), Light::Green);
        assert_eq!(classify_quota(1, 0, Some(85.0)), Light::Yellow);
        assert_eq!(classify_quota(1, 0, Some(96.0)), Light::Red);
        assert_eq!(classify_quota(1, 1, None), Light::Red);
        assert_eq!(classify_quota(0, 0, None), Light::Red);

        assert_eq!(classify_feishu(false, false, false), (Light::Yellow, "unconfigured"));
        assert_eq!(classify_feishu(true, false, false), (Light::Red, "disconnected"));
        assert_eq!(classify_feishu(true, true, true), (Light::Yellow, "degraded"));
        assert_eq!(classify_feishu(true, true, false), (Light::Green, "connected"));

        assert_eq!(classify_disk(50.0, 40.0), Light::Green);
        assert_eq!(classify_disk(8.0, 70.0), Light::Yellow);
        assert_eq!(classify_disk(20.0, 82.0), Light::Yellow);
        assert_eq!(classify_disk(1.5, 50.0), Light::Red);
        assert_eq!(classify_disk(20.0, 92.0), Light::Red);

        assert_eq!(classify_sessions(2, 0, 50.0), Light::Green);
        assert_eq!(classify_sessions(2, 1, 50.0), Light::Yellow);
        assert_eq!(classify_sessions(12, 0, 50.0), Light::Yellow);
        assert_eq!(classify_sessions(2, 0, 95.0), Light::Red);
        assert_eq!(classify_sessions(20, 0, 40.0), Light::Red);
    }

    #[test]
    fn eval_network_and_agents_lights() {
        assert_eq!(eval_network(None).0, Light::Yellow);
        let probe = |status: &'static str| ProbeResult {
            provider: "claude", domain: "api.anthropic.com", url: "https://api.anthropic.com",
            status, http_status: Some(401), latency_ms: 50, cf_ray: None, cf_colo: None, reason: None,
        };
        assert_eq!(eval_network(Some(&CheckReport { checked_at: 1, items: vec![probe("ok")] })).0, Light::Green);
        assert_eq!(eval_network(Some(&CheckReport { checked_at: 1, items: vec![probe("ok"), probe("blocked_cf")] })).0, Light::Yellow);
        assert_eq!(eval_network(Some(&CheckReport { checked_at: 1, items: vec![probe("unreachable")] })).0, Light::Red);

        let (light, info) = eval_network(Some(&CheckReport { checked_at: 1, items: vec![probe("unknown"), probe("challenge")] }));
        assert_eq!(light, Light::Yellow);
        assert_eq!(info["blocked"], 0);
        assert_eq!(info["inconclusive"], 2);

        assert_eq!(eval_agents(&json!({ "items": [{ "tool": "claude", "installed": null }] })).0, Light::Red);
        assert_eq!(eval_agents(&json!({ "items": [{ "tool": "claude", "installed": { "version": "1.0.0", "broken": true } }] })).0, Light::Red);
        assert_eq!(eval_agents(&json!({ "items": [{ "tool": "claude", "installed": { "version": "1.0.0" }, "latest": "1.1.0", "update_available": true }] })).0, Light::Yellow);
        assert_eq!(eval_agents(&json!({ "items": [{ "tool": "claude", "installed": { "version": "1.1.0" }, "latest": "1.1.0", "update_available": false }] })).0, Light::Green);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn health_endpoint_requires_admin_and_returns_six_lights() {
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[11u8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "dev-ops", key);

        let member = who("ou_mem", Role::Member);
        let viewer = who("ou_view", Role::Viewer);
        let admin = who(OWNER, Role::Admin);

        assert_eq!(health(State(app.clone()), member).await.unwrap_err().code, "ROLE_FORBIDDEN");
        assert_eq!(health(State(app.clone()), viewer).await.unwrap_err().code, "ROLE_FORBIDDEN");

        crate::ai_net_check::set_last_report_for_test(None);
        let Json(v) = health(State(app.clone()), admin.clone()).await.unwrap();
        for k in ["agents", "quota", "network", "feishu", "disk", "sessions"] {
            let st = v[k]["status"].as_str().expect(k);
            assert!(matches!(st, "green" | "yellow" | "red"), "{k}: {st}");
        }
        assert_eq!(v["feishu"]["state"], "unconfigured");
        assert_eq!(v["network"]["checked"], false);

        // 重连飞书接口也要管理员
        assert_eq!(feishu_reconnect(State(app.clone()), who("ou_mem", Role::Member)).await.unwrap_err().code, "ROLE_FORBIDDEN");
        assert!(feishu_reconnect(State(app), admin).await.is_ok());
    }
}

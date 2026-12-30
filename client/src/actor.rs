//! 操作者身份与单写者接管锁（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md 下半篇 §4）。
//!
//! 本机回环与个人独享远程通道恒为 `Actor::Owner`（零学习成本、不打扰单机个人体验）；
//! 组织共享云机（`access_mode == Shared`）通过平台签发的 `X-LL-Actor-Cap` 或 `SessionCap(Kind::OrgHost)`
//! 识别当前操作者身份与团队角色，并用极简内存单写者锁保证多人同屏时“发起人可写、围观者只读、点接手原子切主”。

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use axum::extract::{FromRequestParts, Path, Request, State};
use axum::http::{request::Parts, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use looklook_protocol::org::{verify_actor_cap, TeamRole, ACTOR_CAP_HEADER};
use looklook_protocol::TEAM_HEADER;
use serde_json::{json, Value};

use crate::error::LocalError;
use crate::gateway::{Access, App};

/// 单机主人标识（与旧版 `members::OWNER` 保持字面一致，兼容已有会话记录）。
pub const OWNER: &str = "owner";

/// 本机 32 字节 HMAC 密钥（用于派生每会话 MCP 令牌与个人助理令牌，沿用旧键无缝兼容）。
pub fn local_secret(store: &crate::store::Store) -> [u8; 32] {
    const KEY: &str = "member_secret";
    if let Some(hex) = store.get::<String>(KEY).ok().flatten() {
        if let Ok(raw) = data_encoding::HEXLOWER.decode(hex.as_bytes()) {
            if let Ok(arr) = <[u8; 32]>::try_from(raw) {
                return arr;
            }
        }
    }
    let arr = crate::util::random_bytes::<32>();
    let _ = store.set(KEY, &data_encoding::HEXLOWER.encode(&arr));
    arr
}

/// 本机作用域 HMAC-SHA256 签名（32 位 hex 短签，用于本机会话令牌校验）。
pub fn hmac_tag(secret: &[u8; 32], scope: &str, data: &str) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("hmac key");
    mac.update(scope.as_bytes());
    mac.update(b"\0");
    mac.update(data.as_bytes());
    let out = mac.finalize().into_bytes();
    data_encoding::HEXLOWER.encode(&out[..16])
}

/// 路径规范化键（项目过滤、技能匹配用）。
pub fn project_key(path: &str) -> String {
    let s = path.trim().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    if cfg!(windows) { trimmed.to_ascii_lowercase() } else { trimmed.to_string() }
}

/// 经 `SessionCap(Kind::OrgHost)` 或 `RtcGrant`/`DirectGrant` 带入的共享云机组织成员上下文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgSessionCtx {
    pub user_id: String,
    pub org_id: String,
    pub team_roles: BTreeMap<String, String>,
}

/// 当前请求的操作者身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// 本机主人或个人独享远程通道。
    Owner,
    /// 组织共享云机上的已鉴权团队成员。
    SharedMember {
        user_id: String,
        org_id: String,
        team_id: String,
        role: TeamRole,
    },
}

/// 客户端执行节点上的最小权限集（业务协作权限统一在云端 `OrgAuth` 判）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Perm {
    /// 查看会话输出、文件、状态
    ReadSession,
    /// 向会话发送输入、启动或停止本组任务
    WriteSession,
    /// 执行系统级或设备级管理操作（修改设备设置、共享电脑、插件、SSH 导出等）
    Manage,
}

impl Actor {
    pub fn is_owner(&self) -> bool {
        matches!(self, Actor::Owner)
    }

    pub fn user_id(&self) -> &str {
        match self {
            Actor::Owner => "owner",
            Actor::SharedMember { user_id, .. } => user_id,
        }
    }

    pub fn org_id(&self) -> Option<&str> {
        match self {
            Actor::Owner => None,
            Actor::SharedMember { org_id, .. } => Some(org_id),
        }
    }

    pub fn team_id(&self) -> Option<&str> {
        match self {
            Actor::Owner => None,
            Actor::SharedMember { team_id, .. } => Some(team_id),
        }
    }

    pub fn role_str(&self) -> &'static str {
        match self {
            Actor::Owner => "owner",
            Actor::SharedMember { role, .. } => role.as_str(),
        }
    }

    pub fn can(&self, perm: Perm) -> bool {
        match (self, perm) {
            (Actor::Owner, _) => true,
            (Actor::SharedMember { .. }, Perm::ReadSession) => true,
            (Actor::SharedMember { role, .. }, Perm::WriteSession) => *role >= TeamRole::Member,
            (Actor::SharedMember { role, .. }, Perm::Manage) => *role >= TeamRole::Admin,
        }
    }

    pub fn require(&self, perm: Perm) -> Result<(), LocalError> {
        if self.can(perm) {
            Ok(())
        } else {
            let mut e = LocalError::new("FORBIDDEN");
            e.status = StatusCode::FORBIDDEN;
            Err(e)
        }
    }
}

/// 从请求头和连接入口解析当前操作者：
/// 1. 带 `X-LL-Actor-Cap` 时优先用平台公钥验签（绑定设备、组织与有效期）；
/// 2. 本机回环与个人独享远程通道恒为 `Actor::Owner`；
/// 3. 共享云机 `OrgHost` 通道从签名会话上下文与 `X-LL-Team-Id` 推导当前团队角色。
pub fn resolve(app: &App, headers: &HeaderMap, access: &Access) -> Result<Actor, LocalError> {
    if let Some(raw) = headers.get(ACTOR_CAP_HEADER).and_then(|v| v.to_str().ok()).filter(|s| !s.is_empty()) {
        let session = app.account.session().ok_or_else(|| unauthorized("NOT_LOGGED_IN"))?;
        let platform = app.account.platform();
        let now = app.account.clock.now_ms();
        let cap = verify_actor_cap(
            raw,
            |kid| platform.key(kid),
            &session.device_id,
            session.org_id.as_deref(),
            now,
        )
        .map_err(|_| unauthorized("ACTOR_CAP_INVALID"))?;
        return Ok(Actor::SharedMember {
            user_id: cap.user_id,
            org_id: cap.org_id,
            team_id: cap.team_id,
            role: cap.role,
        });
    }
    let org_ctx = match access {
        Access::Local => return Ok(Actor::Owner),
        Access::Remote { org_ctx, .. } | Access::Rtc { org_ctx, .. } => org_ctx.as_ref(),
    };
    let Some(ctx) = org_ctx else {
        return Ok(Actor::Owner);
    };
    let req_team = headers.get(TEAM_HEADER).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty());
    let (team_id, role) = match req_team {
        Some(t) => (t.to_string(), ctx.team_roles.get(t).and_then(|r| TeamRole::parse(r)).unwrap_or(TeamRole::Viewer)),
        None => ctx
            .team_roles
            .iter()
            .next()
            .map(|(t, r)| (t.clone(), TeamRole::parse(r).unwrap_or(TeamRole::Viewer)))
            .unwrap_or_else(|| (String::new(), TeamRole::Viewer)),
    };
    Ok(Actor::SharedMember {
        user_id: ctx.user_id.clone(),
        org_id: ctx.org_id.clone(),
        team_id,
        role,
    })
}

fn unauthorized(code: &'static str) -> LocalError {
    let mut e = LocalError::new(code);
    e.status = StatusCode::UNAUTHORIZED;
    e
}

impl FromRequestParts<App> for Actor {
    type Rejection = LocalError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let access = parts.extensions.get::<Access>().cloned().unwrap_or(Access::Local);
        resolve(app, &parts.headers, &access)
    }
}

/// 共享云机内存单写者接管锁：同一会话同一时刻只有一个写者（默认发起人），围观者只读，支持原子切主。
#[derive(Default)]
pub struct SessionControllers(Mutex<HashMap<String, String>>);

impl SessionControllers {
    /// 会话启动时登记默认控制者（已有控制者则不覆盖）。
    pub fn register(&self, session_id: &str, user_id: &str) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(session_id.to_string()).or_insert_with(|| user_id.to_string());
    }

    pub fn controller(&self, session_id: &str) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(session_id).cloned()
    }

    /// 校验当前操作者是否对该会话拥有写权：主人恒可写；共享云机成员需 `role >= Member` 且持有写锁（或尚未锁主）。
    pub fn can_write(&self, session_id: &str, actor: &Actor) -> bool {
        if actor.is_owner() {
            return true;
        }
        if !actor.can(Perm::WriteSession) {
            return false;
        }
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(session_id) {
            None => true,
            Some(holder) => holder == actor.user_id(),
        }
    }

    pub fn require_write(&self, session_id: &str, actor: &Actor) -> Result<(), LocalError> {
        if self.can_write(session_id, actor) {
            Ok(())
        } else {
            let mut e = LocalError::new("SESSION_READ_ONLY");
            e.status = StatusCode::FORBIDDEN;
            Err(e)
        }
    }

    /// 原子接管会话写权：需要 `WriteSession` 权限，返回原写者 id（如有）。
    pub fn takeover(&self, session_id: &str, actor: &Actor) -> Result<Option<String>, LocalError> {
        actor.require(Perm::WriteSession)?;
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Ok(map.insert(session_id.to_string(), actor.user_id().to_string()))
    }

    /// 会话关闭或销毁时释放记录。
    pub fn release(&self, session_id: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
    }
}

/// `GET /api/me`：返回当前操作者身份与角色（单机返回 solo owner，共享云机返回当前 `Actor`）。
pub async fn me(State(app): State<App>, actor: Actor) -> Json<Value> {
    let session = app.account.session();
    match &actor {
        Actor::Owner => Json(json!({
            "solo": true,
            "mode": "owner",
            "user_id": session.as_ref().map(|s| s.user.id.as_str()).unwrap_or("owner"),
            "username": session.as_ref().map(|s| s.user.username.as_str()).unwrap_or("owner"),
            "org_id": session.as_ref().and_then(|s| s.org_id.as_deref()),
            "team_id": Value::Null,
            "role": "owner",
            "can_write": true,
            "can_admin": true,
        })),
        Actor::SharedMember { user_id, org_id, team_id, role } => Json(json!({
            "solo": false,
            "mode": "shared_member",
            "user_id": user_id,
            "org_id": org_id,
            "team_id": team_id,
            "role": role.as_str(),
            "can_write": actor.can(Perm::WriteSession),
            "can_admin": actor.can(Perm::Manage),
        })),
    }
}

/// `GET /api/instances/{id}/controller`：查询会话当前写权持有人与自己是否可写。
pub async fn get_controller(State(app): State<App>, actor: Actor, Path(id): Path<String>) -> Json<Value> {
    let controller = app.controllers.controller(&id);
    Json(json!({
        "session_id": id,
        "controller_user_id": controller,
        "can_write": app.controllers.can_write(&id, &actor),
        "me": actor.user_id(),
    }))
}

/// `POST /api/instances/{id}/takeover`：共享云机成员原子接管会话写权（围观 → 我来接手）。
pub async fn takeover_session(State(app): State<App>, actor: Actor, Path(id): Path<String>) -> Result<Json<Value>, LocalError> {
    let prev = app.controllers.takeover(&id, &actor)?;
    Ok(Json(json!({
        "ok": true,
        "session_id": id,
        "controller_user_id": actor.user_id(),
        "previous_controller_user_id": prev,
        "can_write": true,
    })))
}

/// 挂载到 `/api` 下的操作者身份与单写者接管路由。
pub fn routes() -> Router<App> {
    Router::new()
        .route("/me", get(me))
        .route("/instances/{id}/controller", get(get_controller))
        .route("/instances/{id}/takeover", post(takeover_session))
}

/// 统一身份与权限闸口（替代旧版 `members_api::member_gate`）：
/// - 硬拦截 `shared_pcs`（`x-` 共享电脑）访客访问 `/api/cloud/*` 与 `/api/platform/*`；
/// - 本机回环与个人独享远程通道恒为 `Actor::Owner`，零打扰直接放行；
/// - 共享云机成员按 `Perm` 矩阵校验（`Viewer` 只读、`Member` 可写会话、`Admin` 可管设备，个人私密接口仅限 Owner）。
pub async fn actor_gate(State(app): State<App>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if path.starts_with(crate::sdk_bridge::BRIDGE_PREFIX) {
        return next.run(req).await;
    }
    if path == "/api/cloud" || path.starts_with("/api/cloud/") || path == "/api/platform" || path.starts_with("/api/platform/") {
        if let Some(resp) = crate::cloud_space::reject_if_shared_pc(req.headers()) {
            return resp;
        }
    }
    let access = req.extensions().get::<Access>().cloned().unwrap_or(Access::Local);
    let actor = match resolve(&app, req.headers(), &access) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    req.extensions_mut().insert(actor.clone());
    if actor.is_owner() {
        return next.run(req).await;
    }
    // 共享云机成员禁止访问节点主人的个人账户/平台/共享电脑/SSH 导入/个人同步接口
    const OWNER_ONLY: &[&str] = &["/api/account", "/api/platform", "/api/shared-pcs", "/api/ssh/transfer", "/api/sync"];
    if OWNER_ONLY.iter().any(|p| path == *p || path.starts_with(&format!("{p}/"))) {
        let mut e = LocalError::new("FORBIDDEN");
        e.status = StatusCode::FORBIDDEN;
        return e.into_response();
    }
    let is_write = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if is_write {
        // `/api/cloud/*`（除本节点 dispatch）透传到服务端由 OrgAuth 鉴权；其余写操作按节点权限拦截
        if path.starts_with("/api/cloud/") && path != "/api/cloud/dispatch" {
            return next.run(req).await;
        }
        const MANAGE_ONLY: &[&str] = &[
            "/api/settings",
            "/api/access",
            "/api/direct",
            "/api/plugins",
            "/api/ssh",
            "/api/notify",
            "/api/desktop",
            "/api/update",
            "/api/restart",
            "/api/shutdown",
            "/api/agent-update",
            "/api/resource",
            "/api/ops",
            "/api/bridge",
        ];
        let perm = if MANAGE_ONLY.iter().any(|p| path == *p || path.starts_with(&format!("{p}/"))) {
            Perm::Manage
        } else {
            Perm::WriteSession
        };
        if let Err(e) = actor.require(perm) {
            return e.into_response();
        }
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_writer_takeover_flow() {
        let locks = SessionControllers::default();
        let alice = Actor::SharedMember { user_id: "u_alice".into(), org_id: "o1".into(), team_id: "t1".into(), role: TeamRole::Member };
        let bob = Actor::SharedMember { user_id: "u_bob".into(), org_id: "o1".into(), team_id: "t1".into(), role: TeamRole::Member };
        let viewer = Actor::SharedMember { user_id: "u_view".into(), org_id: "o1".into(), team_id: "t1".into(), role: TeamRole::Viewer };

        locks.register("s1", "u_alice");
        assert!(locks.can_write("s1", &alice));
        assert!(!locks.can_write("s1", &bob), "围观者默认只读");
        assert!(!locks.can_write("s1", &viewer));
        assert!(locks.can_write("s1", &Actor::Owner), "本机主人始终可写");

        // 围观者（Viewer）不能接管
        assert!(locks.takeover("s1", &viewer).is_err());
        // 成员 Bob 原子接管
        let prev = locks.takeover("s1", &bob).unwrap();
        assert_eq!(prev.as_deref(), Some("u_alice"));
        assert!(!locks.can_write("s1", &alice));
        assert!(locks.can_write("s1", &bob));

        locks.release("s1");
        assert_eq!(locks.controller("s1"), None);
    }

    #[test]
    fn perm_matrix() {
        let viewer = Actor::SharedMember { user_id: "u1".into(), org_id: "o1".into(), team_id: "t1".into(), role: TeamRole::Viewer };
        let member = Actor::SharedMember { user_id: "u2".into(), org_id: "o1".into(), team_id: "t1".into(), role: TeamRole::Member };
        let admin = Actor::SharedMember { user_id: "u3".into(), org_id: "o1".into(), team_id: "t1".into(), role: TeamRole::Admin };

        assert!(viewer.can(Perm::ReadSession) && !viewer.can(Perm::WriteSession) && !viewer.can(Perm::Manage));
        assert!(member.can(Perm::ReadSession) && member.can(Perm::WriteSession) && !member.can(Perm::Manage));
        assert!(admin.can(Perm::ReadSession) && admin.can(Perm::WriteSession) && admin.can(Perm::Manage));
        assert!(Actor::Owner.can(Perm::Manage));
    }

    #[tokio::test]
    async fn actor_gate_blocks_shared_pc_and_enforces_shared_member_perms() {
        use axum::body::Body;
        use tower::ServiceExt;

        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[13u8; 32]);
        let app = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "dev-gate", key);

        let call = |method: Method, uri: &str, access: Access, headers: &[(&str, &str)]| {
            let r = crate::gateway::router(app.clone());
            let mut b = Request::builder().method(method).uri(uri);
            for (k, v) in headers {
                b = b.header(*k, *v);
            }
            let mut req = b.body(Body::empty()).unwrap();
            req.extensions_mut().insert(access);
            async move { r.oneshot(req).await.unwrap().status() }
        };

        // 1) shared_pcs 访客访问 /api/cloud/* 与 /api/platform/* 必须 403 硬拦截
        assert_eq!(
            call(Method::GET, "/api/cloud/orgs", Access::Local, &[(crate::shared_pcs::SHARED_HEADER, "x-peer1")]).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::GET, "/api/platform/me", Access::Local, &[(looklook_protocol::DEVICE_HEADER, "x-peer1")]).await,
            StatusCode::FORBIDDEN
        );

        // 2) 共享云机 Viewer 只能读，不能写；任何 SharedMember 都不能访问 /api/account 或 /api/platform
        let mut roles = BTreeMap::new();
        roles.insert("tm_1".into(), "viewer".into());
        let viewer_access = Access::Remote {
            host: "org--acme.looklook.test".into(),
            proto: "https".into(),
            org_ctx: Some(OrgSessionCtx { user_id: "u_v".into(), org_id: "org_1".into(), team_roles: roles }),
        };
        assert_eq!(call(Method::GET, "/api/me", viewer_access.clone(), &[]).await, StatusCode::OK);
        assert_eq!(call(Method::POST, "/api/instances/s1/takeover", viewer_access.clone(), &[(crate::gateway::CLIENT_HEADER, "1")]).await, StatusCode::FORBIDDEN);
        assert_eq!(call(Method::GET, "/api/platform/me", viewer_access.clone(), &[]).await, StatusCode::FORBIDDEN);

        // 3) 共享云机 Member 可以接管会话，但不能修改设备级 /api/settings
        let mut mroles = BTreeMap::new();
        mroles.insert("tm_1".into(), "member".into());
        let member_access = Access::Remote {
            host: "org--acme.looklook.test".into(),
            proto: "https".into(),
            org_ctx: Some(OrgSessionCtx { user_id: "u_m".into(), org_id: "org_1".into(), team_roles: mroles }),
        };
        assert_eq!(call(Method::POST, "/api/instances/s1/takeover", member_access.clone(), &[(crate::gateway::CLIENT_HEADER, "1")]).await, StatusCode::OK);
        assert_eq!(call(Method::PUT, "/api/settings", member_access, &[(crate::gateway::CLIENT_HEADER, "1")]).await, StatusCode::FORBIDDEN);
    }
}

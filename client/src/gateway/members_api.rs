//! 成员的网关部分（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §3、§4）：
//!
//! - [`member_gate`]：每个请求先解析出“是谁”（[`Caller`]，放进 extensions），再按 [`route_perms`] 的表放行。
//!   管理员什么都能做；只有一个成员时唯一的成员就是主人（管理员），所以单人时和以前完全一样。
//!   解析顺序：有效的 `ll_member` Cookie → 那个成员；这台机器自己、看看账户的远程入口（专属地址、WebRTC）→ 主人；
//!   平台转来的成员请求（`Access::Remote { member: true }`，没有看看账户会话）只认 Cookie，单人时也不当主人；
//!   只有一个成员时局域网 / 白名单 / 公网直连 → 主人（和以前一样）；否则要先用飞书登录。
//! - 接口：`/api/me`、`/api/members…`、会话接管和“仅自己可见”。
//! - 飞书登录：`/__looklook/feishu/login`（在飞书里免登，否则跳飞书授权）、`/callback`、`/silent`、`/logout`。
//!   这几个地址不要访问码（登录本身就是认人），带着有效 `ll_member` 的请求也不用再输访问码（见 `local_guard`）。

use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::access::Peer;
use super::{cookie, cookie_name, own_cookies, Access, App};
use crate::error::LocalError;
use crate::members::{self, Caller, Member, Perm, Role, Via};

type R<T> = Result<T, LocalError>;

/// 飞书登录相关地址的前缀（不要访问码、不要先登录）
pub const FEISHU_PREFIX: &str = "/__looklook/feishu/";
/// 授权 state 绑定到浏览器的 Cookie
const STATE_COOKIE: &str = "ll_fs_state";
/// 授权 state 多久过期（秒）
const STATE_TTL: i64 = 600;

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = LocalError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Caller>().cloned().ok_or_else(|| LocalError::new("MEMBER_LOGIN_REQUIRED"))
    }
}

// ---------------- 解析成员 + 放行表 ----------------

/// 这个请求是谁（解析不出来时 None：多人时局域网 / 公网进来又没登录）
pub fn resolve(app: &App, headers: &HeaderMap, access: &Access, peer: Option<Peer>) -> Option<Caller> {
    let salt = app.access().cookie_value();
    if let Some(m) = own_cookies(headers, members::COOKIE).find_map(|v| app.members.check_cookie(v, &salt)) {
        return Some(Caller { member: m, solo: app.members.is_solo(), via: Via::Cookie });
    }
    let machine = match access {
        Access::Local => peer.is_none_or(|p| p == Peer::Local),
        // 成员经平台转来的请求：平台没验过看看账户，只能按上面的 Cookie 认人
        Access::Remote { member: true, .. } => return None,
        // 专属地址、WebRTC 都要先过看看账户（平台签的凭证），就是机器主人
        Access::Remote { .. } | Access::Rtc { .. } => true,
    };
    if machine {
        return Some(Caller { member: app.members.owner(), solo: app.members.is_solo(), via: Via::Machine });
    }
    app.members.is_solo().then(|| Caller { member: app.members.owner(), solo: true, via: Via::Solo })
}

/// 不经成员解析的地址：MCP（自己按令牌认人）、hooks、字体和静态脚本、飞书登录、文档公开只读分享
fn skip(path: &str) -> bool {
    path == super::mcp::PATH
        || path.starts_with(super::assistant::MCP_PATH)
        || path == crate::chat::hooks::PATH
        || path.starts_with("/fonts/")
        || path.starts_with("/static/")
        || path.starts_with(FEISHU_PREFIX)
        || path.starts_with(super::docs_api::PUBLIC_PAGE_PREFIX)
        || path.starts_with(super::docs_api::PUBLIC_API_PREFIX)
        || path.starts_with(super::chat_share_api::PUBLIC_PAGE_PREFIX)
        || path.starts_with(super::chat_share_api::PUBLIC_API_PREFIX)
        || path.starts_with("/s/run/")
}

/// 没登录也能用的：状态、`/api/me`（界面据此显示登录页）、管理台页面本身（页面再按 `/api/me` 显示登录）。
/// 终端（`/i/`）和插件页（`/p/`，比如远程浏览器）不算页面，要先登录。
fn open_without_login(path: &str) -> bool {
    matches!(path, "/api/status" | "/api/ping" | "/api/me" | "/api/mux") || !(path.starts_with("/api/") || path.starts_with("/i/") || path.starts_with("/p/"))
}

pub async fn member_gate(State(app): State<App>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if skip(&path) {
        return next.run(req).await;
    }
    let access = req.extensions().get::<Access>().cloned().unwrap_or(Access::Local);
    let peer = req.extensions().get::<Peer>().copied();
    let Some(caller) = resolve(&app, req.headers(), &access, peer) else {
        if open_without_login(&path) {
            return next.run(req).await;
        }
        if path.starts_with("/api/") {
            return LocalError::new("MEMBER_LOGIN_REQUIRED").into_response();
        }
        return Redirect::to(&format!("{FEISHU_PREFIX}login?next={}", crate::feishu::auth::enc(&path))).into_response();
    };
    // 协作者只能问、不能动手：只放行白名单里的接口（读文件、对话历史、git、附件、个人助理……一律不给）
    if caller.role() < members::Role::Member && !viewer_allowed(req.method(), &path) {
        return LocalError::new("ROLE_FORBIDDEN").with("perm", "member").into_response();
    }
    // Credential access is independent of workspace RBAC, including admins.
    if !caller.member.is_owner() {
        let api = path.trim_start_matches("/api/");
        let mut parts = api.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("claude-profiles" | "codex-profiles" | "agy-profiles"), None, _) if req.method() == Method::GET => {}
            (Some("claude-profiles" | "codex-profiles" | "agy-profiles"), _, _) => return LocalError::not_found().into_response(),
            (Some("instances"), Some(id), Some("chat")) => {
                let action = parts.next().unwrap_or("");
                if matches!(action, "usage" | "resets" | "switch-profile" | "resume-once" | "oauth-forward") {
                    return LocalError::not_found().into_response();
                }
                if !matches!(*req.method(), Method::GET | Method::HEAD) && !matches!(action, "seen" | "interrupt") {
                    if let Ok(Some(row)) = app.store.instance(id) {
                        if matches!(row.launch.as_str(), "claude" | "codex" | "agy") {
                            let pin = crate::assistant::instance_profile(&app.store,id,&row.launch);
                            if pin.is_none_or(|p| !crate::assistant::team_allowed(&app.store,&app.paths.home,&row.launch,&p)) {
                                return LocalError::new("MODEL_TEAM_REQUIRED").into_response();
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !caller.is_admin() {
        for p in route_perms(req.method(), &path) {
            if let Err(e) = members::require(&app, &caller, p) {
                return e.into_response();
            }
        }
    }
    req.extensions_mut().insert(caller);
    next.run(req).await
}

/// 协作者能用的接口（白名单；不在这里的一律拒绝，新加的接口默认协作者用不了）。
/// 协作者能做的：看自己、看成员；看看板、建任务、验收；看文档；看别人的对话（按 ReadSession，只给对话视图）；
/// 在团队助理里提问（只读会话回答）；看团队记忆；回答 AI 问的业务问题；通知、界面杂项。
/// 不给的：读写这台电脑上的文件（`/api/fs`、会话的文件 / 下载 / 附件 / git）、对话历史、个人助理、技能、设置……
pub fn viewer_allowed(method: &Method, path: &str) -> bool {
    let read = matches!(*method, Method::GET | Method::HEAD);
    if path.starts_with("/i/") || path.starts_with("/p/") {
        return false;
    }
    let Some(api) = path.strip_prefix("/api/") else { return true };
    let seg: Vec<&str> = api.split('/').collect();
    let s1 = seg.get(1).copied().unwrap_or("");
    match seg[0] {
        "me" | "ping" | "status" => true,
        "mux" => read,
        // 改自己的名字在 handler 里判（改别人、改角色要管理员）
        "members" => read || (*method == Method::PATCH && seg.len() == 2),
        // 看板、建任务、验收、评论：tasks_api 按角色细判（开跑、交接、合入要成员）
        "tasks" | "home" => true,
        "docs" => read,
        "share" => read && s1 == "origins",
        "instances" if seg.len() == 1 => read,
        "instances" => {
            let sub = api.splitn(3, '/').nth(2).unwrap_or("");
            match sub {
                "" | "chat" | "chat/events" | "chat/history" | "chat/item" | "chat/agent" | "chat/tasks" => read,
                "opened" | "chat/seen" => true,
                _ => false,
            }
        }
        "chat" => read && s1 == "shares",
        "translator" => {
            (read && s1 == "session" && seg.len() == 3)
                || (*method == Method::POST && s1 == "blocks" && seg.len() == 2)
        }
        "assistant" => match s1 {
            "shared" => true,
            "memory" => read && matches!(seg.get(2).copied(), None | Some("page")),
            _ => false,
        },
        "ask-human" => true,
        "notify" => matches!(s1, "action" | "foreground"),
        "diag" => matches!(s1, "ui-error" | "report"),
        "update" => read || matches!(s1, "seen" | "dismiss"),
        "pets" | "tips" | "promotions" => read,
        _ => false,
    }
}

/// §4 的表落到现有路由上（只对非管理员生效）：返回这个请求要的权限，空 = 登录了就行。
/// 会话的读写在这里按地址里的会话 id 判；列表过滤、新建时的终端判断、`/api/members` 的细节在各自的 handler 里。
/// 不认识的写请求默认只给管理员（新加的设置类接口不会漏放）。
pub fn route_perms<'a>(method: &Method, path: &'a str) -> Vec<Perm<'a>> {
    use Perm::*;
    let read = matches!(*method, Method::GET | Method::HEAD);
    if let Some(rest) = path.strip_prefix("/i/") {
        let (id, sub) = rest.split_once('/').unwrap_or((rest, ""));
        if read && matches!(sub, "ll-history" | "term-history") {
            return vec![ReadSession(id)];
        }
        // 终端页：协作者不给终端；别人的会话要先接管（终端的只读围观没做）
        return vec![Terminal, WriteSession(id)];
    }
    // 插件页（远程浏览器等）能操作这台电脑，和终端同一档
    if path.starts_with("/p/") {
        return vec![Terminal];
    }
    let Some(api) = path.strip_prefix("/api/") else { return vec![] };
    let seg: Vec<&str> = api.split('/').collect();
    let s1 = seg.get(1).copied().unwrap_or("");
    let admin_unless_read = if read { vec![] } else { vec![Admin] };
    match seg[0] {
        "instances" if seg.len() == 1 => {
            if read {
                vec![]
            } else {
                vec![NewChat]
            }
        }
        "instances" if s1 == "archived" && seg.len() == 2 && read => vec![],
        "instances" if s1 == "idle" => admin_unless_read,
        "instances" => {
            let id = s1;
            let sub = api.splitn(3, '/').nth(2).unwrap_or("");
            match sub {
                "takeover" => vec![TakeOver(id)],
                "text" | "logs" => vec![Terminal, ReadSession(id)],
                "opened" | "chat/seen" => vec![ReadSession(id)],
                _ if read => vec![ReadSession(id)],
                _ => vec![WriteSession(id)],
            }
        }
        // 会话里上传的分块（建上传在 /instances/{id}/uploads，已经按会话判过）；任务在 tasks_api 里按 §4 细判；文档接口在 docs_api 里按项目判 EditDocs / Member+
        "uploads" | "chat" | "share" | "mux" | "members" | "tasks" | "docs" | "home" | "me" | "status" | "ping" | "pets" | "draft" | "history" | "attachments" | "tips" | "shells" | "promotions"
        | "office" | "git" => vec![],
        "fs" if read || matches!(s1, "exists" | "recent" | "site") => vec![],
        "fs" | "projects" => vec![WriteFiles],
        "ssh" if matches!(s1, "import" | "transfer") => vec![Admin],
        "ssh" => vec![Ssh],
        "ops" => vec![Admin],
        "run-actions" | "docker" | "plugins" => {
            if read {
                vec![]
            } else {
                vec![Terminal]
            }
        }
        "notify" if matches!(s1, "action" | "foreground") => vec![],
        "diag" if matches!(s1, "ui-error" | "report") => vec![],
        "update" if matches!(s1, "seen" | "dismiss") || read => vec![],
        "claude-profiles" | "codex-profiles" | "agy-profiles" if seg.get(2) == Some(&"usage") => vec![],
        "claude-profiles" | "codex-profiles" | "agy-profiles" if seg.get(2) == Some(&"login") => vec![Admin],
        // 飞书群绑定：查列表给成员+，绑/解绑/改配置只给管理员；ask-human 回答给登录成员
        "feishu" if s1 == "groups" => if read { vec![Terminal] } else { vec![Admin] },
        "ask-human" => vec![],
        // 助理：所有成员都能用自己的个人助理和团队共享助理；全局设置、飞书 CLI 安装、记忆后台设置仅管理员（细粒度在 handler 里判）
        "assistant" if matches!(s1, "settings" | "memory-settings") => vec![Admin],
        "assistant" if s1 == "lark" && !read => vec![Admin],
        "assistant" => vec![],
        // 技能：团队分享 / 删除 / 项目置顶的细粒度角色校验在 handler 里判
        "skills" if read || matches!(s1, "share" | "team" | "project-pins") => vec![],
        // 多 Agent 编排工作台、工作流运行与 MCP App 受限 RPC 均显式收口到管理员权限（公开只读围观走 /s/run/{token}）
        "workbenches" | "workflows" | "mcp-apps" => vec![Admin],
        // 主人的看看账户、远程线路、飞书、MCP 令牌、诊断日志、本机桌面：只有管理员
        "auth" | "server" | "account" | "rtc" | "platform" | "browser" | "browser-binding" | "access" | "public-https" | "connection"
        | "device" | "mcp" | "sync" | "notify" | "restart" | "relay" | "diag" | "usage-stats" | "mac" | "desktop" | "native-open"
        | "native-terminals" => vec![Admin],
        _ => admin_unless_read,
    }
}

// ---------------- /api/me、/api/members ----------------

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me", get(me))
        .route("/members", get(list))
        .route("/members/{id}", patch(update).delete(remove))
        .route("/members/invites", post(create_invite))
        .route("/members/invites/{token}", delete(revoke_invite))
        .route("/members/projects", put(put_project))
        .route("/instances/{id}/takeover", post(takeover))
        .route("/instances/{id}/private", post(set_private))
}

/// 界面用的一行成员（不带 open_id、群）
fn brief(m: &Member) -> Value {
    json!({ "id": m.id, "name": m.name, "avatar": m.avatar, "role": m.role, "owner": m.is_owner() })
}

/// 当前是谁、是不是 1 人团队、要不要登录。界面的 `useMe()` 读它
async fn me(State(app): State<App>, caller: Option<Extension<Caller>>) -> Json<Value> {
    app.members.sync_owner_from_feishu();
    let solo = app.members.is_solo();
    let feishu = crate::notify::load_feishu(&app.store);
    let login = json!({ "configured": feishu.is_some(), "url": format!("{FEISHU_PREFIX}login") });
    let Some(Extension(c)) = caller else {
        return Json(json!({ "member": null, "solo": solo, "login_required": true, "feishu": login }));
    };
    let members: Vec<Value> = if solo { vec![] } else { app.members.list().iter().map(brief).collect() };
    let owned: Vec<String> = app.members.projects().into_iter().filter(|p| p.owners.iter().any(|o| o == c.id())).map(|p| p.project).collect();
    Json(json!({
        "member": brief(&c.member),
        "role": c.role(),
        "solo": solo,
        "login_required": false,
        "via": c.via,
        "members": members,
        "project_owner_of": owned,
        "feishu": login,
    }))
}

async fn list(State(app): State<App>, caller: Caller) -> Json<Value> {
    let admin = caller.is_admin();
    let items: Vec<Value> = app
        .members
        .list()
        .iter()
        .map(|m| {
            let mut v = brief(m);
            v["source"] = json!(m.source);
            v["joined_at"] = json!(m.joined_at);
            v["feishu"] = json!(m.feishu_id().is_some());
            v
        })
        .collect();
    let invites = if admin { serde_json::to_value(app.members.invites()).unwrap_or_default() } else { json!([]) };
    Json(json!({ "items": items, "invites": invites, "projects": app.members.projects(), "solo": app.members.is_solo() }))
}

#[derive(Deserialize)]
struct UpdateReq {
    role: Option<Role>,
    name: Option<String>,
}

/// 改角色（管理员）、改显示名（管理员或自己）
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<UpdateReq>) -> R<Json<Value>> {
    if req.role.is_some() || id != caller.id() {
        members::require(&app, &caller, Perm::Admin)?;
    }
    let mut m = app.members.get(&id).ok_or_else(LocalError::not_found)?;
    if let Some(r) = req.role {
        m = app.members.set_role(&id, r)?;
    }
    if let Some(n) = req.name {
        m = app.members.set_profile(&id, Some(&n), None)?;
    }
    Ok(Json(brief(&m)))
}

async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<String>) -> R<StatusCode> {
    members::require(&app, &caller, Perm::Admin)?;
    app.members.remove(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct InviteReq {
    role: Role,
    /// 多久过期（小时，默认 72）
    hours: Option<i64>,
}

async fn create_invite(State(app): State<App>, caller: Caller, Json(req): Json<InviteReq>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::Admin)?;
    let ttl = req.hours.map_or(members::INVITE_TTL_MS, |h| h * 3600 * 1000);
    let inv = app.members.create_invite(req.role, caller.id(), ttl)?;
    let dev = own_device(&app);
    let pin = if dev.is_empty() { String::new() } else { format!("&ll_dev={}", crate::feishu::auth::enc(&dev)) };
    let path = format!("{FEISHU_PREFIX}login?invite={}{pin}", inv.token);
    // 远程地址（登录了看看账户时）：从局域网、本机建的邀请也要发能从外面打开的链接
    let url = app.account.session().map(|s| s.user_host_url).filter(|u| !u.is_empty()).map(|u| format!("{}{path}", u.trim_end_matches('/')));
    Ok(Json(json!({ "invite": inv, "path": path, "url": url })))
}

async fn revoke_invite(State(app): State<App>, caller: Caller, Path(token): Path<String>) -> R<StatusCode> {
    members::require(&app, &caller, Perm::Admin)?;
    app.members.revoke_invite(&token)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ProjectReq {
    project: String,
    owners: Option<Vec<String>>,
    viewer_can_edit: Option<bool>,
}

/// 改项目负责人（管理员）。绑定的群不在这里改（feishu_bot 绑）
async fn put_project(State(app): State<App>, caller: Caller, Json(req): Json<ProjectReq>) -> R<Json<members::ProjectTeam>> {
    let mut p = app.members.project(&req.project);
    if let Some(o) = req.owners {
        members::require(&app, &caller, Perm::Admin)?;
        p.owners = o;
    }
    // “协作者可改文档”不再有：协作者只能问、不能动手（members::can 的 EditDocs），传来的忽略
    let _ = req.viewer_can_edit;
    Ok(Json(app.members.set_project(p)?))
}

/// 接管：会话的主人换成我；原来的主人（配了飞书的）收到一条飞书消息
async fn takeover(State(app): State<App>, caller: Caller, Path(id): Path<String>) -> R<Json<Value>> {
    let v = app.instances.get(&id).await?;
    members::require(&app, &caller, Perm::TakeOver(&id))?;
    let prev = app.instances.set_created_by(&id, caller.id())?;
    if prev != caller.id() {
        tracing::info!(id, from = %prev, to = %caller.id(), "会话被接管");
        let name = v.agent_title.clone().unwrap_or_else(|| v.row.name.clone());
        let who = if caller.member.name.is_empty() { caller.id().to_string() } else { caller.member.name.clone() };
        let (app2, prev) = (app.clone(), prev.clone());
        tokio::spawn(async move {
            let (Some(f), Some(m)) = (crate::notify::load_feishu(&app2.store), app2.members.get(&prev)) else { return };
            let Some(open_id) = m.feishu_id().map(str::to_string) else { return };
            let text = format!("{who} 接管了你的会话「{name}」，之后由他来操作。\n{who} took over your session \"{name}\".");
            if let Err(e) = app2.notify.api(&f).send_text(&open_id, &text).await {
                tracing::warn!(error = ?e, "接管通知没发出去");
            }
        });
    }
    Ok(Json(json!({ "created_by": caller.id(), "prev": prev })))
}

#[derive(Deserialize)]
struct PrivateReq {
    private: bool,
}

/// “仅自己可见”开关（会话主人或管理员）
async fn set_private(State(app): State<App>, caller: Caller, Path(id): Path<String>, Json(req): Json<PrivateReq>) -> R<Json<Value>> {
    app.instances.get(&id).await?;
    members::require(&app, &caller, Perm::WriteSession(&id))?;
    app.instances.set_private(&id, req.private)?;
    Ok(Json(json!({ "private": req.private })))
}

// ---------------- 飞书登录 ----------------

pub fn login_routes() -> Router<App> {
    Router::new()
        .route("/__looklook/feishu/login", get(login_page))
        .route("/__looklook/feishu/oauth", get(oauth_start))
        .route("/__looklook/feishu/callback", get(oauth_callback))
        .route("/__looklook/feishu/silent", post(silent))
        .route("/__looklook/feishu/logout", post(logout))
}

/// 本机在平台上的设备 id（没登录看看账户时空）：发给成员的链接带上 `ll_dev=它`，主人有几台电脑时主服务据此把成员送到这台
pub fn own_device(app: &App) -> String {
    app.account.session().map(|s| s.device_id).unwrap_or_default()
}

/// 只回到本站的相对路径
fn safe_next(n: Option<&str>) -> String {
    n.filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\") && !n.starts_with(FEISHU_PREFIX)).unwrap_or("/").to_string()
}

/// 这个请求是不是 HTTPS（发 Cookie 时加 Secure）
fn https(req_access: &Access, headers: &HeaderMap, tls: bool) -> bool {
    tls || matches!(req_access, Access::Remote { proto, .. } if proto == "https")
        || matches!(req_access, Access::Rtc { .. })
        || headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https")
}

/// 校验 HTTP Host 头只含合法主机名/IPv4/方括号 IPv6 及可选端口，防注入路径、用户信息或控制字符
fn valid_host(h: &str) -> bool {
    if h.is_empty() || h.len() > 255 || h.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some(rest) = h.strip_prefix('[') {
        let Some((ip, tail)) = rest.split_once(']') else { return false };
        if ip.is_empty() || !ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
            return false;
        }
        return tail.is_empty() || tail.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    }
    let (host, port) = match h.split_once(':') {
        Some((a, b)) => (a, Some(b)),
        None => (h, None),
    };
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) {
        return false;
    }
    port.is_none_or(|p| !p.is_empty() && p.parse::<u16>().is_ok())
}

/// 页面所在的地址（`https://host`），回调地址按它拼
fn origin(access: &Access, headers: &HeaderMap, tls: bool) -> Option<String> {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(str::trim).filter(|h| valid_host(h))?;
    Some(format!("{}://{host}", if https(access, headers, tls) { "https" } else { "http" }))
}

/// 授权 state：`<随机数>.<到期秒>.<next 的 base64>.<邀请>.<签名>`；随机数同时放进 Cookie，回调时对上才算（防登录 CSRF）
fn make_state(app: &App, nonce: &str, next: &str, invite: &str) -> String {
    let exp = crate::util::system_ms() / 1000 + STATE_TTL;
    let body = format!("{nonce}.{exp}.{}.{invite}", data_encoding::BASE64URL_NOPAD.encode(next.as_bytes()));
    let sig = app.members.mac("feishu-state", &body);
    format!("{body}.{sig}")
}

/// 验 state，返回 (next, 邀请)
fn check_state(app: &App, state: &str, nonce_cookie: Option<&str>) -> Option<(String, String)> {
    let (body, sig) = state.rsplit_once('.')?;
    if !super::ct_eq(sig, &app.members.mac("feishu-state", body)) {
        return None;
    }
    let p: Vec<&str> = body.split('.').collect();
    let [nonce, exp, next, invite] = p.as_slice() else { return None };
    if exp.parse::<i64>().ok()? < crate::util::system_ms() / 1000 || nonce_cookie.is_none_or(|c| !super::ct_eq(c, nonce)) {
        return None;
    }
    let next = String::from_utf8(data_encoding::BASE64URL_NOPAD.decode(next.as_bytes()).ok()?).ok()?;
    Some((safe_next(Some(&next)), invite.to_string()))
}

fn set_cookie(r: &mut Response, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
}

/// 成员 Cookie 的名字：直接连本机（本机 / 局域网 / 公网直连）时按端口分开（见 [`cookie_name`]）；
/// 经看看服务器转来的保持 `ll_member`，服务器要靠这个名字把请求当成员请求转发。
fn member_cookie_name(access: &Access, headers: &HeaderMap) -> String {
    match access {
        Access::Local => cookie_name(headers, members::COOKIE),
        _ => members::COOKIE.to_string(),
    }
}

fn member_cookie(app: &App, m: &Member, access: &Access, headers: &HeaderMap, secure: bool) -> String {
    let v = app.members.issue_cookie(&m.id, &app.access().cookie_value());
    format!("{}={v}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{}", member_cookie_name(access, headers), members::COOKIE_TTL_SECS, if secure { "; Secure" } else { "" })
}

#[derive(Deserialize, Default)]
struct LoginQuery {
    next: Option<String>,
    invite: Option<String>,
}

struct ReqInfo {
    access: Access,
    tls: bool,
}

fn req_info(access: Option<Extension<Access>>, conn: Option<Extension<axum::extract::ConnectInfo<super::Conn>>>) -> ReqInfo {
    ReqInfo { access: access.map(|a| a.0).unwrap_or(Access::Local), tls: conn.is_some_and(|c| c.0 .0.tls) }
}

/// 登录页：在飞书里打开时用 `tt.requestAccess` 免登，失败或不在飞书里就跳飞书网页授权
async fn login_page(
    State(app): State<App>,
    access: Option<Extension<Access>>,
    conn: Option<Extension<axum::extract::ConnectInfo<super::Conn>>>,
    headers: HeaderMap,
    Query(q): Query<LoginQuery>,
) -> Response {
    let info = req_info(access, conn);
    let Some(f) = crate::notify::load_feishu(&app.store) else {
        return (StatusCode::SERVICE_UNAVAILABLE, Html(simple_page("还没有配置飞书，请让管理员在这台电脑上先配好飞书。", "Feishu is not set up on this computer yet."))).into_response();
    };
    let next = safe_next(q.next.as_deref());
    let invite = q.invite.unwrap_or_default().chars().filter(char::is_ascii_hexdigit).take(64).collect::<String>();
    let nonce = data_encoding::HEXLOWER.encode(&crate::util::random_bytes::<12>());
    let state = make_state(&app, &nonce, &next, &invite);
    let secure = https(&info.access, &headers, info.tls);
    let oauth = format!("{FEISHU_PREFIX}oauth?state={}", crate::feishu::auth::enc(&state));
    let cfg = json!({ "appId": f.app_id, "state": state, "oauth": oauth, "next": next, "lark": f.domain == "lark" });
    let page = LOGIN_PAGE.replace("__CFG__", &cfg.to_string().replace('<', "\\u003c"));
    let mut r = Html(page).into_response();
    set_cookie(&mut r, &format!("{}={nonce}; HttpOnly; SameSite=Lax; Path={FEISHU_PREFIX}; Max-Age={STATE_TTL}{}", cookie_name(&headers, STATE_COOKIE), if secure { "; Secure" } else { "" }));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; script-src 'unsafe-inline' https://lf1-cdn-tos.bytegoofy.com https://lf-scm-cn.feishucdn.com; connect-src 'self'; style-src 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'"),
    );
    r
}

#[derive(Deserialize)]
struct OauthQuery {
    state: String,
}

/// 跳到飞书网页授权（回调地址 = 本页地址 + `/__looklook/feishu/callback`，要在飞书应用的“重定向 URL”里配上）
async fn oauth_start(
    State(app): State<App>,
    access: Option<Extension<Access>>,
    conn: Option<Extension<axum::extract::ConnectInfo<super::Conn>>>,
    headers: HeaderMap,
    Query(q): Query<OauthQuery>,
) -> Response {
    let info = req_info(access, conn);
    if check_state(&app, &q.state, cookie(&headers, &cookie_name(&headers, STATE_COOKIE))).is_none() {
        return (StatusCode::BAD_REQUEST, Html(simple_page("登录链接已过期，请回到原来的页面重新登录。", "This sign-in link has expired. Go back and sign in again."))).into_response();
    }
    let (Some(f), Some(base)) = (crate::notify::load_feishu(&app.store), origin(&info.access, &headers, info.tls)) else {
        return (StatusCode::SERVICE_UNAVAILABLE, Html(simple_page("还没有配置飞书。", "Feishu is not set up."))).into_response();
    };
    let redirect = format!("{base}{FEISHU_PREFIX}callback");
    Redirect::to(&crate::feishu::auth::authorize_url(&f.domain, &f.app_id, &redirect, &q.state)).into_response()
}

fn clear_state_cookie(r: &mut Response, headers: &HeaderMap, secure: bool) {
    set_cookie(r, &format!("{}=; HttpOnly; SameSite=Lax; Path={FEISHU_PREFIX}; Max-Age=0{}", cookie_name(headers, STATE_COOKIE), if secure { "; Secure" } else { "" }));
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

async fn oauth_callback(
    State(app): State<App>,
    access: Option<Extension<Access>>,
    conn: Option<Extension<axum::extract::ConnectInfo<super::Conn>>>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let info = req_info(access, conn);
    let Some((next, invite)) = q.state.as_deref().and_then(|s| check_state(&app, s, cookie(&headers, &cookie_name(&headers, STATE_COOKIE)))) else {
        return (StatusCode::BAD_REQUEST, Html(simple_page("登录链接已过期，请回到原来的页面重新登录。", "This sign-in link has expired. Go back and sign in again."))).into_response();
    };
    let Some(code) = q.code.filter(|c| !c.is_empty()) else {
        return (StatusCode::BAD_REQUEST, Html(simple_page("没有在飞书里同意登录。", "Sign-in was not approved in Feishu."))).into_response();
    };
    let secure = https(&info.access, &headers, info.tls);
    let redirect = origin(&info.access, &headers, info.tls).map(|b| format!("{b}{FEISHU_PREFIX}callback"));
    match crate::feishu::auth::login(&app, &code, redirect.as_deref(), Some(&invite).filter(|i| !i.is_empty()).map(String::as_str)).await {
        Ok(m) => {
            let mut r = Redirect::to(&next).into_response();
            set_cookie(&mut r, &member_cookie(&app, &m, &info.access, &headers, secure));
            clear_state_cookie(&mut r, &headers, secure);
            r
        }
        Err(e) => (StatusCode::FORBIDDEN, Html(login_error_page(&e))).into_response(),
    }
}

#[derive(Deserialize)]
struct SilentReq {
    code: String,
    state: String,
}

/// 飞书里免登：页面用 `tt.requestAccess` 拿到 code 交过来（带登录页给的 state，防别的网站替你登录）
async fn silent(
    State(app): State<App>,
    access: Option<Extension<Access>>,
    conn: Option<Extension<axum::extract::ConnectInfo<super::Conn>>>,
    headers: HeaderMap,
    Json(req): Json<SilentReq>,
) -> Response {
    let info = req_info(access, conn);
    let Some((next, invite)) = check_state(&app, &req.state, cookie(&headers, &cookie_name(&headers, STATE_COOKIE))) else {
        return LocalError::new("LOGIN_EXPIRED").into_response();
    };
    let secure = https(&info.access, &headers, info.tls);
    match crate::feishu::auth::login(&app, &req.code, None, Some(&invite).filter(|i| !i.is_empty()).map(String::as_str)).await {
        Ok(m) => {
            let mut r = Json(json!({ "ok": true, "next": next, "member": brief(&m) })).into_response();
            set_cookie(&mut r, &member_cookie(&app, &m, &info.access, &headers, secure));
            clear_state_cookie(&mut r, &headers, secure);
            r
        }
        Err(e) => e.into_response(),
    }
}

async fn logout(access: Option<Extension<Access>>, headers: HeaderMap) -> Response {
    let mut r = StatusCode::NO_CONTENT.into_response();
    let name = member_cookie_name(&access.map(|a| a.0).unwrap_or(Access::Local), &headers);
    set_cookie(&mut r, &format!("{name}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"));
    // 升级前发的不带端口的老名字也清掉（只在地址带端口时才会不一样）
    if name != members::COOKIE {
        set_cookie(&mut r, &format!("{}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0", members::COOKIE));
    }
    r
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn simple_page(zh: &str, en: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Looklook</title>\
<body style=\"font:15px/1.6 system-ui,sans-serif;max-width:420px;margin:15vh auto;padding:0 16px;color:#222\"><p>{}</p><p style=\"color:#888\">{}</p></body>",
        esc(zh),
        esc(en)
    )
}

fn login_error_page(e: &LocalError) -> String {
    match e.code.as_str() {
        "NOT_A_MEMBER" => simple_page("你还不是这台电脑的成员。请管理员把你拉进绑定的飞书群，或发一个邀请链接给你。", "You are not a member yet. Ask an admin to add you to a linked Feishu group or send you an invite link."),
        "INVITE_INVALID" => simple_page("邀请链接已失效（用过或过期了），请管理员重新发一个。", "This invite link is no longer valid. Ask an admin for a new one."),
        "FEISHU_NOT_CONFIGURED" => simple_page("还没有配置飞书。", "Feishu is not set up."),
        _ => simple_page("飞书登录没有成功，请稍后再试。", "Feishu sign-in failed. Please try again later."),
    }
}

/// 登录页：飞书里（UA 带 Lark/Feishu）先免登，失败或不在飞书里显示“用飞书登录”按钮（点了跳网页授权）
const LOGIN_PAGE: &str = r##"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Looklook</title><style>
body{font:15px/1.6 system-ui,-apple-system,sans-serif;margin:0;color:#1f2329;background:#f5f6f7}
@media (prefers-color-scheme:dark){body{color:#e8e8e8;background:#1b1b1d}.card{background:#26262a!important}}
.card{max-width:360px;margin:18vh auto 0;padding:28px 24px;border-radius:16px;background:#fff;text-align:center}
a.btn{display:block;margin-top:18px;padding:11px 0;border-radius:10px;background:#3370ff;color:#fff;text-decoration:none;font-weight:600}
.muted{color:#8f959e;font-size:13px}
</style></head><body><div class="card"><div id="t">正在用飞书登录… <span class="muted">Signing in with Feishu…</span></div>
<a class="btn" id="b" href="#" style="display:none">用飞书登录 · Sign in with Feishu</a><p class="muted" id="e"></p></div>
<script>
const C=__CFG__;const b=document.getElementById('b');b.href=C.oauth;
const manual=()=>{document.getElementById('t').textContent='登录后继续 · Sign in to continue';b.style.display='block'};
const inFeishu=/Lark|Feishu/i.test(navigator.userAgent);
function silent(){
  try{
    window.h5sdk.ready(()=>{window.tt.requestAccess({appID:C.appId,scopeList:[],success:(r)=>{
      fetch('/__looklook/feishu/silent',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({code:r.code,state:C.state})})
        .then(x=>x.json().then(j=>({ok:x.ok,j})))
        .then(({ok,j})=>{if(ok){location.replace(j.next||C.next)}else{document.getElementById('e').textContent=j.code||'';location.replace(C.oauth)}})
        .catch(()=>location.replace(C.oauth));
    },fail:()=>location.replace(C.oauth)})});
  }catch(e){location.replace(C.oauth)}
}
if(inFeishu){const s=document.createElement('script');s.src='https://lf1-cdn-tos.bytegoofy.com/goofy/lark/op/h5-js-sdk-1.5.26.js';s.onload=silent;s.onerror=()=>location.replace(C.oauth);document.head.appendChild(s);setTimeout(()=>{if(!window.h5sdk)location.replace(C.oauth)},6000)}
else manual();
</script></body></html>"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::members::Perm::*;

    #[test]
    fn route_table() {
        let get = Method::GET;
        let post = Method::POST;
        assert_eq!(route_perms(&get, "/api/instances"), vec![]);
        assert_eq!(route_perms(&get, "/api/instances/archived"), vec![]);
        assert_eq!(route_perms(&post, "/api/instances/abcd2345/archive"), vec![WriteSession("abcd2345")]);
        assert_eq!(route_perms(&post, "/api/instances/abcd2345/restore"), vec![WriteSession("abcd2345")]);
        assert_eq!(route_perms(&post, "/api/instances"), vec![NewChat]);
        assert_eq!(route_perms(&get, "/api/instances/abcd2345/chat"), vec![ReadSession("abcd2345")]);
        assert_eq!(route_perms(&post, "/api/instances/abcd2345/chat/input"), vec![WriteSession("abcd2345")]);
        assert_eq!(route_perms(&post, "/api/instances/abcd2345/chat/seen"), vec![ReadSession("abcd2345")]);
        assert_eq!(route_perms(&post, "/api/instances/abcd2345/takeover"), vec![TakeOver("abcd2345")]);
        assert_eq!(route_perms(&Method::DELETE, "/api/instances/abcd2345"), vec![WriteSession("abcd2345")]);
        assert_eq!(route_perms(&get, "/api/instances/abcd2345/text"), vec![Terminal, ReadSession("abcd2345")]);
        assert_eq!(route_perms(&get, "/i/abcd2345/"), vec![Terminal, WriteSession("abcd2345")]);
        assert_eq!(route_perms(&get, "/i/abcd2345/ll-history"), vec![ReadSession("abcd2345")]);
        assert_eq!(route_perms(&Method::PUT, "/api/settings"), vec![Admin]);
        assert_eq!(route_perms(&get, "/api/settings"), vec![]);
        assert_eq!(route_perms(&get, "/api/mcp"), vec![Admin]);
        assert_eq!(route_perms(&post, "/api/notify/action"), vec![]);
        assert_eq!(route_perms(&Method::PUT, "/api/notify/feishu"), vec![Admin]);
        assert_eq!(route_perms(&get, "/api/ssh/hosts"), vec![Ssh]);
        assert_eq!(route_perms(&post, "/api/ssh/hosts/h1/open"), vec![Ssh]);
        assert_eq!(route_perms(&Method::PUT, "/api/ssh/hosts/h1"), vec![Ssh]);
        assert_eq!(route_perms(&post, "/api/ssh/transfer/start"), vec![Admin]);
        assert_eq!(route_perms(&get, "/api/ops/health"), vec![Admin]);
        assert_eq!(route_perms(&post, "/api/ops/feishu/reconnect"), vec![Admin]);
        assert_eq!(route_perms(&post, "/api/fs/write"), vec![WriteFiles]);
        assert_eq!(route_perms(&get, "/api/fs/read"), vec![]);
        assert_eq!(route_perms(&post, "/api/claude-profiles/p1/usage"), vec![]);
        assert_eq!(route_perms(&Method::PUT, "/api/claude-profiles/default"), vec![Admin]);
        assert_eq!(route_perms(&get, "/api/docs/tree"), vec![]);
        assert_eq!(route_perms(&post, "/api/docs/rollback"), vec![]);
        assert_eq!(route_perms(&get, "/api/assistant"), vec![]);
        assert_eq!(route_perms(&post, "/api/assistant/shared/threads"), vec![]);
        assert_eq!(route_perms(&Method::PUT, "/api/assistant/settings"), vec![Admin]);
        assert_eq!(route_perms(&post, "/api/assistant/lark"), vec![Admin]);
        assert_eq!(route_perms(&post, "/api/skills/share"), vec![]);
        assert_eq!(route_perms(&Method::DELETE, "/api/skills/team/foo"), vec![]);
        assert_eq!(route_perms(&Method::PUT, "/api/skills/project-pins"), vec![]);
        assert_eq!(route_perms(&post, "/api/something-new"), vec![Admin], "不认识的写请求只给管理员");
        assert_eq!(route_perms(&get, "/api/home/summary"), vec![]);
        assert_eq!(route_perms(&get, "/api/tasks"), vec![]);
        assert_eq!(route_perms(&post, "/api/tasks"), vec![]);
        assert_eq!(route_perms(&post, "/api/tasks/t_1/review"), vec![]);
        assert_eq!(route_perms(&get, "/api/feishu/groups"), vec![Terminal]);
        assert_eq!(route_perms(&post, "/api/feishu/groups/bind"), vec![Admin]);
        assert_eq!(route_perms(&post, "/api/feishu/groups/unbind"), vec![Admin]);
        assert_eq!(route_perms(&Method::PATCH, "/api/feishu/groups/oc_1"), vec![Admin]);
        assert_eq!(route_perms(&get, "/api/ask-human"), vec![]);
        assert_eq!(route_perms(&post, "/api/ask-human/ask_1/reply"), vec![]);
        assert_eq!(route_perms(&get, "/"), vec![]);
        assert_eq!(route_perms(&get, "/p/browser/"), vec![Terminal], "插件页能操作电脑，和终端同档");
        assert!(!open_without_login("/p/browser/"));
        assert!(!open_without_login("/i/abcd2345/"));
        assert!(open_without_login("/project"));
    }

    /// 平台转来的成员请求（没有看看账户会话）只按成员 Cookie 认人：单人时也不当主人；带有效 Cookie 才是那个成员
    #[tokio::test]
    async fn member_remote_never_owner() {
        use axum::body::Body;
        use tower::ServiceExt;
        let d = tempfile::tempdir().unwrap();
        let app = crate::ssh_transfer::e2e::app(d.path(), "http://127.0.0.1:1", "dev", ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]));
        assert!(app.members.is_solo());
        let send = |member: bool, cookie: Option<String>| {
            let app = app.clone();
            async move {
                let mut b = axum::http::Request::builder().uri("/api/me");
                if let Some(c) = cookie {
                    b = b.header(header::COOKIE, c);
                }
                let mut req = b.body(Body::empty()).unwrap();
                req.extensions_mut().insert(Access::Remote { host: "alice.looklook.test".into(), proto: "https".into(), member });
                let r = super::super::router(app).oneshot(req).await.unwrap();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                serde_json::from_slice::<Value>(&body).unwrap()
            }
        };
        // 主人的远程入口（专属地址）：主人
        assert_eq!(send(false, None).await["member"]["owner"], true);
        // 成员转发、没有 Cookie：要登录，不是主人
        let me = send(true, None).await;
        assert!(me["member"].is_null() && me["login_required"] == true, "{me}");
        // 伪造的 Cookie 也不行
        assert!(send(true, Some(format!("{}=forged", members::COOKIE))).await["member"].is_null());
        // 有效 Cookie：就是那个成员
        let owner = app.members.owner();
        let c = app.members.issue_cookie(&owner.id, &app.access().cookie_value());
        assert_eq!(send(true, Some(format!("{}={c}", members::COOKIE))).await["member"]["id"], owner.id.as_str());
    }

    #[test]
    fn viewer_whitelist() {
        let get = Method::GET;
        let post = Method::POST;
        // 能用的
        for (m, p) in [
            (&get, "/api/me"),
            (&get, "/api/status"),
            (&get, "/api/members"),
            (&get, "/api/tasks"),
            (&post, "/api/tasks"),
            (&post, "/api/tasks/t_1/review"),
            (&get, "/api/docs/tree"),
            (&get, "/api/instances"),
            (&get, "/api/instances/abcd2345/chat"),
            (&post, "/api/instances/abcd2345/chat/seen"),
            (&get, "/api/mux"),
            (&get, "/api/assistant/shared/threads"),
            (&post, "/api/assistant/shared/threads/t1/send"),
            (&get, "/api/assistant/memory"),
            (&post, "/api/ask-human/ask_1/reply"),
            (&get, "/"),
            (&get, "/team"),
        ] {
            assert!(viewer_allowed(m, p), "{m} {p} 应该给协作者");
        }
        // 不能用的：读写文件、对话历史、git、附件、会话的文件 / 下载、个人助理、新开会话、改文档、终端……
        for (m, p) in [
            (&get, "/api/fs/read"),
            (&get, "/api/fs/download"),
            (&get, "/api/fs/zip"),
            (&get, "/api/fs/search"),
            (&post, "/api/fs/site"),
            (&get, "/api/history"),
            (&post, "/api/git/remotes"),
            (&get, "/api/attachments"),
            (&get, "/api/office/engine"),
            (&get, "/api/shells"),
            (&get, "/api/draft/models"),
            (&post, "/api/instances"),
            (&get, "/api/instances/abcd2345/files"),
            (&get, "/api/instances/abcd2345/download"),
            (&get, "/api/instances/abcd2345/fs"),
            (&get, "/api/instances/abcd2345/git/diff"),
            (&get, "/api/instances/abcd2345/chat/file"),
            (&get, "/api/instances/abcd2345/chat/image"),
            (&post, "/api/instances/abcd2345/chat/input"),
            (&get, "/api/assistant"),
            (&post, "/api/assistant/enable"),
            (&post, "/api/assistant/memory-search"),
            (&Method::PUT, "/api/docs/file"),
            (&get, "/api/skills"),
            (&get, "/api/settings"),
            (&Method::DELETE, "/api/members/ou_x"),
            (&get, "/i/abcd2345/"),
            (&get, "/p/browser/"),
            (&get, "/api/something-new"),
        ] {
            assert!(!viewer_allowed(m, p), "{m} {p} 不该给协作者");
        }
    }

    #[test]
    fn next_paths_stay_on_site() {
        assert_eq!(safe_next(Some("/project?x=1")), "/project?x=1");
        assert_eq!(safe_next(Some("//evil.com")), "/");
        assert_eq!(safe_next(Some("https://evil.com")), "/");
        assert_eq!(safe_next(Some("/__looklook/feishu/login")), "/");
        assert_eq!(safe_next(None), "/");
    }

    #[test]
    fn host_header_validation_rejects_injection() {
        assert!(valid_host("localhost:3000"));
        assert!(valid_host("example.com"));
        assert!(valid_host("127.0.0.1:8080"));
        assert!(valid_host("[::1]:8443"));
        assert!(!valid_host(""));
        assert!(!valid_host("evil.com/path"));
        assert!(!valid_host("user@evil.com"));
        assert!(!valid_host("evil.com?x=1"));
        assert!(!valid_host("evil.com#frag"));
        assert!(!valid_host("evil.com:99999"));
        assert!(!valid_host("evil.com\r\nX-Injected: 1"));
    }
}

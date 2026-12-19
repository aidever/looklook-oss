//! 成员（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §2–§4、§10）：一台机器 = 一个团队空间，一个人用就是 1 人团队。
//!
//! - **成员**：本机库 `members` 表。用飞书 `open_id` 认人；机器主人的 id 固定是 [`OWNER`]（配飞书后在 `open_id` 里记下他的飞书身份，
//!   id 不变，这样会话的 `created_by`、项目负责人这些引用不用跟着改）。其他人的 id 就是他的 `open_id`。
//! - **角色**三档（[`Role`]）：管理员、成员（研发）、协作者（产品/测试/老板）。一个人在所有项目里是同一个角色。
//! - **项目的团队属性**（[`ProjectTeam`]）：负责人、绑定的飞书群、“协作者可改文档”。项目按目录路径认。
//! - **邀请链接**（[`Invite`]）：一次性、会过期，飞书登录后生效。
//! - **谁在操作**（[`Caller`]）和**能不能做**（[`Perm`]、[`can`]、[`require`]）：网关每个请求先解析出 Caller（`gateway/members_api.rs`），
//!   按 §4 的表放行；MCP 请求按发起会话的主人算（`gateway/mcp.rs`）。
//! - **登录 Cookie** `ll_member`：本机密钥签名，7 天；成员被移除、换访问码后失效。
//!
//! 只有一个成员（[`Members::is_solo`]）时一切和以前一样：唯一的成员就是主人、是管理员，什么都能做，界面不出现多人元素。

use std::sync::{Arc, RwLock};

use hmac::{Hmac, Mac};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::error::LocalError;
use crate::store::Store;

/// 机器主人的成员 id（配不配飞书都是它）
pub const OWNER: &str = "owner";
/// 登录 Cookie 名
pub const COOKIE: &str = "ll_member";
/// 登录 Cookie 有效期（秒）
pub const COOKIE_TTL_SECS: i64 = 7 * 24 * 3600;
/// 邀请链接默认多久过期（毫秒）
pub const INVITE_TTL_MS: i64 = 72 * 3600 * 1000;
const SECRET_KEY: &str = "members.secret";
/// 已有会话的 `created_by`（以前是操作员名字）迁成成员 id 做完了
const MIGRATED_BY_KEY: &str = "migrate.members_created_by";

fn lock_r<T>(m: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    m.read().unwrap_or_else(|e| e.into_inner())
}

fn lock_w<T>(m: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    m.write().unwrap_or_else(|e| e.into_inner())
}

/// 角色（§4）：从低到高排，比较大小就是比权限
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// 协作者：只看对话视图、不开终端、看不见 SSH
    Viewer,
    /// 成员（研发）：全部可看，自己的会话可写，可接管
    Member,
    /// 管理员：全部
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Member => "member",
            Role::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "viewer" => Some(Role::Viewer),
            "member" => Some(Role::Member),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }
}

/// 成员是怎么来的
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// 机器主人
    Owner,
    /// 绑定群的群成员（移出所有绑定群就不再是成员）
    Group,
    /// 邀请链接
    Invite,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Owner => "owner",
            Source::Group => "group",
            Source::Invite => "invite",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "owner" => Source::Owner,
            "group" => Source::Group,
            _ => Source::Invite,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// 主人是 [`OWNER`]，其他人是飞书 `open_id`
    pub id: String,
    /// 飞书 `open_id`（主人没配飞书时没有）
    pub open_id: Option<String>,
    /// 飞书上的名字；主人没配飞书时为空（界面显示“我”）
    pub name: String,
    /// 头像地址（飞书给的），没有时为空
    pub avatar: String,
    pub role: Role,
    pub source: Source,
    /// 加入时间（毫秒）
    pub joined_at: i64,
    /// 因为在哪些绑定群里而成为成员（`source` 是 group 时有用）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
}

impl Member {
    pub fn is_owner(&self) -> bool {
        self.id == OWNER
    }

    /// 发飞书消息用的 open_id（主人配飞书前没有）
    pub fn feishu_id(&self) -> Option<&str> {
        self.open_id.as_deref().filter(|s| !s.is_empty())
    }
}

/// 一个项目的团队属性（§2、§4）。项目按目录的绝对路径认（和项目列表 `projects` 里的 `path` 一样）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectTeam {
    pub project: String,
    /// 负责人（成员 id）：批本项目的共享记忆待确认、开关“协作者可改”
    pub owners: Vec<String>,
    /// 绑定的飞书群 chat_id（群绑定由 feishu_bot 填）
    pub groups: Vec<String>,
    /// 协作者可以让 AI 改这个项目的文档
    pub viewer_can_edit: bool,
}

/// 一条邀请链接
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub token: String,
    pub role: Role,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub used_by: Option<String>,
    pub used_at: Option<i64>,
}

impl Invite {
    pub fn usable(&self, now: i64) -> bool {
        self.used_by.is_none() && now < self.expires_at
    }
}

/// 请求是怎么来的（只用来显示和记录，权限只看成员和角色）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Via {
    /// 机器自己、看看账户的远程入口（专属地址、WebRTC）：算主人
    Machine,
    /// 带着 `ll_member` 登录 Cookie
    Cookie,
    /// 只有一个成员时局域网 / 白名单 / 公网直连进来的：算主人（和以前一样）
    Solo,
    /// MCP：`session` 是发起的会话（全局令牌时没有）
    Mcp { session: Option<String> },
    /// 后台任务、飞书回调这类代码里自己构造的
    Internal,
}

/// 现在是谁在操作（网关解析出来放进请求的 extensions；handler 里直接写 `caller: Caller` 取）
#[derive(Debug, Clone)]
pub struct Caller {
    pub member: Member,
    /// 只有一个成员（界面不显示多人元素）
    pub solo: bool,
    pub via: Via,
}

impl Caller {
    pub fn id(&self) -> &str {
        &self.member.id
    }

    pub fn role(&self) -> Role {
        self.member.role
    }

    pub fn is_admin(&self) -> bool {
        self.member.role == Role::Admin
    }

    /// 代码里以某个成员的身份做事（飞书卡片按钮、后台任务）
    pub fn internal(member: Member, solo: bool) -> Self {
        Self { member, solo, via: Via::Internal }
    }
}

/// 要做的事（§4 的表）。判断在 [`can`]，handler 里用 [`require`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Perm<'a> {
    /// 设置（模型、飞书、成员、运维）、看看账户、本机网页：只有管理员
    Admin,
    /// 开终端、普通 shell / 自定义命令会话、打开终端页：管理员和成员
    Terminal,
    /// SSH 主机：管理员和成员（协作者看不见）
    Ssh,
    /// 直接改文件（文件管理里新建、改名、删除、上传、写）：管理员和成员
    WriteFiles,
    /// 新开对话会话：所有人（协作者只能开对话，不能开终端）
    NewChat,
    /// 看一个会话：“仅自己可见”的只有主人和管理员能看
    ReadSession(&'a str),
    /// 往会话里写（发消息、停、改设置、删）：会话主人和管理员
    WriteSession(&'a str),
    /// 接管别人的会话：管理员和成员（要看得见它）
    TakeOver(&'a str),
    /// 项目负责人才能做的（批共享记忆、开关“协作者可改”）：负责人和管理员。参数是项目路径
    ProjectOwner(&'a str),
    /// 让 AI 改项目文档：管理员、成员；项目开了“协作者可改”时协作者也行。参数是项目路径
    EditDocs(&'a str),
}

impl Perm<'_> {
    /// 报错时告诉界面缺的是什么
    pub fn name(&self) -> &'static str {
        match self {
            Perm::Admin => "admin",
            Perm::Terminal => "terminal",
            Perm::Ssh => "ssh",
            Perm::WriteFiles => "write_files",
            Perm::NewChat => "new_chat",
            Perm::ReadSession(_) => "read_session",
            Perm::WriteSession(_) => "write_session",
            Perm::TakeOver(_) => "take_over",
            Perm::ProjectOwner(_) => "project_owner",
            Perm::EditDocs(_) => "edit_docs",
        }
    }
}

/// 会话是谁的：没记下的（以前建的、助理开的）算主人的
pub fn session_owner(app: &crate::gateway::App, id: &str) -> String {
    app.instances.created_by(id).unwrap_or_else(|| OWNER.to_string())
}

/// 能不能做（§4）。管理员什么都能做；只有一个成员时唯一的成员就是管理员，所以单人时永远放行
pub fn can_use_model(app: &crate::gateway::App, caller: &Caller, id: &str) -> bool {
    if !can(app,caller,Perm::WriteSession(id)) { return false; }
    if caller.member.is_owner() { return true; }
    let Ok(Some(row)) = app.store.instance(id) else { return false };
    crate::assistant::instance_profile(&app.store,id,&row.launch)
        .is_some_and(|p| crate::assistant::team_allowed(&app.store,&app.paths.home,&row.launch,&p))
}

pub fn can(app: &crate::gateway::App, c: &Caller, perm: Perm<'_>) -> bool {
    let role = c.member.role;
    if role == Role::Admin {
        return true;
    }
    let owns = |id: &str| session_owner(app, id) == c.member.id;
    match perm {
        Perm::Admin => false,
        Perm::Terminal | Perm::Ssh | Perm::WriteFiles => role >= Role::Member,
        // 协作者只能问、不能动手（2026-12-03 定）：AI 会话一律全权，协作者开会话就等于能在这台电脑上做任何事，所以不给开；
        // 他们的提问走一次性的只读会话（gateway/assistant.rs `viewer_ask`），改文档、改代码交给成员领任务去做
        Perm::NewChat => role >= Role::Member,
        Perm::ReadSession(id) => crate::assistant::is_shared_brain(&app.store, id) || !app.instances.is_private(id) || owns(id),
        // 共享助理的大脑是全权的：协作者往里直接送话等于绕过只读，只给成员及以上
        Perm::WriteSession(id) => role >= Role::Member && (crate::assistant::is_shared_brain(&app.store, id) || owns(id)),
        Perm::TakeOver(id) => role >= Role::Member && (!app.instances.is_private(id) || owns(id)),
        Perm::ProjectOwner(p) => app.members.is_project_owner(&c.member.id, p),
        // 协作者不能让 AI 改文档（`viewer_can_edit` 不再起作用，留着字段只为读旧数据）
        Perm::EditDocs(_) => role >= Role::Member,
    }
}

/// [`can`] 不行就报错：看不见的会话报“不存在”（不透露有这个会话），其余报 `ROLE_FORBIDDEN`（带上缺的权限）
pub fn require(app: &crate::gateway::App, c: &Caller, perm: Perm<'_>) -> Result<(), LocalError> {
    if can(app, c, perm) {
        return Ok(());
    }
    Err(match perm {
        Perm::ReadSession(_) => LocalError::not_found(),
        Perm::WriteSession(_) => LocalError::new("NOT_SESSION_OWNER"),
        p => LocalError::new("ROLE_FORBIDDEN").with("perm", p.name()),
    })
}

/// 成员表 + 项目团队属性 + 邀请（都在本机库里）。成员表在内存里留一份（每个请求都要查）
pub struct Members {
    store: Arc<Store>,
    cache: RwLock<Vec<Member>>,
    secret: String,
}

/// 本机签名密钥（登录 Cookie、OAuth state、每会话 MCP 令牌都用它）：第一次用时生成，只在本机库里
pub fn secret(store: &Store) -> String {
    match store.get::<String>(SECRET_KEY).ok().flatten() {
        Some(s) if s.len() >= 32 => s,
        _ => {
            let s = data_encoding::HEXLOWER.encode(&crate::util::random_bytes::<32>());
            let _ = store.set(SECRET_KEY, &s);
            s
        }
    }
}

/// 用本机密钥给一段数据签名（`purpose` 区分用途，免得一种签名被拿去冒充另一种），base64url
pub fn mac(secret: &str, purpose: &str, data: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC 接受任意长度的密钥");
    m.update(format!("{purpose}\0{data}").as_bytes());
    data_encoding::BASE64URL_NOPAD.encode(&m.finalize().into_bytes())
}

fn json_list(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}

fn to_json(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

fn member_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Member> {
    Ok(Member {
        id: r.get(0)?,
        open_id: r.get(1)?,
        name: r.get(2)?,
        avatar: r.get(3)?,
        role: Role::parse(&r.get::<_, String>(4)?).unwrap_or(Role::Viewer),
        source: Source::parse(&r.get::<_, String>(5)?),
        joined_at: r.get(6)?,
        groups: json_list(&r.get::<_, String>(7)?),
    })
}

fn invite_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Invite> {
    Ok(Invite {
        token: r.get(0)?,
        role: Role::parse(&r.get::<_, String>(1)?).unwrap_or(Role::Viewer),
        created_by: r.get(2)?,
        created_at: r.get(3)?,
        expires_at: r.get(4)?,
        used_by: r.get(5)?,
        used_at: r.get(6)?,
    })
}

/// 项目路径统一写法：去掉首尾空白和结尾的 `/`（根目录除外）
pub fn project_key(p: &str) -> String {
    let t = p.trim();
    let t = if t.len() > 1 { t.trim_end_matches(['/', '\\']) } else { t };
    t.to_string()
}

/// 成员 id 只能是这些字符（放进 Cookie、路径里不用转义）
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// 名字：去掉控制字符，最多 64 个字
fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(64).collect::<String>().trim().to_string()
}

const MEMBER_COLS: &str = "id,open_id,name,avatar,role,source,joined_at,groups";

impl Members {
    pub fn new(store: Arc<Store>) -> Arc<Self> {
        let secret = secret(&store);
        let m = Arc::new(Self { store, cache: RwLock::new(Vec::new()), secret });
        m.reload();
        // 主人一定在（v6 迁移已经插过；手动删库等情况再补一次）
        if m.get(OWNER).is_none() {
            let _ = m.store.with(|c| {
                c.execute("INSERT OR IGNORE INTO members(id, role, source, joined_at) VALUES (?1, 'admin', 'owner', ?2)", params![OWNER, crate::util::system_ms()])
            });
            m.reload();
        }
        m.migrate_created_by();
        m
    }

    fn reload(&self) {
        let rows = self
            .store
            .with(|c| {
                let mut st = c.prepare(&format!("SELECT {MEMBER_COLS} FROM members ORDER BY joined_at, id"))?;
                let rows = st.query_map([], member_row)?.collect::<rusqlite::Result<Vec<_>>>();
                rows
            })
            .unwrap_or_default();
        *lock_w(&self.cache) = rows;
    }

    /// 已有会话的 `created_by` 是操作员名字（多人协作的“记下谁开的”）：按名字对上成员，对不上的记为主人（§13.4）
    fn migrate_created_by(&self) {
        if self.store.get::<bool>(MIGRATED_BY_KEY).ok().flatten().is_some() {
            return;
        }
        let rows: Vec<(String, String)> = self
            .store
            .with(|c| {
                let mut st = c.prepare("SELECT key, value FROM kv WHERE key LIKE 'instance_by.%'")?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>();
                rows
            })
            .unwrap_or_default();
        let members = self.list();
        for (key, raw) in rows {
            let old: String = serde_json::from_str(&raw).unwrap_or_default();
            if members.iter().any(|m| m.id == old) {
                continue;
            }
            let by_name = members.iter().find(|m| !m.name.is_empty() && m.name.trim().eq_ignore_ascii_case(old.trim()));
            let id = by_name.map_or(OWNER, |m| m.id.as_str());
            let _ = self.store.set(&key, &id);
        }
        let _ = self.store.set(MIGRATED_BY_KEY, &true);
    }

    pub fn list(&self) -> Vec<Member> {
        lock_r(&self.cache).clone()
    }

    pub fn count(&self) -> usize {
        lock_r(&self.cache).len()
    }

    /// 只有一个成员：1 人团队，所有多人元素都不出现（§10）
    pub fn is_solo(&self) -> bool {
        self.count() <= 1
    }

    pub fn get(&self, id: &str) -> Option<Member> {
        lock_r(&self.cache).iter().find(|m| m.id == id).cloned()
    }

    pub fn by_open_id(&self, open_id: &str) -> Option<Member> {
        lock_r(&self.cache).iter().find(|m| m.open_id.as_deref() == Some(open_id)).cloned()
    }

    /// 机器主人（一定有）
    pub fn owner(&self) -> Member {
        self.get(OWNER).unwrap_or(Member {
            id: OWNER.into(),
            open_id: None,
            name: String::new(),
            avatar: String::new(),
            role: Role::Admin,
            source: Source::Owner,
            joined_at: 0,
            groups: vec![],
        })
    }

    /// 以主人身份（后台任务、单人时）
    pub fn owner_caller(&self) -> Caller {
        Caller { member: self.owner(), solo: self.is_solo(), via: Via::Internal }
    }

    /// 某个成员的 Caller（没有这个成员时 None）
    pub fn caller(&self, id: &str, via: Via) -> Option<Caller> {
        Some(Caller { member: self.get(id)?, solo: self.is_solo(), via })
    }

    fn insert(&self, m: &Member) -> Result<(), LocalError> {
        self.store.with(|c| {
            c.execute(
                &format!("INSERT INTO members({MEMBER_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"),
                params![m.id, m.open_id, m.name, m.avatar, m.role.as_str(), m.source.as_str(), m.joined_at, to_json(&m.groups)],
            )
        })?;
        self.reload();
        Ok(())
    }

    fn admins(&self) -> usize {
        lock_r(&self.cache).iter().filter(|m| m.role == Role::Admin).count()
    }

    /// 改角色（管理员调用）。最后一个管理员不能降级
    pub fn set_role(&self, id: &str, role: Role) -> Result<Member, LocalError> {
        let m = self.get(id).ok_or_else(LocalError::not_found)?;
        if m.role == Role::Admin && role != Role::Admin && self.admins() <= 1 {
            return Err(LocalError::new("LAST_ADMIN"));
        }
        self.store.with(|c| c.execute("UPDATE members SET role=?2 WHERE id=?1", params![id, role.as_str()]))?;
        self.reload();
        self.get(id).ok_or_else(LocalError::not_found)
    }

    /// 改名字、头像（登录时用飞书上的刷新；管理员也能改显示名）
    pub fn set_profile(&self, id: &str, name: Option<&str>, avatar: Option<&str>) -> Result<Member, LocalError> {
        let m = self.get(id).ok_or_else(LocalError::not_found)?;
        let name = name.map(clean_name).unwrap_or(m.name);
        let avatar = avatar.map(|a| a.trim().chars().take(1024).collect::<String>()).unwrap_or(m.avatar);
        self.store.with(|c| c.execute("UPDATE members SET name=?2, avatar=?3 WHERE id=?1", params![id, name, avatar]))?;
        self.reload();
        self.get(id).ok_or_else(LocalError::not_found)
    }

    /// 移除成员（管理员调用）：主人和最后一个管理员不能移除。他的登录 Cookie 下一个请求就失效；他开的会话留着（算谁的不变）
    pub fn remove(&self, id: &str) -> Result<(), LocalError> {
        let m = self.get(id).ok_or_else(LocalError::not_found)?;
        if m.is_owner() {
            return Err(LocalError::new("OWNER_CANNOT_LEAVE"));
        }
        if m.role == Role::Admin && self.admins() <= 1 {
            return Err(LocalError::new("LAST_ADMIN"));
        }
        self.store.with(|c| c.execute("DELETE FROM members WHERE id=?1", [id]))?;
        self.reload();
        // 也不再是任何项目的负责人
        for mut p in self.projects().into_iter().filter(|p| p.owners.iter().any(|o| o == id)) {
            p.owners.retain(|o| o != id);
            let _ = self.set_project(p);
        }
        Ok(())
    }

    /// 主人配好飞书（扫码建应用时绑定的那个人）：在主人身上记下他的 open_id，名字、头像有就一起记
    pub fn bind_owner(&self, open_id: &str, name: Option<&str>, avatar: Option<&str>) -> Result<Member, LocalError> {
        let owner = self.owner();
        if owner.open_id.as_deref() == Some(open_id) {
            return if name.is_some() || avatar.is_some() { self.set_profile(OWNER, name, avatar) } else { Ok(owner) };
        }
        // 这个人之前以别的方式成了成员（不太会发生）：合并到主人身上
        if let Some(other) = self.by_open_id(open_id) {
            self.store.with(|c| c.execute("DELETE FROM members WHERE id=?1", [&other.id]))?;
        }
        self.store.with(|c| c.execute("UPDATE members SET open_id=?2 WHERE id=?1", params![OWNER, open_id]))?;
        self.reload();
        self.set_profile(OWNER, name, avatar)
    }

    /// 飞书上配的绑定人和主人对不上时补上（配好飞书之后第一次用到成员时调）
    pub fn sync_owner_from_feishu(&self) {
        if self.owner().open_id.is_some() {
            return;
        }
        if let Some(id) = crate::notify::load_feishu(&self.store).and_then(|f| f.open_id).filter(|s| !s.is_empty()) {
            if let Err(e) = self.bind_owner(&id, None, None) {
                tracing::warn!(error = ?e, "成员：绑定主人的飞书身份失败");
            }
        }
    }

    /// 群成员事件、登录时查到的群：这个人在 `chats` 这些群里。在绑定群里的自动成为成员（默认协作者，§3.2）；
    /// 已经是成员的更新他所在的绑定群。不在任何绑定群里、也不是成员时返回 None。
    pub fn admit_from_groups(&self, open_id: &str, name: &str, avatar: &str, chats: &[String]) -> Option<Member> {
        let bound = self.bound_groups();
        let hits: Vec<String> = chats.iter().filter(|c| bound.contains(c)).cloned().collect();
        if let Some(m) = self.by_open_id(open_id) {
            if m.source == Source::Group && !hits.is_empty() {
                let mut g = m.groups.clone();
                for h in &hits {
                    if !g.contains(h) {
                        g.push(h.clone());
                    }
                }
                if g != m.groups {
                    let _ = self.store.with(|c| c.execute("UPDATE members SET groups=?2 WHERE id=?1", params![m.id, to_json(&g)]));
                    self.reload();
                }
            }
            return self.by_open_id(open_id);
        }
        if hits.is_empty() || !valid_id(open_id) {
            return None;
        }
        let m = Member {
            id: open_id.to_string(),
            open_id: Some(open_id.to_string()),
            name: clean_name(name),
            avatar: avatar.trim().chars().take(1024).collect(),
            role: Role::Viewer,
            source: Source::Group,
            joined_at: crate::util::system_ms(),
            groups: hits,
        };
        match self.insert(&m) {
            Ok(()) => {
                tracing::info!(member = %m.id, "成员：绑定群的群成员自动成为成员");
                Some(m)
            }
            Err(e) => {
                tracing::warn!(error = ?e, "成员：加群成员失败");
                None
            }
        }
    }

    /// 这个人退出（被移出）了某个群。因群而来的成员不在任何绑定群里了就移除（§3.2“移出群 = 下一次请求就失效”）。
    /// 返回是否移除了。邀请来的、主人不受影响
    pub fn leave_group(&self, open_id: &str, chat_id: &str) -> bool {
        let Some(m) = self.by_open_id(open_id).filter(|m| m.source == Source::Group) else { return false };
        let bound = self.bound_groups();
        let left: Vec<String> = m.groups.iter().filter(|g| g.as_str() != chat_id && bound.contains(g)).cloned().collect();
        if left.is_empty() && (m.role != Role::Admin || self.admins() > 1) {
            let _ = self.store.with(|c| c.execute("DELETE FROM members WHERE id=?1", [&m.id]));
            self.reload();
            tracing::info!(member = %m.id, "成员：不在任何绑定群里了，移除");
            return true;
        }
        let _ = self.store.with(|c| c.execute("UPDATE members SET groups=?2 WHERE id=?1", params![m.id, to_json(&left)]));
        self.reload();
        false
    }

    // ---------- 项目的团队属性 ----------

    pub fn projects(&self) -> Vec<ProjectTeam> {
        self.store
            .with(|c| {
                let mut st = c.prepare("SELECT project, owners, groups, viewer_can_edit FROM project_team ORDER BY project")?;
                let rows = st
                    .query_map([], |r| {
                        Ok(ProjectTeam {
                            project: r.get(0)?,
                            owners: json_list(&r.get::<_, String>(1)?),
                            groups: json_list(&r.get::<_, String>(2)?),
                            viewer_can_edit: r.get::<_, i64>(3)? != 0,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>();
                rows
            })
            .unwrap_or_default()
    }

    /// 一个项目的团队属性（没设过的给默认：没有负责人、没绑群、协作者不可改）
    pub fn project(&self, path: &str) -> ProjectTeam {
        let key = project_key(path);
        self.projects().into_iter().find(|p| p.project == key).unwrap_or(ProjectTeam { project: key, ..Default::default() })
    }

    /// 存一个项目的团队属性（整条替换）；全空时删掉那一行
    pub fn set_project(&self, mut p: ProjectTeam) -> Result<ProjectTeam, LocalError> {
        p.project = project_key(&p.project);
        if p.project.is_empty() {
            return Err(LocalError::invalid("project", "required"));
        }
        p.owners.retain(|o| self.get(o).is_some());
        p.owners.dedup();
        p.groups = p.groups.into_iter().map(|g| g.trim().to_string()).filter(|g| !g.is_empty() && g.len() <= 100).collect();
        p.groups.dedup();
        if p.owners.is_empty() && p.groups.is_empty() && !p.viewer_can_edit {
            self.store.with(|c| c.execute("DELETE FROM project_team WHERE project=?1", [&p.project]))?;
        } else {
            self.store.with(|c| {
                c.execute(
                    "INSERT INTO project_team(project, owners, groups, viewer_can_edit) VALUES (?1,?2,?3,?4)
                     ON CONFLICT(project) DO UPDATE SET owners=excluded.owners, groups=excluded.groups, viewer_can_edit=excluded.viewer_can_edit",
                    params![p.project, to_json(&p.owners), to_json(&p.groups), p.viewer_can_edit as i64],
                )
            })?;
        }
        Ok(p)
    }

    /// 把群绑到项目上（一个群只绑一个项目：先从别的项目上解开）
    pub fn bind_group(&self, project: &str, chat_id: &str) -> Result<ProjectTeam, LocalError> {
        self.unbind_group(chat_id)?;
        let mut p = self.project(project);
        p.groups.push(chat_id.to_string());
        self.set_project(p)
    }

    /// 解绑一个群（不在任何项目上了）。因这个群而来的成员不移除，等群成员事件 / 下次登录再判
    pub fn unbind_group(&self, chat_id: &str) -> Result<(), LocalError> {
        for mut p in self.projects().into_iter().filter(|p| p.groups.iter().any(|g| g == chat_id)) {
            p.groups.retain(|g| g != chat_id);
            self.set_project(p)?;
        }
        Ok(())
    }

    /// 所有项目绑定的群
    pub fn bound_groups(&self) -> Vec<String> {
        let mut v: Vec<String> = self.projects().into_iter().flat_map(|p| p.groups).collect();
        v.sort();
        v.dedup();
        v
    }

    /// 这个群绑在哪个项目上
    pub fn project_of_group(&self, chat_id: &str) -> Option<ProjectTeam> {
        self.projects().into_iter().find(|p| p.groups.iter().any(|g| g == chat_id))
    }

    pub fn is_project_owner(&self, member_id: &str, path: &str) -> bool {
        self.project(path).owners.iter().any(|o| o == member_id)
    }

    // ---------- 邀请链接 ----------

    /// 新建一条一次性邀请（`ttl_ms` 收在 1 小时到 30 天之间）
    pub fn create_invite(&self, role: Role, by: &str, ttl_ms: i64) -> Result<Invite, LocalError> {
        let now = crate::util::system_ms();
        let inv = Invite {
            token: data_encoding::HEXLOWER.encode(&crate::util::random_bytes::<16>()),
            role,
            created_by: by.to_string(),
            created_at: now,
            expires_at: now + ttl_ms.clamp(3600 * 1000, 30 * 24 * 3600 * 1000),
            used_by: None,
            used_at: None,
        };
        self.store.with(|c| {
            c.execute(
                "INSERT INTO member_invites(token, role, created_by, created_at, expires_at) VALUES (?1,?2,?3,?4,?5)",
                params![inv.token, inv.role.as_str(), inv.created_by, inv.created_at, inv.expires_at],
            )
        })?;
        Ok(inv)
    }

    /// 还能用的邀请（顺手清掉过期 / 用过 7 天以上的）
    pub fn invites(&self) -> Vec<Invite> {
        let now = crate::util::system_ms();
        let _ = self.store.with(|c| c.execute("DELETE FROM member_invites WHERE expires_at < ?1", [now - 7 * 24 * 3600 * 1000]));
        self.store
            .with(|c| {
                let mut st = c.prepare("SELECT token, role, created_by, created_at, expires_at, used_by, used_at FROM member_invites ORDER BY created_at DESC")?;
                let rows = st.query_map([], invite_row)?.collect::<rusqlite::Result<Vec<_>>>();
                rows
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i.usable(now))
            .collect()
    }

    pub fn invite(&self, token: &str) -> Option<Invite> {
        self.store
            .with(|c| {
                c.query_row("SELECT token, role, created_by, created_at, expires_at, used_by, used_at FROM member_invites WHERE token=?1", [token], invite_row)
                    .optional()
            })
            .ok()
            .flatten()
    }

    pub fn revoke_invite(&self, token: &str) -> Result<(), LocalError> {
        self.store.with(|c| c.execute("DELETE FROM member_invites WHERE token=?1", [token]))?;
        Ok(())
    }

    /// 用邀请加入（飞书登录后）。已经是成员的不改角色，邀请也不算用掉
    pub fn use_invite(&self, token: &str, open_id: &str, name: &str, avatar: &str) -> Result<Member, LocalError> {
        if let Some(m) = self.by_open_id(open_id) {
            return Ok(m);
        }
        let now = crate::util::system_ms();
        let inv = self.invite(token).filter(|i| i.usable(now)).ok_or_else(|| LocalError::new("INVITE_INVALID"))?;
        if !valid_id(open_id) {
            return Err(LocalError::invalid("open_id", "format"));
        }
        let used = self.store.with(|c| {
            c.execute("UPDATE member_invites SET used_by=?2, used_at=?3 WHERE token=?1 AND used_by IS NULL", params![token, open_id, now])
        })?;
        if used == 0 {
            return Err(LocalError::new("INVITE_INVALID"));
        }
        let m = Member {
            id: open_id.to_string(),
            open_id: Some(open_id.to_string()),
            name: clean_name(name),
            avatar: avatar.trim().chars().take(1024).collect(),
            role: inv.role,
            source: Source::Invite,
            joined_at: now,
            groups: vec![],
        };
        self.insert(&m)?;
        tracing::info!(member = %m.id, role = m.role.as_str(), "成员：用邀请链接加入");
        Ok(m)
    }

    // ---------- 登录 Cookie ----------

    fn sign(&self, salt: &str, id: &str, exp: i64) -> String {
        mac(&self.secret, "ll_member", &format!("{salt}\0{id}\0{exp}"))
    }

    /// 用本机密钥签名（OAuth state 等）
    pub fn mac(&self, purpose: &str, data: &str) -> String {
        mac(&self.secret, purpose, data)
    }

    /// 发给浏览器的 Cookie 值：`<成员 id>.<到期秒>.<签名>`。`salt` 是访问码派生的值（换访问码旧 Cookie 全部失效）
    pub fn issue_cookie(&self, id: &str, salt: &str) -> String {
        let exp = crate::util::system_ms() / 1000 + COOKIE_TTL_SECS;
        format!("{id}.{exp}.{}", self.sign(salt, id, exp))
    }

    /// 验 Cookie：签名对、没过期、成员还在，返回成员
    pub fn check_cookie(&self, value: &str, salt: &str) -> Option<Member> {
        let mut it = value.rsplitn(3, '.');
        let (sig, exp, id) = (it.next()?, it.next()?, it.next()?);
        let exp: i64 = exp.parse().ok()?;
        if !valid_id(id) || exp < crate::util::system_ms() / 1000 {
            return None;
        }
        if !crate::gateway::ct_eq(sig, &self.sign(salt, id, exp)) {
            return None;
        }
        self.get(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members() -> Arc<Members> {
        Members::new(Arc::new(Store::memory().unwrap()))
    }

    fn admit(m: &Members, open_id: &str, chats: &[&str]) -> Option<Member> {
        let chats: Vec<String> = chats.iter().map(|s| s.to_string()).collect();
        m.admit_from_groups(open_id, "名字", "", &chats)
    }

    #[test]
    fn owner_is_first_admin_and_solo() {
        let m = members();
        assert!(m.is_solo());
        let o = m.owner();
        assert_eq!((o.id.as_str(), o.role, o.source), (OWNER, Role::Admin, Source::Owner));
        // 最后一个管理员不能降级、主人不能移除
        assert_eq!(m.set_role(OWNER, Role::Member).unwrap_err().code, "LAST_ADMIN");
        assert_eq!(m.remove(OWNER).unwrap_err().code, "OWNER_CANNOT_LEAVE");
        m.bind_owner("ou_boss", Some("老板"), None).unwrap();
        assert_eq!(m.by_open_id("ou_boss").unwrap().id, OWNER);
        assert_eq!(m.owner().name, "老板");
    }

    #[test]
    fn groups_admit_and_leave() {
        let m = members();
        assert!(admit(&m, "ou_a", &["oc_1"]).is_none(), "没绑定的群不收人");
        m.bind_group("/work/app/", "oc_1").unwrap();
        assert_eq!(m.project("/work/app").groups, vec!["oc_1"]);
        let a = admit(&m, "ou_a", &["oc_1", "oc_9"]).unwrap();
        assert_eq!((a.role, a.source, a.groups.clone()), (Role::Viewer, Source::Group, vec!["oc_1".to_string()]));
        assert!(!m.is_solo());
        // 同一个群绑到别的项目：从原项目上解开
        m.bind_group("/work/doc", "oc_1").unwrap();
        assert!(m.project("/work/app").groups.is_empty());
        assert_eq!(m.project_of_group("oc_1").unwrap().project, "/work/doc");
        assert!(m.leave_group("ou_a", "oc_1"));
        assert!(m.get("ou_a").is_none() && m.is_solo());
    }

    #[test]
    fn invites_are_one_time() {
        let m = members();
        let inv = m.create_invite(Role::Member, OWNER, INVITE_TTL_MS).unwrap();
        assert_eq!(m.invites().len(), 1);
        let b = m.use_invite(&inv.token, "ou_b", "小 B", "https://x/a.png").unwrap();
        assert_eq!((b.role, b.source), (Role::Member, Source::Invite));
        assert!(m.invites().is_empty());
        assert_eq!(m.use_invite(&inv.token, "ou_c", "C", "").unwrap_err().code, "INVITE_INVALID");
        // 已经是成员的再点链接：原样返回
        assert_eq!(m.use_invite("nope", "ou_b", "", "").unwrap().id, "ou_b");
        m.set_role("ou_b", Role::Admin).unwrap();
        m.set_role(OWNER, Role::Member).unwrap();
        assert_eq!(m.set_role("ou_b", Role::Viewer).unwrap_err().code, "LAST_ADMIN");
        m.set_role(OWNER, Role::Admin).unwrap();
        // 项目负责人：移除成员时一起去掉
        m.set_project(ProjectTeam { project: "/p".into(), owners: vec!["ou_b".into(), "ghost".into()], ..Default::default() }).unwrap();
        assert_eq!(m.project("/p").owners, vec!["ou_b"]);
        assert!(m.is_project_owner("ou_b", "/p/"));
        m.remove("ou_b").unwrap();
        assert!(m.projects().is_empty());
    }

    #[test]
    fn cookies() {
        let m = members();
        let c = m.issue_cookie(OWNER, "salt");
        assert_eq!(m.check_cookie(&c, "salt").unwrap().id, OWNER);
        assert!(m.check_cookie(&c, "other-salt").is_none(), "换访问码后失效");
        assert!(m.check_cookie(&c.replace("owner.", "ou_x."), "salt").is_none());
        let inv = m.create_invite(Role::Viewer, OWNER, INVITE_TTL_MS).unwrap();
        m.use_invite(&inv.token, "ou_v", "V", "").unwrap();
        let v = m.issue_cookie("ou_v", "s");
        assert!(m.check_cookie(&v, "s").is_some());
        m.remove("ou_v").unwrap();
        assert!(m.check_cookie(&v, "s").is_none(), "移除成员后失效");
        let expired = format!("owner.1.{}", m.sign("s", OWNER, 1));
        assert!(m.check_cookie(&expired, "s").is_none());
    }

    #[test]
    fn created_by_names_migrate_to_member_ids() {
        let store = Arc::new(Store::memory().unwrap());
        store.set("instance_by.aaaa2222", &"小王").unwrap();
        store.set("instance_by.bbbb3333", &"owner").unwrap();
        let m = Members::new(store.clone());
        assert_eq!(store.get::<String>("instance_by.aaaa2222").unwrap().as_deref(), Some(OWNER));
        assert_eq!(store.get::<String>("instance_by.bbbb3333").unwrap().as_deref(), Some(OWNER));
        // 只做一次
        store.set("instance_by.cccc4444", &"别人").unwrap();
        drop(m);
        Members::new(store.clone());
        assert_eq!(store.get::<String>("instance_by.cccc4444").unwrap().as_deref(), Some("别人"));
    }
}

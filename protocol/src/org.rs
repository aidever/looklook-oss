//! 云端组织、团队与共享节点协议定义（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md）。
//!
//! 客户端与服务端共用同一份角色、节点形态与短期能力票据（`ActorCap`）契约，
//! 彻底取代旧版客户端自签的 `ll_member` Cookie。

use std::collections::BTreeMap;

use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::signing::{b64, b64_decode, sign, verify};

/// 节点/代理请求携带的云端成员身份票据头。
pub const ACTOR_CAP_HEADER: &str = "x-ll-actor-cap";
pub const ACTOR_CAP_VERSION: u8 = 1;
/// 票据最长有效期：5 分钟（成员被移出或降权后即时停止新签发并触发 push_revoke）。
pub const ACTOR_CAP_TTL_MS: i64 = 300_000;
/// 客户端校验 `exp` 时允许的时钟误差。
pub const ACTOR_CAP_LEEWAY_MS: i64 = 30_000;

/// 组织级角色（从小到大排，管账单、成员目录、共享云机池与组织资产）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgRole {
    Member,
    Admin,
    Owner,
}

impl OrgRole {
    pub fn as_str(self) -> &'static str {
        match self {
            OrgRole::Member => "member",
            OrgRole::Admin => "admin",
            OrgRole::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "member" => Some(OrgRole::Member),
            "admin" => Some(OrgRole::Admin),
            "owner" => Some(OrgRole::Owner),
            _ => None,
        }
    }
}

/// 团队级角色（从小到大排，管项目、任务、共享云机使用与只读问答）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    Viewer,
    Member,
    Admin,
}

impl TeamRole {
    pub fn as_str(self) -> &'static str {
        match self {
            TeamRole::Viewer => "viewer",
            TeamRole::Member => "member",
            TeamRole::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "viewer" => Some(TeamRole::Viewer),
            "member" => Some(TeamRole::Member),
            "admin" => Some(TeamRole::Admin),
            _ => None,
        }
    }
}

/// 计算节点归属形态：个人独享机（队友绝对零入站）或组织共享云机池。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeAccessMode {
    #[default]
    Exclusive,
    Shared,
}

impl NodeAccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeAccessMode::Exclusive => "exclusive",
            NodeAccessMode::Shared => "shared",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "exclusive" => Some(NodeAccessMode::Exclusive),
            "shared" => Some(NodeAccessMode::Shared),
            _ => None,
        }
    }
}

/// 执行隔离形态：只保留本机原生与 Docker 容器两种形态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeIsolationMode {
    #[default]
    Native,
    Docker,
}

impl NodeIsolationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeIsolationMode::Native => "native",
            NodeIsolationMode::Docker => "docker",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "native" => Some(NodeIsolationMode::Native),
            "docker" => Some(NodeIsolationMode::Docker),
            _ => None,
        }
    }
}

/// 平台 Ed25519 签发的短期成员能力票据：`base64url(json).base64url(Ed25519(json))`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorCap {
    pub v: u8,
    pub kid: String,
    pub org_id: String,
    pub team_id: String,
    pub user_id: String,
    pub role: TeamRole,
    /// 目标节点 public_id，节点验签时校验等于自己。
    pub dev: String,
    pub iat: i64,
    pub exp: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorCapError {
    Malformed,
    UnknownKey,
    BadSignature,
    WrongVersion,
    Expired,
    WrongDevice,
    WrongOrg,
}

pub fn encode_actor_cap(key: &SigningKey, cap: &ActorCap) -> String {
    let json = serde_json::to_string(cap).expect("actor cap serializes");
    format!("{}.{}", b64(json.as_bytes()), sign(key, &json))
}

/// 共享云机或服务端校验 `ActorCap`：验签名、版本、有效期、目标节点与所属组织。
pub fn verify_actor_cap(
    token: &str,
    key_for: impl Fn(&str) -> Option<VerifyingKey>,
    expected_device: &str,
    expected_org: Option<&str>,
    now_ms: i64,
) -> Result<ActorCap, ActorCapError> {
    let (p, s) = token.split_once('.').ok_or(ActorCapError::Malformed)?;
    let json = String::from_utf8(b64_decode(p).ok_or(ActorCapError::Malformed)?).map_err(|_| ActorCapError::Malformed)?;
    let cap: ActorCap = serde_json::from_str(&json).map_err(|_| ActorCapError::Malformed)?;
    let key = key_for(&cap.kid).ok_or(ActorCapError::UnknownKey)?;
    if !verify(&key, &json, s) {
        return Err(ActorCapError::BadSignature);
    }
    if cap.v != ACTOR_CAP_VERSION {
        return Err(ActorCapError::WrongVersion);
    }
    if cap.exp < cap.iat
        || cap.exp.saturating_sub(cap.iat) > ACTOR_CAP_TTL_MS
        || cap.iat > now_ms.saturating_add(ACTOR_CAP_LEEWAY_MS)
    {
        return Err(ActorCapError::Malformed);
    }
    if cap.exp.saturating_add(ACTOR_CAP_LEEWAY_MS) < now_ms {
        return Err(ActorCapError::Expired);
    }
    if !expected_device.is_empty() && cap.dev != expected_device {
        return Err(ActorCapError::WrongDevice);
    }
    if let Some(org) = expected_org {
        if cap.org_id != org {
            return Err(ActorCapError::WrongOrg);
        }
    }
    Ok(cap)
}

/// 节点能力与运行画像（登录与心跳上报）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSpec {
    #[serde(default)]
    pub access_mode: NodeAccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default)]
    pub isolation: NodeIsolationMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running_runs: Vec<String>,
}

/// 服务端下发给执行节点的任务派发载荷（模型主 Key 永不落节点，仅下发短期 `llm_token`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDispatch {
    pub run_id: String,
    pub org_id: String,
    pub team_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub engine: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_token: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_cap_roundtrip() {
        let k = SigningKey::from_bytes(&[7u8; 32]);
        let vk = k.verifying_key();
        let cap = ActorCap {
            v: ACTOR_CAP_VERSION,
            kid: "p1".into(),
            org_id: "org-1".into(),
            team_id: "tm-1".into(),
            user_id: "42".into(),
            role: TeamRole::Member,
            dev: "dev-1".into(),
            iat: 1000,
            exp: 1000 + ACTOR_CAP_TTL_MS,
        };
        let tok = encode_actor_cap(&k, &cap);
        assert_eq!(verify_actor_cap(&tok, |id| (id == "p1").then_some(vk), "dev-1", Some("org-1"), 2000), Ok(cap.clone()));
        assert_eq!(verify_actor_cap(&tok, |_| Some(vk), "dev-2", Some("org-1"), 2000), Err(ActorCapError::WrongDevice));
        assert_eq!(verify_actor_cap(&tok, |_| Some(vk), "dev-1", Some("org-2"), 2000), Err(ActorCapError::WrongOrg));
        assert_eq!(verify_actor_cap(&tok, |_| Some(vk), "dev-1", Some("org-1"), 1000 + ACTOR_CAP_TTL_MS + ACTOR_CAP_LEEWAY_MS + 1), Err(ActorCapError::Expired));
    }

    #[test]
    fn role_ordering() {
        assert!(OrgRole::Member < OrgRole::Admin && OrgRole::Admin < OrgRole::Owner);
        assert!(TeamRole::Viewer < TeamRole::Member && TeamRole::Member < TeamRole::Admin);
    }
}

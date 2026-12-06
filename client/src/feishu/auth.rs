//! 用飞书认人（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §3.1）。机器上配好的那个飞书自建应用同时用来登录：
//!
//! - **在飞书里打开**（群标签页、工作台、卡片按钮）：网页应用免登，页面调 `tt.requestAccess` 拿 code，后端换 `user_access_token`；
//! - **普通浏览器**：飞书网页授权（跳到飞书 → 回调本机 `/__looklook/feishu/callback`）。
//!
//! 两种拿到的 code 都在这里换成用户身份（`authen/v2/oauth/token` + `authen/v1/user_info`），再按 [`admit`] 决定是谁：
//! 已经是成员的就是他；是配飞书时绑定的那个人就是主人；带着邀请就按邀请加入；在绑定群里的自动成为协作者；都不是就拒绝。
//! HTTP 入口（登录页、回调、Cookie）在 `gateway/members_api.rs`。

use anyhow::{anyhow, Result};
use serde_json::{json, Value};

use super::{Api, ApiError};
use crate::error::LocalError;
use crate::members::{Member, Members};

/// 飞书上的这个人
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserInfo {
    pub open_id: String,
    pub name: String,
    pub avatar: String,
}

/// 查询串里的值：只留字母数字和 `-_.~`，其余按字节 `%XX`
pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// 网页授权的跳转地址（用户在飞书页面上点同意后回到 `redirect_uri?code=…&state=…`）
pub fn authorize_url(domain: &str, app_id: &str, redirect_uri: &str, state: &str) -> String {
    format!(
        "{}/open-apis/authen/v1/authorize?client_id={}&app_id={}&response_type=code&redirect_uri={}&state={}",
        super::base(domain),
        enc(app_id),
        enc(app_id),
        enc(redirect_uri),
        enc(state)
    )
}

impl Api {
    /// code 换 `user_access_token`（OAuth 2.0 v2）。网页授权要带同一个 `redirect_uri`；免登（`tt.requestAccess`）的不带
    pub async fn user_token(&self, code: &str, redirect_uri: Option<&str>) -> Result<String> {
        let mut body = json!({ "grant_type": "authorization_code", "client_id": self.app_id, "client_secret": self.app_secret, "code": code });
        if let Some(r) = redirect_uri {
            body["redirect_uri"] = json!(r);
        }
        let v: Value = self
            .http
            .post(format!("{}/open-apis/authen/v2/oauth/token", self.base))
            .timeout(std::time::Duration::from_secs(10))
            .json(&body)
            .send()
            .await?
            .json()
            .await?;
        let code = v["code"].as_i64().unwrap_or(-1);
        if code != 0 {
            let msg = v["error_description"].as_str().or(v["msg"].as_str()).unwrap_or_default();
            return Err(ApiError { code, msg: msg.into() }.into());
        }
        v["access_token"].as_str().filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| anyhow!("没有 access_token"))
    }

    /// 用 `user_access_token` 取这个人是谁
    pub async fn user_info(&self, user_token: &str) -> Result<UserInfo> {
        let v: Value = self
            .http
            .get(format!("{}/open-apis/authen/v1/user_info", self.base))
            .bearer_auth(user_token)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await?
            .json()
            .await?;
        let code = v["code"].as_i64().unwrap_or(-1);
        if code != 0 {
            return Err(ApiError { code, msg: v["msg"].as_str().unwrap_or_default().into() }.into());
        }
        let d = &v["data"];
        let open_id = d["open_id"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("没有 open_id"))?.to_string();
        let avatar = d["avatar_thumb"].as_str().or(d["avatar_url"].as_str()).unwrap_or_default().to_string();
        Ok(UserInfo { open_id, name: d["name"].as_str().unwrap_or_default().to_string(), avatar })
    }

    /// 群里所有人的 open_id（机器人要在群里；最多翻 20 页 × 100 人）
    pub async fn chat_member_ids(&self, chat_id: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut page = String::new();
        for _ in 0..20 {
            let mut path = format!("/open-apis/im/v1/chats/{chat_id}/members?member_id_type=open_id&page_size=100");
            if !page.is_empty() {
                path.push_str(&format!("&page_token={page}"));
            }
            let d = self.call(reqwest::Method::GET, &path, &Value::Null).await?;
            out.extend(d["items"].as_array().into_iter().flatten().filter_map(|m| m["member_id"].as_str().map(str::to_string)));
            match d["page_token"].as_str().filter(|t| !t.is_empty() && d["has_more"].as_bool() == Some(true)) {
                Some(t) => page = t.to_string(),
                None => break,
            }
        }
        Ok(out)
    }
}

/// 决定登录的人是谁（不联网的部分）：
/// 1. 已经是成员（含主人绑定过的 open_id）→ 刷新名字头像；
/// 2. 是配飞书时绑定的那个人（`owner_open_id`）→ 主人；
/// 3. 带着邀请 → 按邀请加入；
/// 4. 在绑定群里（`in_groups` 是这个人所在的绑定群）→ 协作者；
/// 5. 都不是 → `NOT_A_MEMBER`。
pub fn admit(members: &Members, owner_open_id: Option<&str>, info: &UserInfo, invite: Option<&str>, in_groups: &[String]) -> Result<Member, LocalError> {
    let refresh = |m: Member| members.set_profile(&m.id, (!info.name.is_empty()).then_some(info.name.as_str()), (!info.avatar.is_empty()).then_some(info.avatar.as_str()));
    if let Some(m) = members.by_open_id(&info.open_id) {
        return refresh(m);
    }
    if owner_open_id == Some(info.open_id.as_str()) {
        return members.bind_owner(&info.open_id, Some(&info.name), Some(&info.avatar));
    }
    if let Some(t) = invite.filter(|t| !t.is_empty()) {
        return members.use_invite(t, &info.open_id, &info.name, &info.avatar);
    }
    members.admit_from_groups(&info.open_id, &info.name, &info.avatar, in_groups).ok_or_else(|| LocalError::new("NOT_A_MEMBER"))
}

/// 一次登录：code 换身份，查绑定群（只有不是成员、没带邀请时才查），按 [`admit`] 定是谁
pub async fn login(app: &crate::gateway::App, code: &str, redirect_uri: Option<&str>, invite: Option<&str>) -> Result<Member, LocalError> {
    let f = crate::notify::load_feishu(&app.store).ok_or_else(|| LocalError::new("FEISHU_NOT_CONFIGURED"))?;
    let api = app.notify.api(&f);
    let failed = |e: anyhow::Error| {
        tracing::warn!(error = ?e, "飞书登录：换身份失败");
        LocalError::new("FEISHU_LOGIN_FAILED").with("msg", e.to_string())
    };
    let token = api.user_token(code, redirect_uri).await.map_err(failed)?;
    let info = api.user_info(&token).await.map_err(failed)?;
    app.members.sync_owner_from_feishu();
    let owner = f.open_id.as_deref().filter(|s| !s.is_empty());
    let known = app.members.by_open_id(&info.open_id).is_some() || owner == Some(info.open_id.as_str()) || invite.is_some_and(|t| !t.is_empty());
    let mut in_groups = Vec::new();
    if !known {
        for chat in app.members.bound_groups() {
            match api.chat_member_ids(&chat).await {
                Ok(ids) if ids.iter().any(|i| *i == info.open_id) => in_groups.push(chat),
                Ok(_) => {}
                Err(e) => tracing::warn!(chat, error = ?e, "飞书登录：查群成员失败"),
            }
        }
    }
    let m = admit(&app.members, owner, &info, invite, &in_groups)?;
    tracing::info!(member = %m.id, role = m.role.as_str(), "飞书登录");
    Ok(m)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::members::{Role, OWNER};
    use crate::store::Store;

    fn info(id: &str) -> UserInfo {
        UserInfo { open_id: id.into(), name: format!("名{id}"), avatar: String::new() }
    }

    #[test]
    fn who_logs_in() {
        let m = Members::new(Arc::new(Store::memory().unwrap()));
        assert_eq!(admit(&m, Some("ou_boss"), &info("ou_x"), None, &[]).unwrap_err().code, "NOT_A_MEMBER");
        assert_eq!(admit(&m, Some("ou_boss"), &info("ou_boss"), None, &[]).unwrap().id, OWNER);
        assert_eq!(m.owner().name, "名ou_boss");
        m.bind_group("/p", "oc_1").unwrap();
        let g = admit(&m, Some("ou_boss"), &info("ou_g"), None, &["oc_1".into()]).unwrap();
        assert_eq!((g.id.as_str(), g.role), ("ou_g", Role::Viewer));
        let inv = m.create_invite(Role::Member, OWNER, crate::members::INVITE_TTL_MS).unwrap();
        assert_eq!(admit(&m, None, &info("ou_i"), Some(&inv.token), &[]).unwrap().role, Role::Member);
        // 已经是成员：再登录只刷新资料
        assert_eq!(admit(&m, None, &UserInfo { name: "新名字".into(), ..info("ou_i") }, None, &[]).unwrap().name, "新名字");
    }

    #[test]
    fn authorize_url_is_encoded() {
        let u = authorize_url("feishu", "cli_a", "https://x.example.com/__looklook/feishu/callback", "a.b");
        assert!(u.contains("/open-apis/authen/v1/authorize?client_id=cli_a&app_id=cli_a&response_type=code&redirect_uri=https%3A%2F%2Fx.example.com%2F__looklook%2Ffeishu%2Fcallback&state=a.b"));
    }

    #[tokio::test]
    async fn code_to_user_and_group_members() {
        let fake = crate::feishu::fake::Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let t = api.user_token("abc", Some("https://h/cb")).await.unwrap();
        assert_eq!(t, "u-abc");
        let u = api.user_info(&t).await.unwrap();
        assert_eq!((u.open_id.as_str(), u.name.as_str()), ("ou_abc", "名abc"));
        assert_eq!(api.chat_member_ids("oc_1").await.unwrap(), vec!["ou_grp".to_string(), "ou_abc".to_string()]);
        let body = fake.reqs().into_iter().find(|r| r.path.contains("/oauth/token")).unwrap().json();
        assert_eq!((body["client_id"].as_str(), body["redirect_uri"].as_str()), (Some("cli_a"), Some("https://h/cb")));
    }
}

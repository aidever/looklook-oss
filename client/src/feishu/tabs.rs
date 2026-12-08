//! 飞书群标签页（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §3.3）：
//! 绑定项目时给群顶部加一个 URL 标签页（指向项目页，经飞书免登进入），解绑时按记下的 `tab_id` 删掉。

use std::path::Path;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{auth, Api};

/// 群里的一个标签页
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTab {
    pub tab_id: String,
    #[serde(default)]
    pub tab_name: String,
    #[serde(default)]
    pub tab_type: String,
    #[serde(default)]
    pub url: String,
}

impl ChatTab {
    fn from_value(v: &Value) -> Option<Self> {
        let tab_id = v["tab_id"].as_str().filter(|s| !s.is_empty())?.to_string();
        let tab_name = v["tab_name"].as_str().unwrap_or_default().to_string();
        let tab_type = v["tab_type"].as_str().unwrap_or_default().to_string();
        let url = v["tab_content"]["url"].as_str().unwrap_or_default().to_string();
        Some(Self { tab_id, tab_name, tab_type, url })
    }
}

/// 项目目录的标签名（取目录最后一段，截短到 30 字；取不到时用 LookLook）
pub fn project_tab_name(project: &str) -> String {
    let trimmed = project.trim().trim_end_matches(['/', '\\']);
    let base = Path::new(trimmed).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name: String = base.trim().chars().take(30).collect();
    if name.is_empty() { "LookLook".into() } else { name }
}

/// 群标签页指向的免登地址：`<base_url>/__looklook/feishu/login?next=/project?w=<encoded_project>`，
/// `dev` 非空时再带 `&ll_dev=<本机 id>`（主人有几台电脑时主服务据此把成员送到这台）
pub fn project_tab_url(base_url: &str, project: &str, dev: &str) -> String {
    let pin = if dev.is_empty() { String::new() } else { format!("&ll_dev={}", auth::enc(dev)) };
    format!("{}/__looklook/feishu/login?next=/project?w={}{pin}", base_url.trim_end_matches('/'), auth::enc(project))
}

impl Api {
    /// 给群加一个 URL 标签页，返回新建的标签页（含 `tab_id`）
    pub async fn create_chat_tab(&self, chat_id: &str, name: &str, url: &str) -> Result<ChatTab> {
        let body = json!({
            "chat_tabs": [{
                "tab_name": name,
                "tab_type": "url",
                "tab_content": { "url": url },
            }]
        });
        let d = self.call(reqwest::Method::POST, &format!("/open-apis/im/v1/chats/{chat_id}/chat_tabs"), &body).await?;
        d["chat_tabs"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(ChatTab::from_value)
            .ok_or_else(|| anyhow!("创建群标签页没有返回 tab_id"))
    }

    /// 删除群里指定的标签页
    pub async fn delete_chat_tabs(&self, chat_id: &str, tab_ids: &[&str]) -> Result<()> {
        if tab_ids.is_empty() {
            return Ok(());
        }
        let body = json!({ "tab_ids": tab_ids });
        self.call(reqwest::Method::DELETE, &format!("/open-apis/im/v1/chats/{chat_id}/chat_tabs/delete_tabs"), &body).await.map(drop)
    }

    /// 列出群里所有标签页
    pub async fn list_chat_tabs(&self, chat_id: &str) -> Result<Vec<ChatTab>> {
        let d = self.call(reqwest::Method::GET, &format!("/open-apis/im/v1/chats/{chat_id}/chat_tabs/list_tabs"), &Value::Null).await?;
        Ok(d["chat_tabs"].as_array().into_iter().flatten().filter_map(ChatTab::from_value).collect())
    }

    /// 绑定项目时一步建好项目标签页（名字 = 目录名，地址 = 免登进项目页）
    pub async fn bind_project_tab(&self, chat_id: &str, base_url: &str, project: &str, dev: &str) -> Result<ChatTab> {
        let name = project_tab_name(project);
        let url = project_tab_url(base_url, project, dev);
        self.create_chat_tab(chat_id, &name, &url).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feishu::fake::Fake;

    #[test]
    fn tab_name_and_url() {
        assert_eq!(project_tab_name("/root/workspace/my-proj/"), "my-proj");
        assert_eq!(project_tab_name(""), "LookLook");
        assert_eq!(
            project_tab_url("https://team.example.com/", "/srv/my proj", ""),
            "https://team.example.com/__looklook/feishu/login?next=/project?w=%2Fsrv%2Fmy%20proj"
        );
    }

    #[tokio::test]
    async fn create_list_delete_tabs() {
        let fake = Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");

        assert!(api.list_chat_tabs("oc_group").await.unwrap().is_empty());

        let created = api.bind_project_tab("oc_group", "https://u.r1.looklook.app", "/work/alpha", "dev1").await.unwrap();
        assert!(!created.tab_id.is_empty());
        assert_eq!(created.tab_name, "alpha");
        assert_eq!(created.tab_type, "url");
        assert_eq!(created.url, "https://u.r1.looklook.app/__looklook/feishu/login?next=/project?w=%2Fwork%2Falpha&ll_dev=dev1");

        let listed = api.list_chat_tabs("oc_group").await.unwrap();
        assert_eq!(listed, vec![created.clone()]);

        api.delete_chat_tabs("oc_group", &[created.tab_id.as_str()]).await.unwrap();
        assert!(api.list_chat_tabs("oc_group").await.unwrap().is_empty());
    }
}

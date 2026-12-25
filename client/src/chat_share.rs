//! 会话实时只读分享（`/s/chat/{token}`）：
//! - 仅支持实时围观模式（不落盘静态快照），每次打开动态拉取该会话的最新内容并通过 SSE 实时推送。
//! - 支持可选有效期（`ttl_hours`）与是否展示工具执行过程（`include_tools`），随时可撤销。

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::LocalError;
use crate::store::Store;

type R<T> = Result<T, LocalError>;

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    #[default]
    Original,
    Translated,
    Bilingual,
}

impl DisplayMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Translated => "translated",
            Self::Bilingual => "bilingual",
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ShareDisplay {
    pub display_mode: DisplayMode,
    pub user_lang: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatShare {
    pub token: String,
    pub instance_id: String,
    pub title: String,
    pub agent: String,
    pub include_tools: bool,
    #[serde(flatten)]
    pub display: ShareDisplay,
    pub created_by: String,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl ChatShare {
    // SSE 已在建立时加载过链接，不必为每条状态事件重复检查表结构。
    pub(crate) fn still_active(&self, store: &Store) -> bool {
        store.with(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_shares WHERE token=?1 AND instance_id=?2 AND (expires_at IS NULL OR expires_at>?3))",
                params![self.token, self.instance_id, crate::util::system_ms()], |r| r.get::<_, bool>(0),
            )
        }).unwrap_or(false)
    }

    pub fn is_expired_at(&self, now_ms: i64) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now_ms)
    }
}

pub fn ensure_tables(store: &Store) -> R<()> {
    store
        .with(|c| {
            c.execute_batch(
                "CREATE TABLE IF NOT EXISTS chat_shares (
                    token         TEXT PRIMARY KEY,
                    instance_id   TEXT NOT NULL,
                    title         TEXT NOT NULL DEFAULT '',
                    agent         TEXT NOT NULL DEFAULT '',
                    include_tools INTEGER NOT NULL DEFAULT 1,
                    created_by    TEXT NOT NULL,
                    created_at    INTEGER NOT NULL,
                    expires_at    INTEGER,
                    display_mode  TEXT NOT NULL DEFAULT 'original',
                    user_lang     TEXT NOT NULL DEFAULT ''
                 );
                 CREATE INDEX IF NOT EXISTS idx_chat_shares_instance ON chat_shares(instance_id);",
            )?;
            // 旧库就地升级，已有 token 永远不继承当前翻译偏好。
            for (name, sql) in [
                ("display_mode", "ALTER TABLE chat_shares ADD COLUMN display_mode TEXT NOT NULL DEFAULT 'original'"),
                ("user_lang", "ALTER TABLE chat_shares ADD COLUMN user_lang TEXT NOT NULL DEFAULT ''"),
            ] {
                let exists: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('chat_shares') WHERE name=?1)",
                    [name], |r| r.get(0),
                )?;
                if !exists {
                    c.execute_batch(sql)?;
                }
            }
            Ok(())
        })
        .map_err(LocalError::from)
}

fn row_to_share(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChatShare> {
    Ok(ChatShare {
        token: r.get(0)?,
        instance_id: r.get(1)?,
        title: r.get(2)?,
        agent: r.get(3)?,
        include_tools: r.get::<_, i64>(4)? != 0,
        created_by: r.get(5)?,
        created_at: r.get(6)?,
        expires_at: r.get(7)?,
        display: ShareDisplay {
            display_mode: match r.get::<_, String>(8)?.as_str() {
                "translated" => DisplayMode::Translated,
                "bilingual" => DisplayMode::Bilingual,
                _ => DisplayMode::Original,
            },
            user_lang: r.get(9)?,
        },
    })
}

/// 创建一条会话实时只读分享记录。`ttl_hours`: `None` 或 `<= 0` 表示永久有效，上限 365 天。
pub fn create_share(
    store: &Store,
    instance_id: &str,
    title: Option<&str>,
    agent: Option<&str>,
    include_tools: bool,
    created_by: &str,
    ttl_hours: Option<i64>,
) -> R<ChatShare> {
    create_share_with_display(store, instance_id, title, agent, include_tools, created_by, ttl_hours, ShareDisplay::default())
}

pub fn create_share_with_display(
    store: &Store,
    instance_id: &str,
    title: Option<&str>,
    agent: Option<&str>,
    include_tools: bool,
    created_by: &str,
    ttl_hours: Option<i64>,
    display: ShareDisplay,
) -> R<ChatShare> {
    ensure_tables(store)?;
    let iid = instance_id.trim();
    if iid.is_empty() {
        return Err(LocalError::invalid("instance_id", "empty"));
    }
    let token = data_encoding::BASE64URL_NOPAD.encode(&crate::util::random_bytes::<16>());
    let now = crate::util::system_ms();
    let expires_at = ttl_hours.filter(|h| *h > 0).map(|h| {
        let clamped = h.min(24 * 365);
        now.saturating_add(clamped.saturating_mul(3600 * 1000))
    });
    let share = ChatShare {
        token,
        instance_id: iid.to_string(),
        title: title.map(str::trim).unwrap_or("").to_string(),
        agent: agent.map(str::trim).unwrap_or("").to_string(),
        include_tools,
        display,
        created_by: created_by.to_string(),
        created_at: now,
        expires_at,
    };
    store
        .with(|c| {
            c.execute(
                "INSERT INTO chat_shares(token, instance_id, title, agent, include_tools, created_by, created_at, expires_at, display_mode, user_lang)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    share.token,
                    share.instance_id,
                    share.title,
                    share.agent,
                    if share.include_tools { 1i64 } else { 0i64 },
                    share.created_by,
                    share.created_at,
                    share.expires_at,
                    share.display.display_mode.as_str(),
                    share.display.user_lang,
                ],
            )
        })
        .map_err(LocalError::from)?;
    Ok(share)
}

/// 列出指定会话所有未过期的分享链接（按创建时间倒序）。
pub fn list_shares(store: &Store, instance_id: &str) -> R<Vec<ChatShare>> {
    ensure_tables(store)?;
    let now = crate::util::system_ms();
    store
        .with(|c| {
            let mut st = c.prepare(
                "SELECT token, instance_id, title, agent, include_tools, created_by, created_at, expires_at, display_mode, user_lang
                 FROM chat_shares
                 WHERE instance_id=?1 AND (expires_at IS NULL OR expires_at > ?2)
                 ORDER BY created_at DESC",
            )?;
            let rows = st.query_map(params![instance_id, now], row_to_share)?.collect::<rusqlite::Result<Vec<_>>>();
            rows
        })
        .map_err(LocalError::from)
}

/// 按 token 查询未过期的分享记录。
pub fn get_active_share(store: &Store, token: &str) -> R<Option<ChatShare>> {
    let now = crate::util::system_ms();
    Ok(get_share(store, token)?.filter(|s| !s.is_expired_at(now)))
}

/// 查询原始分享记录（不管是否过期，用于撤销时的权限校验）。
pub fn get_share(store: &Store, token: &str) -> R<Option<ChatShare>> {
    ensure_tables(store)?;
    store
        .with(|c| {
            c.query_row(
                "SELECT token, instance_id, title, agent, include_tools, created_by, created_at, expires_at, display_mode, user_lang
                 FROM chat_shares WHERE token=?1",
                [token],
                row_to_share,
            )
            .optional()
        })
        .map_err(LocalError::from)
}

/// 撤销分享链接。
pub fn revoke_share(store: &Store, token: &str) -> R<bool> {
    ensure_tables(store)?;
    let n = store.with(|c| c.execute("DELETE FROM chat_shares WHERE token=?1", [token])).map_err(LocalError::from)?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_old_links_and_pin_display_for_new_links() {
        let store = Store::memory().unwrap();
        store.with(|c| c.execute_batch(
            "CREATE TABLE chat_shares(token TEXT PRIMARY KEY, instance_id TEXT, title TEXT, agent TEXT,
                include_tools INTEGER, created_by TEXT, created_at INTEGER, expires_at INTEGER);
             INSERT INTO chat_shares VALUES('old','id','','',1,'owner',1,NULL);"
        )).unwrap();
        let old = get_active_share(&store, "old").unwrap().unwrap();
        assert_eq!(old.display, ShareDisplay::default());
        let display = ShareDisplay { display_mode: DisplayMode::Bilingual, user_lang: "zh-CN".into() };
        let new = create_share_with_display(&store, "id", None, None, false, "owner", None, display.clone()).unwrap();
        assert_eq!(get_active_share(&store, &new.token).unwrap().unwrap().display, display);
        assert_eq!(list_shares(&store, "id").unwrap(), vec![new.clone(), old.clone()]);
        assert!(new.still_active(&store));
        revoke_share(&store, &new.token).unwrap();
        assert!(!new.still_active(&store));
        assert!(old.still_active(&store));
    }

    #[test]
    fn create_list_get_and_revoke_share() {
        let store = Store::memory().unwrap();
        let s = create_share(&store, "inst-1", Some("Bug Fix"), Some("claude"), true, "owner", Some(24)).unwrap();
        assert_eq!(s.instance_id, "inst-1");
        assert_eq!(s.display, ShareDisplay::default());
        assert!(s.expires_at.is_some());

        let list = list_shares(&store, "inst-1").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].token, s.token);

        let active = get_active_share(&store, &s.token).unwrap();
        assert!(active.is_some());

        assert!(revoke_share(&store, &s.token).unwrap());
        assert!(get_active_share(&store, &s.token).unwrap().is_none());
        assert!(list_shares(&store, "inst-1").unwrap().is_empty());
    }

    #[test]
    fn expired_share_is_hidden() {
        let store = Store::memory().unwrap();
        let s = create_share(&store, "inst-2", Some("Old"), Some("codex"), false, "owner", Some(1)).unwrap();
        store
            .with(|c| c.execute("UPDATE chat_shares SET expires_at=?1 WHERE token=?2", params![1i64, &s.token]))
            .unwrap();
        assert!(get_active_share(&store, &s.token).unwrap().is_none());
        assert!(list_shares(&store, "inst-2").unwrap().is_empty());
    }
}

//! 本机 SQLite：终端实例、设置与账户状态（用户数据先存本地，不上传服务端）。
//! 迁移用 `PRAGMA user_version`，每个版本在一个事务里执行。

use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const MIGRATIONS: &[&str] = &[
    // v1
    "CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
     CREATE TABLE instances (
        id           TEXT PRIMARY KEY,
        name         TEXT NOT NULL,
        workdir      TEXT NOT NULL,
        launch       TEXT NOT NULL DEFAULT 'shell',
        command      TEXT NOT NULL DEFAULT '',
        auto_start   INTEGER NOT NULL DEFAULT 0,
        want_running INTEGER NOT NULL DEFAULT 0,
        port         INTEGER NOT NULL UNIQUE,
        created_at   TEXT NOT NULL,
        updated_at   TEXT NOT NULL
     );",
    // v2：每个终端可以选用不同的 shell（空 = 跟随默认）
    "ALTER TABLE instances ADD COLUMN shell TEXT NOT NULL DEFAULT '';",
    // v3：撤下“DSH（终端）”启动类型和手动指定的 AI 工具位置；已有的 DSH 终端版改成自定义命令，照样能用
    "UPDATE instances SET launch = 'custom', command = 'dsh tui' WHERE launch = 'dsh_tui';
     DELETE FROM kv WHERE key = 'tool_paths';",
    // v4：设置在电脑之间同步（sync.rs，docs/SETTINGS_SYNC.md §4.2）
    "CREATE TABLE sync_record (
        collection TEXT NOT NULL,
        id         TEXT NOT NULL,
        value      TEXT,
        deleted    INTEGER NOT NULL DEFAULT 0,
        hlc        TEXT NOT NULL,
        origin     TEXT NOT NULL,
        seq        INTEGER NOT NULL,
        PRIMARY KEY (collection, id)
     );
     CREATE INDEX sync_record_origin ON sync_record(origin, seq);
     CREATE TABLE sync_seen (origin TEXT PRIMARY KEY, max_seq INTEGER NOT NULL);",
    // v5：撤下 OpenCode、DSH：已有的 OpenCode 会话改成自定义命令，照样能用；DSH 会话改成普通终端
    "UPDATE instances SET launch = 'custom', command = 'opencode' WHERE launch = 'opencode';
     UPDATE instances SET launch = 'shell', command = '' WHERE launch = 'dsh';",
    // v6：一台机器 = 一个团队空间（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §2、§3）：成员、项目的团队属性、邀请链接。
    // 已有的单人安装：机器主人成为第一个成员（管理员），名字等登录、配飞书时补上
    "CREATE TABLE members (
        id        TEXT PRIMARY KEY,
        open_id   TEXT UNIQUE,
        name      TEXT NOT NULL DEFAULT '',
        avatar    TEXT NOT NULL DEFAULT '',
        role      TEXT NOT NULL,
        source    TEXT NOT NULL,
        joined_at INTEGER NOT NULL,
        groups    TEXT NOT NULL DEFAULT '[]'
     );
     INSERT INTO members(id, role, source, joined_at) VALUES ('owner', 'admin', 'owner', CAST(strftime('%s','now') AS INTEGER) * 1000);
     CREATE TABLE project_team (
        project         TEXT PRIMARY KEY,
        owners          TEXT NOT NULL DEFAULT '[]',
        groups          TEXT NOT NULL DEFAULT '[]',
        viewer_can_edit INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE member_invites (
        token      TEXT PRIMARY KEY,
        role       TEXT NOT NULL,
        created_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        used_by    TEXT,
        used_at    INTEGER
     );",
    // v7：任务与任务评论（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §2、§6）
    "CREATE TABLE IF NOT EXISTS tasks (
        id              TEXT PRIMARY KEY,
        project         TEXT NOT NULL DEFAULT '',
        title           TEXT NOT NULL,
        description     TEXT NOT NULL DEFAULT '',
        acceptance      TEXT NOT NULL DEFAULT '',
        status          TEXT NOT NULL DEFAULT 'todo',
        assignee        TEXT NOT NULL DEFAULT '',
        creator         TEXT NOT NULL,
        reviewers       TEXT NOT NULL DEFAULT '[]',
        worktree_path   TEXT,
        worktree_branch TEXT,
        summary         TEXT,
        preview_url     TEXT,
        due_at          INTEGER,
        feishu_task_id  TEXT,
        created_at      INTEGER NOT NULL,
        updated_at      INTEGER NOT NULL,
        completed_at    INTEGER
     );
     CREATE INDEX IF NOT EXISTS tasks_project_status ON tasks(project, status);
     CREATE INDEX IF NOT EXISTS tasks_assignee ON tasks(assignee);
     CREATE INDEX IF NOT EXISTS tasks_feishu_id ON tasks(feishu_task_id);
     CREATE TABLE IF NOT EXISTS task_comments (
        id         TEXT PRIMARY KEY,
        task_id    TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        author_id  TEXT NOT NULL,
        kind       TEXT NOT NULL DEFAULT 'comment',
        body       TEXT NOT NULL,
        created_at INTEGER NOT NULL
     );
     CREATE INDEX IF NOT EXISTS task_comments_task ON task_comments(task_id, created_at);",
    // v8：共享助理线程（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §7）：网页话题或飞书群话题各自一个大脑会话，共享一份记忆
    "CREATE TABLE IF NOT EXISTS assistant_threads (
        id               TEXT PRIMARY KEY,
        kind             TEXT NOT NULL DEFAULT 'web',
        feishu_thread_id TEXT,
        project          TEXT,
        title            TEXT NOT NULL DEFAULT '',
        brain_session_id TEXT,
        last_active_at   INTEGER NOT NULL,
        created_by       TEXT NOT NULL DEFAULT 'owner'
     );
     CREATE INDEX IF NOT EXISTS assistant_threads_feishu ON assistant_threads(feishu_thread_id);",
    "CREATE TABLE assistant_reply_feed (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        parent TEXT NOT NULL,
        child TEXT NOT NULL REFERENCES instances(id) ON DELETE CASCADE,
        ordinal INTEGER NOT NULL,
        stamp INTEGER NOT NULL,
        payload TEXT NOT NULL,
        UNIQUE(child, ordinal)
     );
     CREATE INDEX assistant_reply_feed_page ON assistant_reply_feed(parent, stamp, id);
     CREATE TABLE assistant_reply_indexed(child TEXT PRIMARY KEY REFERENCES instances(id) ON DELETE CASCADE);",
    // v10：原地扩展，保留 assistant_reply_feed 等引用 instances 的外键记录。
    "ALTER TABLE instances ADD COLUMN archived_at INTEGER;",
    // v11：本机统一会话索引。正文仍由各工具保存，切换关系独立于终端实例。
    "CREATE TABLE IF NOT EXISTS conversation_index (
        agent TEXT NOT NULL, native_id TEXT NOT NULL, logical_id TEXT NOT NULL,
        profile TEXT, provider TEXT, workdir TEXT NOT NULL, updated_ms INTEGER NOT NULL,
        path TEXT, instance_id TEXT, running INTEGER NOT NULL,
        PRIMARY KEY(agent, native_id)
     );
     CREATE INDEX IF NOT EXISTS conversation_recent ON conversation_index(updated_ms DESC);
     CREATE TABLE IF NOT EXISTS codex_redirect (previous TEXT PRIMARY KEY, current TEXT NOT NULL);
     CREATE TABLE usage_owners (
        agent TEXT NOT NULL, native_id TEXT NOT NULL, since_ms INTEGER NOT NULL, account TEXT NOT NULL,
        PRIMARY KEY(agent, native_id, since_ms)
     );
     CREATE TABLE usage_turns (
        agent TEXT NOT NULL, native_id TEXT NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
        PRIMARY KEY(agent, native_id, start_ms)
     );",
    // v12：多 Agent 编排工作台（docs/WORKBENCH_ORCHESTRATION_DESIGN_2026-12-22.md）
    "CREATE TABLE IF NOT EXISTS workbench_packages (
        id              TEXT PRIMARY KEY,
        source          TEXT NOT NULL,
        active_version  TEXT,
        sha256_lock     TEXT,
        active_cas_path TEXT,
        status          TEXT NOT NULL,
        manifest_json   TEXT NOT NULL,
        updated_at      INTEGER NOT NULL
     );
     CREATE TABLE IF NOT EXISTS workflow_runs (
        id              TEXT PRIMARY KEY,
        package_id      TEXT NOT NULL REFERENCES workbench_packages(id),
        package_sha256  TEXT NOT NULL,
        project_dir     TEXT NOT NULL,
        state           TEXT NOT NULL,
        inputs_json     TEXT NOT NULL,
        share_token     TEXT UNIQUE,
        created_at      INTEGER NOT NULL,
        finished_at     INTEGER
     );
     CREATE TABLE IF NOT EXISTS workflow_node_runs (
        id               TEXT PRIMARY KEY,
        run_id           TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
        node_id          TEXT NOT NULL,
        attempt_id       INTEGER NOT NULL DEFAULT 1,
        idempotency_key  TEXT NOT NULL UNIQUE,
        looklook_boot_id TEXT NOT NULL,
        driver_kind      TEXT NOT NULL,
        remote_run_id    TEXT,
        worktree_path    TEXT,
        state            TEXT NOT NULL,
        retry_safe       INTEGER NOT NULL DEFAULT 0,
        output_json      TEXT,
        error_code       TEXT,
        error_message    TEXT,
        started_at       INTEGER,
        finished_at      INTEGER,
        UNIQUE(run_id, node_id, attempt_id)
     );
     CREATE TABLE IF NOT EXISTS workflow_approvals (
        id           TEXT PRIMARY KEY,
        run_id       TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
        node_run_id  TEXT NOT NULL REFERENCES workflow_node_runs(id) ON DELETE CASCADE,
        kind         TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        decision     TEXT,
        decided_by   TEXT,
        decided_at   INTEGER,
        created_at   INTEGER NOT NULL
     );
     CREATE TABLE IF NOT EXISTS workbench_audit_log (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        event_type  TEXT NOT NULL,
        package_id  TEXT,
        run_id      TEXT,
        detail_json TEXT NOT NULL,
        created_at  INTEGER NOT NULL
     );
     CREATE INDEX IF NOT EXISTS idx_node_runs_sched ON workflow_node_runs(state, run_id);
     CREATE INDEX IF NOT EXISTS idx_approvals_pending ON workflow_approvals(decision, created_at) WHERE decision IS NULL;",
    // v13：审批查询按 run_id 建索引，消除 get_run / list_runs 全表扫描
    "CREATE INDEX IF NOT EXISTS idx_approvals_run ON workflow_approvals(run_id, created_at);",
    // v14：Claude 翻译官 sidecar 缓存（输出块译文 + 出站用户输入原文，绝不修改 Claude 原生 .jsonl）
    "CREATE TABLE IF NOT EXISTS translation_cache (
        session_id TEXT NOT NULL,
        item_key   TEXT NOT NULL,
        field      TEXT NOT NULL,
        dst_lang   TEXT NOT NULL,
        src_hash   TEXT NOT NULL,
        src_lang   TEXT NOT NULL,
        translated TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (session_id, item_key, field, dst_lang, src_hash)
     );
     CREATE INDEX IF NOT EXISTS idx_translation_cache_session ON translation_cache(session_id, dst_lang);
     CREATE TABLE IF NOT EXISTS translation_inputs (
        session_id TEXT NOT NULL,
        sent_hash  TEXT NOT NULL,
        orig_text  TEXT NOT NULL,
        sent_text  TEXT NOT NULL,
        src_lang   TEXT NOT NULL,
        dst_lang   TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (session_id, sent_hash)
     );
     CREATE INDEX IF NOT EXISTS idx_translation_inputs_session ON translation_inputs(session_id);",
    "CREATE TABLE IF NOT EXISTS translation_origins (
        session_id TEXT NOT NULL,
        msg_uuid TEXT NOT NULL,
        claude_sid TEXT NOT NULL DEFAULT '',
        orig_text TEXT NOT NULL,
        sent_text TEXT NOT NULL,
        src_lang TEXT NOT NULL,
        dst_lang TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (session_id, msg_uuid)
     );
     CREATE INDEX IF NOT EXISTS idx_translation_native ON translation_origins(claude_sid, msg_uuid);
     CREATE INDEX IF NOT EXISTS idx_translation_origin_time ON translation_origins(created_at);",
    "ALTER TABLE translation_origins ADD COLUMN source_quotes TEXT NOT NULL DEFAULT '[]';",
    // v16：保留旧项目及全部启动选项。旧列表无法区分用户添加和自动记录。
    r#"UPDATE kv SET value = (
         SELECT json_group_array(json_set(value, '$.id', lower(hex(randomblob(16))), '$.legacy', json('true')))
         FROM json_each(kv.value)
       ) WHERE key='projects' AND json_valid(value) AND json_type(value)='array';
       CREATE TABLE project_workspaces (
         id INTEGER PRIMARY KEY, project_id TEXT NOT NULL, workdir TEXT NOT NULL,
         UNIQUE(project_id,workdir)
       );
       ALTER TABLE instances ADD COLUMN workspace_id INTEGER REFERENCES project_workspaces(id);"#,
];

pub struct Store {
    conn: Mutex<Connection>,
    pub history: crate::history::index::Index,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstanceRow {
    pub id: String,
    pub name: String,
    pub workdir: String,
    /// `shell` | `codex` | `claude` | `agy` | `custom`
    pub launch: String,
    pub command: String,
    /// 使用的 shell：空为默认（Windows 依次 pwsh → Windows PowerShell → cmd；其他系统为登录 shell），
    /// 否则是内置选项的 ID（如 `pwsh`、`cmd`、`git-bash`）或用户填写的命令行（如 `bash`、`/usr/bin/fish -l`）
    #[serde(default)]
    pub shell: String,
    pub auto_start: bool,
    pub want_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    pub port: u16,
    pub created_at: String,
    pub updated_at: String,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("无法打开数据库 {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        // WAL 模式下 synchronous=NORMAL 兼顾崩溃安全与写入延迟，避免每次 kv 写入在 Tokio 线程上 fsync 抖动
        conn.pragma_update(None, "synchronous", "NORMAL").ok();
        conn.pragma_update(None, "cache_size", -4096_i64).ok();
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: usize = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql).with_context(|| format!("数据库迁移 v{} 失败", i + 1))?;
            tx.pragma_update(None, "user_version", i + 1)?;
            tx.commit()?;
        }
        conn.execute_batch("CREATE TABLE IF NOT EXISTS chat_branches (
            id TEXT PRIMARY KEY REFERENCES instances(id) ON DELETE CASCADE,
            operation TEXT NOT NULL UNIQUE,snapshot TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS super_sessions (
            id TEXT PRIMARY KEY REFERENCES instances(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS super_groups (
            group_id TEXT PRIMARY KEY, master TEXT NOT NULL REFERENCES super_sessions(id) ON DELETE CASCADE,
            session TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS super_tasks (
            task_id TEXT PRIMARY KEY, master TEXT NOT NULL REFERENCES super_sessions(id) ON DELETE CASCADE,
            group_id TEXT NOT NULL, agent TEXT NOT NULL, worker TEXT UNIQUE, logical_id TEXT,
            status TEXT NOT NULL, approval TEXT, log TEXT NOT NULL DEFAULT '[]'
        );
        CREATE TABLE IF NOT EXISTS super_requests (
            group_id TEXT PRIMARY KEY REFERENCES super_groups(group_id) ON DELETE CASCADE,
            master TEXT NOT NULL,session TEXT NOT NULL,request_id TEXT NOT NULL,
            signature TEXT NOT NULL, UNIQUE(master,session,request_id)
        );
        CREATE TABLE IF NOT EXISTS super_policy (
            master TEXT PRIMARY KEY REFERENCES super_sessions(id) ON DELETE CASCADE,
            paused INTEGER NOT NULL DEFAULT 0, slots INTEGER NOT NULL DEFAULT 4
        );
        CREATE TABLE IF NOT EXISTS super_details (
            task_id TEXT PRIMARY KEY REFERENCES super_tasks(task_id) ON DELETE CASCADE,
            objective TEXT NOT NULL,created INTEGER NOT NULL,started INTEGER,reason TEXT
        );
        CREATE TABLE IF NOT EXISTS super_task_scope (
            task_id TEXT PRIMARY KEY REFERENCES super_tasks(task_id) ON DELETE CASCADE,
            access TEXT NOT NULL, workspace TEXT, baseline TEXT, tokens INTEGER, criteria TEXT
        );
        CREATE TABLE IF NOT EXISTS super_budget (
            master TEXT NOT NULL REFERENCES super_sessions(id) ON DELETE CASCADE,
            session TEXT NOT NULL, ceiling INTEGER NOT NULL, PRIMARY KEY(master,session)
        );
        CREATE TABLE IF NOT EXISTS super_dependencies (
            task_id TEXT NOT NULL REFERENCES super_tasks(task_id) ON DELETE CASCADE,
            prerequisite TEXT NOT NULL REFERENCES super_tasks(task_id) ON DELETE CASCADE,
            PRIMARY KEY(task_id, prerequisite)
        );
        CREATE INDEX IF NOT EXISTS super_tasks_master ON super_tasks(master);
        CREATE INDEX IF NOT EXISTS idx_translation_cache_created ON translation_cache(created_at);
        CREATE INDEX IF NOT EXISTS idx_translation_inputs_created ON translation_inputs(created_at);")?;
        Ok(Self { conn: Mutex::new(conn), history: Default::default() })
    }

    /// 在锁住的连接上跑一段 SQL（members.rs 等自己有表的模块用）
    pub(crate) fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(f(&conn)?)
    }

    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.with(f)
    }

    /// 在一个事务里读写（sync.rs 用：记录与已见序号要一起改）。
    pub fn tx<T>(&self, f: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        let v = f(&tx)?;
        tx.commit()?;
        Ok(v)
    }

    // ---------- kv ----------

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let raw: Option<String> =
            self.with(|c| c.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0)).optional())?;
        Ok(match raw {
            Some(s) => Some(serde_json::from_str(&s).with_context(|| format!("设置 {key} 已损坏"))?),
            None => None,
        })
    }

    pub fn set<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let s = serde_json::to_string(value)?;
        self.with(|c| c.execute("INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, s]))?;
        if key.strip_prefix("chat.").is_some_and(|id| !id.contains('.')) || key.starts_with("codex.switches.")
            || key.starts_with("instance_resume.") || key.contains("_profile.") || key.ends_with("_profiles") {
            self.history.changed();
        }
        Ok(())
    }

    pub fn set_default_profile(&self, key: &str, id: &str) -> Result<()> {
        self.bind_profile(key, id, &[])
    }

    // A → B → A still invalidates prior approvals. Keep the generation and any
    // associated thread switch in the same transaction as the account binding.
    pub fn bind_profile(&self, key: &str, id: &str, writes: &[(String, Option<serde_json::Value>)]) -> Result<()> {
        let value = serde_json::to_string(id)?;
        self.tx(|tx| {
            let changed = tx.execute(
                "INSERT INTO kv(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE kv.value<>excluded.value",
                params![key, value],
            )?;
            if changed != 0 {
                tx.execute(
                    "INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)",
                    params![format!("{key}.generation"), serde_json::json!(crate::util::random_id(20)).to_string()],
                )?;
            }
            Self::write_batch(tx, writes)
        })?;
        self.history.changed();
        Ok(())
    }

    pub fn unbind_profile(&self, key: &str) -> Result<()> {
        self.batch(&[(key.into(), None), (format!("{key}.generation"), None)])?;
        self.history.changed();
        Ok(())
    }

    pub fn set_if_absent<T: Serialize>(&self, key: &str, value: &T) -> Result<bool> {
        let s = serde_json::to_string(value)?;
        let rows = self.with(|c| c.execute("INSERT OR IGNORE INTO kv(key,value) VALUES(?1,?2)", params![key, s]))?;
        Ok(rows > 0)
    }

    pub fn remove(&self, key: &str) -> Result<()> {
        self.with(|c| c.execute("DELETE FROM kv WHERE key=?1", [key]))?;
        Ok(())
    }

    /// 在一个事务里写多个键：`Some` 写入，`None` 删除。任何一步失败都不留下改动（导入 SSH 主机用）。
    pub fn batch(&self, writes: &[(String, Option<serde_json::Value>)]) -> Result<()> {
        self.tx(|tx| Self::write_batch(tx, writes))
    }

    fn write_batch(tx: &rusqlite::Transaction<'_>, writes: &[(String, Option<serde_json::Value>)]) -> rusqlite::Result<()> {
        for (key, value) in writes {
            match value {
                Some(v) => tx.execute("INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, v.to_string()])?,
                None => tx.execute("DELETE FROM kv WHERE key=?1", [key])?,
            };
        }
        Ok(())
    }

    // ---------- instances ----------

    const COLS: &'static str = "id,name,workdir,launch,command,auto_start,want_running,port,created_at,updated_at,shell,archived_at";

    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<InstanceRow> {
        Ok(InstanceRow {
            id: r.get(0)?,
            name: r.get(1)?,
            workdir: r.get(2)?,
            launch: r.get(3)?,
            command: r.get(4)?,
            auto_start: r.get::<_, i64>(5)? != 0,
            want_running: r.get::<_, i64>(6)? != 0,
            port: if r.get::<_, Option<i64>>(11)?.is_some() { 0 } else { r.get(7)? },
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
            shell: r.get(10)?,
            archived_at: r.get(11)?,
        })
    }

    pub fn instances(&self) -> Result<Vec<InstanceRow>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("SELECT {} FROM instances ORDER BY created_at, id", Self::COLS))?;
            let rows = st.query_map([], Self::row)?.collect::<rusqlite::Result<Vec<_>>>();
            rows
        })
    }

    pub fn instance(&self, id: &str) -> Result<Option<InstanceRow>> {
        Ok(self.instance_including_archived(id)?.filter(|r| r.archived_at.is_none()))
    }

    pub fn set_archived(&self, id: &str, at: Option<i64>, port: u16) -> Result<()> {
        // 旧表要求 port 唯一且非空。归档用负数占位，活动端口可立即复用。
        self.with(|c| c.execute(
            "UPDATE instances SET archived_at=?2, want_running=0,
             port=CASE WHEN ?2 IS NULL THEN ?3 ELSE (SELECT min(0, min(port))-1 FROM instances) END WHERE id=?1",
            params![id, at, port],
        ))?;
        self.history.changed();
        Ok(())
    }

    pub fn instance_including_archived(&self, id: &str) -> Result<Option<InstanceRow>> {
        self.with(|c| c.query_row(&format!("SELECT {} FROM instances WHERE id=?1", Self::COLS), [id], Self::row).optional())
    }

    pub fn insert_instance(&self, i: &InstanceRow) -> Result<()> {
        self.insert_child_instance(i, None)
    }

    pub fn insert_child_instance(&self, i: &InstanceRow, parent: Option<&str>) -> Result<()> {
        let main = crate::project_catalog::linked_main(&i.workdir);
        self.tx(|c| {
            c.execute(
                &format!("INSERT INTO instances({}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)", Self::COLS),
                params![i.id, i.name, i.workdir, i.launch, i.command, i.auto_start as i64, i.want_running as i64, i.port, i.created_at, i.updated_at, i.shell, i.archived_at],
            )?;
            crate::project_catalog::bind_instance(c, &i.id, &i.workdir, main.as_deref(), parent)
        })?;
        Ok(())
    }

    pub fn update_instance(&self, i: &InstanceRow) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE instances SET name=?2, workdir=?3, launch=?4, command=?5, auto_start=?6, want_running=?7, port=?8, updated_at=?9, shell=?10 WHERE id=?1 AND archived_at IS NULL",
                params![i.id, i.name, i.workdir, i.launch, i.command, i.auto_start as i64, i.want_running as i64, i.port, i.updated_at, i.shell],
            )
        })?;
        Ok(())
    }

    pub fn set_want_running(&self, id: &str, want: bool) -> Result<()> {
        self.with(|c| c.execute("UPDATE instances SET want_running=?2 WHERE id=?1 AND archived_at IS NULL", params![id, want as i64]))?;
        self.history.changed();
        Ok(())
    }

    pub(crate) fn worker_access(&self, id: &str) -> Result<Option<String>> {
        self.with(|db| db.query_row(
            "SELECT COALESCE(s.access,'read') FROM super_tasks t LEFT JOIN super_task_scope s USING(task_id)
             WHERE t.worker=? AND t.status IN ('starting','running','approval','stopping','unknown')",
            [id], |r| r.get(0),
        ).optional())
    }

    pub(crate) fn has_unfinished_tasks(&self, id: &str) -> Result<bool> {
        self.with(|db| db.query_row(
            "SELECT EXISTS(SELECT 1 FROM super_tasks WHERE master=?
             AND status IN ('queued','starting','running','approval','stopping','unknown'))",
            [id], |r| r.get(0),
        ))
    }

    pub fn delete_instance(&self, id: &str) -> Result<()> {
        self.with(|c| c.execute("DELETE FROM instances WHERE id=?1", [id]))?;
        self.history.changed();
        Ok(())
    }

    pub fn used_ports(&self) -> Result<Vec<u16>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT port FROM instances WHERE archived_at IS NULL")?;
            let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<u16>>>();
            rows
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_migration_preserves_options_and_identity() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..15] { conn.execute_batch(sql).unwrap(); }
        conn.pragma_update(None, "user_version", 15).unwrap();
        conn.execute("INSERT INTO kv VALUES ('projects',?1)",[r#"[{"workdir":"/a","pinned":true},{"workdir":"/b","shell":"sh"}]"#]).unwrap();
        let s = Store::init(conn).unwrap();
        let list = crate::project_catalog::catalog(&s).unwrap();
        assert_eq!(list.len(),2);
        assert_ne!(list[0].id,list[1].id);
        assert!(list[0].pinned && list[0].legacy);
        assert_eq!(list[1].shell,"sh");
        assert_eq!(list, crate::project_catalog::catalog(&s).unwrap());
    }

    #[test]
    fn archive_migration_preserves_reply_feed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &MIGRATIONS[..9] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 9).unwrap();
        conn.execute_batch("INSERT INTO instances(id,name,workdir,port,created_at,updated_at) VALUES('a','test','/',41001,'','');
            INSERT INTO assistant_reply_feed(parent,child,ordinal,stamp,payload) VALUES('p','a',1,1,'ok');
            INSERT INTO assistant_reply_indexed(child) VALUES('a');").unwrap();
        let s = Store::init(conn).unwrap();
        s.set_archived("a", Some(1), 0).unwrap();
        assert!(s.used_ports().unwrap().is_empty());
        assert_eq!(s.instance_including_archived("a").unwrap().unwrap().port, 0);
        s.set_archived("a", None, 41001).unwrap();
        let n: i64 = s.with(|c| c.query_row("SELECT count(*) FROM assistant_reply_feed JOIN assistant_reply_indexed USING(child)", [], |r| r.get(0))).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn kv_and_instances() {
        let s = Store::memory().unwrap();
        assert_eq!(s.get::<String>("a").unwrap(), None);
        s.set("a", &"x".to_string()).unwrap();
        s.set("a", &"y".to_string()).unwrap();
        assert_eq!(s.get::<String>("a").unwrap().as_deref(), Some("y"));
        s.remove("a").unwrap();
        assert_eq!(s.get::<String>("a").unwrap(), None);

        let mut i = InstanceRow {
            id: "abcd2345".into(),
            name: "t".into(),
            workdir: "/tmp".into(),
            launch: "shell".into(),
            command: String::new(),
            shell: String::new(),
            auto_start: false,
            want_running: false,
            archived_at: None,
            port: 41001,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
        };
        s.insert_instance(&i).unwrap();
        i.name = "u".into();
        i.shell = "bash -l".into();
        s.update_instance(&i).unwrap();
        s.set_want_running(&i.id, true).unwrap();
        let got = s.instance(&i.id).unwrap().unwrap();
        assert_eq!(got.name, "u");
        assert_eq!(got.shell, "bash -l");
        assert!(got.want_running);
        assert_eq!(s.used_ports().unwrap(), vec![41001]);
        s.delete_instance(&i.id).unwrap();
        assert!(s.instances().unwrap().is_empty());
    }
}

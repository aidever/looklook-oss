//! 会话栏的提醒只改变本人的视图。按会话创建时间、轮次和请求编号绑定，旧消息不能盖住新的请求。
use crate::{actor::Actor, error::LocalError, settings::Settings, store::Store};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn digest(value: Value) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(value.to_string())[..16])
}

fn member(actor: &Actor) -> String {
    digest(json!([actor.org_id(), actor.team_id(), actor.user_id()]))
}

// 固定的自定义默认目录照用。初始设置是主目录，避免让 AI 在主目录或磁盘根目录直接工作。
pub(super) fn quick_dir(home: &Path, settings: &Settings, actor: &Actor) -> PathBuf {
    let path = Path::new(&settings.default_workdir);
    if actor.is_owner()
        && path.is_absolute()
        && path.parent().is_some()
        && !crate::history::same_dir(
            &settings.default_workdir,
            &dirs::home_dir().unwrap_or_default().to_string_lossy(),
        )
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return path.to_owned();
    }
    home.join("quick-chats").join(if actor.is_owner() {
        "personal".to_owned()
    } else {
        member(actor)
    })
}

// 创建动作只在发送时执行。不能给任意传入路径建目录，也不能跟随私人目录内的符号链接。
pub(super) fn prepare_quick(
    home: &Path,
    settings: &Settings,
    actor: &Actor,
    requested: &str,
) -> Result<(), LocalError> {
    let path = quick_dir(home, settings, actor);
    if path.to_str() != Some(requested) {
        return Err(LocalError::invalid("workdir", "changed"));
    }
    let root = home.join("quick-chats");
    if path.parent() == Some(&root) {
        for dir in [&root, &path] {
            let denied = || LocalError::new("WORKDIR_DENIED").with("path", requested);
            match std::fs::create_dir(dir) {
                Ok(()) => crate::util::restrict_dir_private(dir).map_err(|_| denied())?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                        return Err(denied());
                    }
                }
                Err(_) => return Err(denied()),
            }
        }
    } else if !path.is_dir() {
        return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", requested));
    }
    Ok(())
}

// A stopped session may have no in-memory chat after restart. Recover only a
// terminal unread result from the persisted board, never a stale permission.
pub(super) fn restore_result(store: &Store, row: &mut Value) {
    use crate::chat::board::{key, Meta, Outcome};
    if row["chat_ui"] != true || !row["chat"].is_null() || row["running"] == true {
        return;
    }
    let Some(id) = row["id"].as_str() else { return };
    let Ok(Some(meta)) = store.get::<Meta>(&key(id)) else {
        return;
    };
    let previous=meta.previous;
    if let Some(turn) = meta.turn.filter(|turn| {
        turn.ended_at.is_some_and(|at| at > meta.seen_at)
            && matches!(turn.outcome, Some(Outcome::Done | Outcome::Failed))
    }).or_else(||previous.last().cloned()) {
        row["chat"] = json!({"previous":previous,"board":"ended", "phase":"detached", "title":meta.title.or(meta.first_prompt), "turn":turn});
    }
}

fn signal(row: &Value) -> Option<(String, bool)> {
    let c = &row["chat"];
    let blocked = row["super_blocked"].as_u64().unwrap_or_default() > 0;
    let waiting = blocked
        || row["running"] == true
            && (c["board"] == "attn" || !c["pending"].is_null() || c["phase"] == "tui");
    let failed = row["running"] == false && !row["error"].is_null();
    let marker = if waiting {
        json!([
            "waiting",
            c["since"],
            c["pending"],
            c["attn"]["pending_id"],
            c["pending_version"],
            c["session_id"],
            row["super_blocked_id"],
            c["turn"]["started_at"]
        ])
    } else if failed {
        json!([
            "startup",
            row["started_at"],
            row["updated_at"],
            row["error"]
        ])
    } else if c["board"]!="ended" && c["previous"].as_array().is_some_and(|a|!a.is_empty()) {
        let prior=c["previous"].as_array()?.last()?;
        json!(["ended",prior["started_at"],prior["ended_at"],prior["outcome"]])
    } else if c["board"] == "ended" && row["super_open"].as_u64().unwrap_or_default() == 0 {
        json!([
            "ended",
            c["turn"]["started_at"],
            c["turn"]["ended_at"],
            c["turn"]["outcome"]
        ])
    } else {
        return None;
    };
    Some((
        digest(json!([row["id"], row["created_at"], marker])),
        waiting,
    ))
}

fn key(actor: &Actor, row: &Value) -> String {
    format!(
        "focus.{}.{}",
        member(actor),
        row["id"].as_str().unwrap_or_default()
    )
}

pub(super) fn decorate(store: &Store, actor: &Actor, row: &mut Value, now: i64) {
    let Some((id, waiting)) = signal(row) else {
        return;
    };
    let saved = store
        .get::<Value>(&key(actor, row))
        .ok()
        .flatten()
        .filter(|s| s["id"] == id);
    let until = saved
        .as_ref()
        .and_then(|s| s["until"].as_i64())
        .filter(|&t| t > now);
    let seen = !waiting && saved.is_some_and(|s| s["seen"] == true);
    row["focus"] = json!({ "id":id, "until":until, "seen":seen });
}

#[derive(serde::Deserialize)]
pub(super) struct Action {
    id: String,
    action: String,
}

pub(super) fn apply(
    store: &Store,
    actor: &Actor,
    row: &Value,
    req: Action,
    now: i64,
) -> Result<(), LocalError> {
    let (id, waiting) = signal(row)
        .filter(|(id, _)| id == &req.id)
        .ok_or_else(|| LocalError::invalid("focus", "changed"))?;
    let value = match req.action.as_str() {
        "seen" if !waiting => json!({"id":id,"seen":true}),
        "later" => json!({"id":id,"until":now + 30 * 60_000}),
        "restore" => json!({"id":id}),
        _ => return Err(LocalError::invalid("focus", "action")),
    };
    store.set(&key(actor, row), &value)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quick_dir_created_only_on_send_and_never_for_an_unrelated_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let settings = Settings::default();
        let path = quick_dir(home, &settings, &Actor::Owner);
        assert!(!path.exists());
        assert!(prepare_quick(home, &settings, &Actor::Owner, "/elsewhere").is_err());
        assert!(!path.exists());
        prepare_quick(home, &settings, &Actor::Owner, path.to_str().unwrap()).unwrap();
        assert!(path.is_dir());
        let custom = Settings {
            default_workdir: home.display().to_string(),
            ..settings
        };
        assert_eq!(quick_dir(home, &custom, &Actor::Owner), home);
    }

    #[test]
    fn stopped_results_survive_restart_without_resurrecting_seen_or_interrupted_turns() {
        let db = Store::memory().unwrap();
        for (outcome, seen_at, expected) in [
            ("done", 1, true),
            ("failed", 1, true),
            ("interrupted", 1, false),
            ("done", 5, false),
        ] {
            let mut row = json!({"id":"x", "chat_ui":true, "running":false});
            db.set("board.x", &json!({"seen_at": seen_at, "turn":{"started_at":2, "ended_at":5, "outcome":outcome}})).unwrap();
            restore_result(&db, &mut row);
            assert_eq!(row["chat"]["board"] == "ended", expected);
        }
    }

    #[test]
    fn reminders_expire_and_never_mask_a_replacement_question_or_new_result() {
        let db = Store::memory().unwrap();
        let actor = Actor::Owner;
        let mut row = json!({"id":"i","created_at":"now","running":true,"chat":{"board":"attn","attn":{"pending_id":"q"}}});
        let act = |id: &str, v: &Value, action: &str| {
            apply(
                &db,
                &actor,
                v,
                Action {
                    id: id.into(),
                    action: action.into(),
                },
                1,
            )
        };
        let id = signal(&row).unwrap().0;
        assert!(act(&id, &row, "seen").is_err());
        act(&id, &row, "later").unwrap();
        decorate(&db, &actor, &mut row, 100);
        assert_eq!(row["focus"]["until"], 1800001);
        decorate(&db, &actor, &mut row, 1800001);
        assert!(row["focus"]["until"].is_null());
        row["chat"]["attn"]["pending_id"] = json!("q2");
        assert!(act(&id, &row, "later").is_err());
        decorate(&db, &actor, &mut row, 100);
        assert!(row["focus"]["until"].is_null());
        row["chat"] = json!({"board":"ended","turn":{"ended_at":10}});
        let id = signal(&row).unwrap().0;
        act(&id, &row, "seen").unwrap();
        decorate(&db, &actor, &mut row, 100);
        assert_eq!(row["focus"]["seen"], true);
        row["chat"]["turn"]["ended_at"] = json!(20);
        decorate(&db, &actor, &mut row, 100);
        assert_eq!(row["focus"]["seen"], false);
        assert!(act(&id, &row, "seen").is_err());
    }
}

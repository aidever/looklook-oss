//! Read the coordinator's local AGY swarm without starting a turn or attaching a second CLI.
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{json, Value};

fn regular(path: &Path) -> io::Result<Option<File>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => File::open(path).map(Some),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn snapshot(brain: &Path, session: &str, channel: Option<&str>) -> io::Result<Value> {
    if !super::agy_log::valid_session(session) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut dir = brain.to_owned();
    for part in [session, ".system_generated", "swarm"] {
        dir.push(part);
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
            Err(e) => return Err(e),
        }
    }
    let Some(file) = regular(&dir.join("members.json"))? else {
        return Ok(json!({ "remote": dir.join("swarm.json").is_file() }));
    };
    let roster: Value = serde_json::from_reader(file.take(512 * 1024))?;
    let entries = roster["members"]
        .as_object()
        .ok_or(io::ErrorKind::InvalidData)?;
    let members: Vec<_> = entries.iter().map(|(name, m)| json!({
        "name": name,
        "role": m["role"].as_str(),
        "model": m["model"].as_str(),
        "stopped": m["killed"] == true,
        "waiting": !m["wait_since"].is_null() && m["wait_since"] != "" && m["wait_since"] != 0,
    })).collect();

    // Read only the recent tail. A partial write at EOF will be picked up on the next poll.
    let mut posts = Vec::new();
    let mut truncated = false;
    if let Some(mut file) = regular(&dir.join("board.jsonl"))? {
        const LIMIT: u64 = 256 * 1024;
        let offset = file.metadata()?.len().saturating_sub(LIMIT);
        truncated = offset > 0;
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = Vec::new();
        file.take(LIMIT).read_to_end(&mut buf)?;
        for line in buf.rsplit(|b| *b == b'\n') {
            let Ok(p) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let (Some(agent), Some(text)) = (p["agent"].as_str(), p["text"].as_str()) else {
                continue;
            };
            let topic = p["channel"]
                .as_str()
                .filter(|c| !c.is_empty())
                .unwrap_or("main");
            if channel.is_some_and(|name| name != topic) {
                continue;
            }
            if posts.len() == 100 {
                truncated = true;
                break;
            }
            posts.push(json!({ "seq": p["seq"].as_u64(), "agent": agent, "channel": topic, "text": text, "time": p["time"].as_str() }));
        }
    }
    Ok(
        json!({ "title": roster["title"].as_str(), "members": members, "posts": posts, "truncated": truncated }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swarm_board_reads_only_current_session_and_complete_posts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let session = "01234567";
        let dir = root.join(session).join(".system_generated/swarm");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("members.json"), r#"{"title":"Plan","members":{"A":{"conversation_id":"private","model":"Gemini","killed":true}}}"#).unwrap();
        fs::write(dir.join("board.jsonl"), "{\"seq\":1,\"agent\":\"A\",\"text\":\"one\"}\n{\"seq\":2,\"channel\":\"ui\",\"agent\":\"A\",\"text\":\"two\"}\n{\"seq\":").unwrap();
        let data = snapshot(root, session, None).unwrap();
        let main = snapshot(root, session, Some("main")).unwrap();
        assert_eq!(main["posts"].as_array().unwrap().len(), 1);
        assert_eq!(main["posts"][0]["text"], "one");
        assert_eq!(data["members"][0]["stopped"], true);
        assert!(!data.to_string().contains("private"));
        assert_eq!(data["posts"][0]["text"], "two");
        assert_eq!(data["posts"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot(root, "76543210", None).unwrap(), json!({}));
        assert!(snapshot(root, "../01234567", None).is_err());
        fs::write(dir.join("members.json"), "{").unwrap();
        assert!(snapshot(root, session, None).is_err());
    }
}

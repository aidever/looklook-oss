//! 换账号时只处理当前分支未完成的一轮，保留已完成轮次的签名。
use super::{Binding, Event, Inst};
use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub(super) async fn clean(inst: &Inst, binding: &Binding) {
    let path = binding.transcript_path.clone();
    if !super::valid_transcript_path(&path) || path.file_stem().and_then(|s| s.to_str()) != Some(&binding.session_id) {
        return;
    }
    match tokio::task::spawn_blocking(move || rewrite(&path)).await {
        Ok(Ok(true)) => {
            *inst.tr.lock().await = None;
            let _ = inst.tx.send(Event::Reset);
        }
        Ok(Ok(false)) => {}
        Ok(Err(e)) => tracing::warn!(error = %e, "换账号时未能清理末尾思考"),
        Err(e) => tracing::warn!(error = %e, "换账号时清理任务退出"),
    }
}

fn rewrite(path: &Path) -> io::Result<bool> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Ok(false);
    }
    let original = fs::read_to_string(path)?;
    let Some(updated) = trim_last(&original) else { return Ok(false) };
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(updated.as_bytes())?;
    temp.as_file().sync_all()?;
    // 旧进程退出后仍可能有标题等追加，不能覆盖新内容。
    if fs::read(path)? != original.as_bytes() {
        return Ok(false);
    }
    temp.persist(path)?;
    Ok(true)
}

// 标在保留下来的记录上，避免同一轮连续换号时逐个删掉更早的块。
const CLEANED: &str = "looklookThinkingRemoved";

fn trim_last(input: &str) -> Option<String> {
    let lines: Vec<_> = input.split_inclusive('\n').collect();
    let mut next: Option<String> = None;
    let mut interrupted = false;
    for (index, line) in lines.iter().enumerate().rev() {
        let mut row: Value = serde_json::from_str(line).ok()?;
        let Some(kind @ ("assistant" | "user" | "system" | "attachment")) = row["type"].as_str() else { continue };
        if row["isSidechain"] == true || next.as_ref().is_some_and(|id| row["uuid"] != *id) {
            continue;
        }
        if row[CLEANED] == true || row["subtype"] == "compact_boundary" {
            return None;
        }
        let id = row["uuid"].as_str()?.to_owned();
        let parent = row["parentUuid"].as_str()?.to_owned();
        next = Some(parent.clone());
        let content = &row["message"]["content"];
        match kind {
            "user" => {
                let text = content.as_str().or_else(|| content[0]["text"].as_str()).unwrap_or_default();
                if text.starts_with("[Request interrupted by user") {
                    interrupted = true;
                } else if !content.as_array()?.iter().all(|b| b["type"] == "tool_result") {
                    return None;
                }
            }
            "assistant" => {
                if row["isApiErrorMessage"] == true {
                    interrupted = true;
                    continue;
                }
                let blocks = content.as_array()?;
                match row["message"]["stop_reason"].as_str() {
                    Some("tool_use" | "max_tokens" | "pause_turn") => interrupted = true,
                    Some(_) => return None,
                    None if !interrupted => {
                        interrupted = matches!(blocks.last()?["type"].as_str(), Some("thinking" | "redacted_thinking" | "tool_use"));
                        if !interrupted {
                            return None;
                        }
                    }
                    None => {}
                }
                let Some(pos) = blocks.iter().rposition(|b| matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking"))) else {
                    continue;
                };
                row["message"]["content"].as_array_mut()?.remove(pos);
                return splice(input, &lines, index, row, &id, &parent);
            }
            _ => {}
        }
    }
    None
}

// Claude 常把一个块单独存一行。删空时让下一条记录和 last-prompt 指向上一级。
fn splice(input: &str, lines: &[&str], index: usize, mut row: Value, id: &str, parent: &str) -> Option<String> {
    let remove_row = row["message"]["content"].as_array()?.is_empty();
    let mut output = String::with_capacity(input.len());
    let mut found_parent = false;
    let mut children = 0;
    for (i, raw) in lines.iter().enumerate() {
        if i == index {
            if !remove_row {
                row[CLEANED] = true.into();
                output.push_str(&format!("{row}\n"));
            }
            continue;
        }
        if raw.contains(id) || raw.contains(parent) {
            let mut record: Value = serde_json::from_str(raw).ok()?;
            if record["uuid"] == id {
                return None;
            }
            if record["uuid"] == parent && i < index {
                found_parent = true;
                if remove_row {
                    record[CLEANED] = true.into();
                    output.push_str(&format!("{record}\n"));
                    continue;
                }
            }
            if record["parentUuid"] == id {
                children += 1;
                if children > 1 || record["isSidechain"] == true {
                    return None;
                }
            }
            if remove_row && (record["parentUuid"] == id || record["leafUuid"] == id) {
                for key in ["parentUuid", "leafUuid"] {
                    if record[key] == id {
                        record[key] = parent.into();
                    }
                }
                output.push_str(&format!("{record}\n"));
                continue;
            }
        }
        output.push_str(raw);
    }
    found_parent.then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(kind: &str, id: &str, parent: &str, content: Value, stop: Option<&str>) -> Value {
        json!({"type":kind, "uuid":id, "parentUuid":parent, "message":{"content":content, "stop_reason":stop}})
    }

    fn transcript(rows: &[Value]) -> String {
        rows.iter().map(|v| format!("{v}\n")).collect()
    }

    fn prompt() -> Value {
        row("user", "u", "root", json!("hello"), None)
    }

    fn thinking() -> Value {
        row("assistant", "t", "u", json!([{"type":"thinking","signature":"test"}]), None)
    }

    #[test]
    fn interrupted_tool_round_keeps_calls_results_and_earlier_thinking() {
        let mut t = thinking();
        t["message"]["stop_reason"] = "tool_use".into();
        let call = row("assistant", "call", "t", json!([{"type":"tool_use","id":"tool1"}]), Some("tool_use"));
        let result = row("user", "result", "call", json!([{"type":"tool_result","tool_use_id":"tool1"}]), None);
        let stop = row("user", "stop", "result", json!([{"type":"text","text":"[Request interrupted by user]"}]), None);
        let earlier = row("assistant", "first", "u", json!([{"type":"thinking"}]), Some("tool_use"));
        t["parentUuid"] = "first".into();
        let input = transcript(&[prompt(), earlier, t, call.clone(), result.clone(), stop.clone()]);
        let out = trim_last(&input).unwrap();
        let rows: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[1]["message"]["content"][0]["type"], "thinking");
        assert_eq!(rows[2]["parentUuid"], "first");
        assert_eq!(rows[2]["message"], call["message"]);
        assert_eq!(rows[3], result);
        assert_eq!(rows[4], stop);
        assert!(trim_last(&out).is_none());
    }

    #[test]
    fn rate_limit_only_removes_last_block_of_mixed_message() {
        let mut error = row("assistant", "limit", "t", json!([{"type":"text","text":"limit"}]), Some("end_turn"));
        error["isApiErrorMessage"] = true.into();
        let mut mixed = thinking();
        let blocks = &mut mixed["message"]["content"];
        *blocks = json!([{"type":"thinking"},{"type":"redacted_thinking","data":"hidden"},{"type":"text","text":"ok"},{"type":"tool_use","id":"call"}]);
        let input = transcript(&[prompt(), mixed, error.clone()]);
        let out = trim_last(&input).unwrap();
        assert!(!out.contains("hidden"));
        assert!(out.contains("thinking") && out.contains("ok") && out.contains("call"));
        assert!(out.ends_with(&format!("{error}\n")));
        assert!(trim_last(&out).is_none());
    }

    #[test]
    fn no_edit_on_completed_turn_new_prompt_or_unrelated_branch() {
        let end = row("assistant", "end", "t", json!([{"type":"text","text":"done"}]), Some("end_turn"));
        let new = row("user", "new", "t", json!("next"), None);
        let branch = row("assistant", "branch", "u", json!([{"type":"tool_use"}]), Some("tool_use"));
        for last in [end, new, branch] {
            assert!(trim_last(&transcript(&[prompt(), thinking(), last])).is_none());
        }
        let mut complete = thinking();
        complete["message"]["stop_reason"] = "end_turn".into();
        assert!(trim_last(&transcript(&[prompt(), complete])).is_none());
    }

    #[test]
    fn shared_thinking_and_sidechains_are_left_alone() {
        let call = row("assistant", "call", "t", json!([{"type":"tool_use"}]), Some("tool_use"));
        let fork = row("assistant", "fork", "t", json!([{"type":"tool_use"}]), Some("tool_use"));
        assert!(trim_last(&transcript(&[prompt(), thinking(), call, fork])).is_none());
        let mut side = thinking();
        side["isSidechain"] = true.into();
        assert!(trim_last(&transcript(&[prompt(), side])).is_none());
    }

    #[test]
    fn file_rewrite_repairs_leaf_and_skips_broken_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.jsonl");
        let input = transcript(&[prompt(), thinking(), json!({"type":"last-prompt","leafUuid":"t"})]);
        let broken = format!("{input}{{");
        fs::write(&path, &broken).unwrap();
        assert!(!rewrite(&path).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        fs::write(&path, input).unwrap();
        assert!(rewrite(&path).unwrap());
        let out = fs::read_to_string(&path).unwrap();
        assert_eq!(out.lines().count(), 2);
        assert!(out.contains(r#""leafUuid":"u""#));
        assert!(!rewrite(&path).unwrap());
    }
}

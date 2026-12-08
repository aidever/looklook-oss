//! 会后自动拉飞书妙记逐字稿（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §5）：
//!
//! 1. 收到 `vc.meeting.all_meeting_ended_v1` 事件，提取会议 id、主题和参与者 `open_id`；
//! 2. 查绑定了项目且打开 `auto_minutes` 的飞书群，判断参与者里是否有人在这个群里；
//! 3. 启动异步轮询（默认 5 分钟后开始，若录制接口报 `124002` 表示还在生成，每 5 分钟重试，最多 1 小时）；
//! 4. 从录制链接里提取 `minute_token`，调 `GET /open-apis/minutes/v1/minutes/{token}/transcript` 导出带说话人和时间的逐字稿；
//! 5. 存成 `<project>/妙记/<YYYY-MM-DD>-<topic>.md` 并在群里发“已入库”卡片；如果妙记不允许导出（`2091005`），发卡片写明原因。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use serde_json::Value;

use super::{card, code_of, tabs, Api};
use crate::gateway::App;
use crate::notify::{load_feishu, load_rules, page_url, tr};

/// 录制还在生成中（飞书 VC 接口错误码）
pub const ERR_RECORDING_GENERATING: i64 = 124002;
/// 妙记未开启导出逐字稿权限（飞书妙记接口错误码）
pub const ERR_EXPORT_NOT_ALLOWED: i64 = 2091005;

/// 轮询等待配置（测试里可注入毫秒级延迟，秒跑完）
#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    pub initial_delay: Duration,
    pub retry_interval: Duration,
    pub max_wait: Duration,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_secs(5 * 60),
            retry_interval: Duration::from_secs(5 * 60),
            max_wait: Duration::from_secs(60 * 60),
        }
    }
}

/// 从 `vc.meeting.all_meeting_ended_v1` 事件里解析出的会议信息
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingEnded {
    pub meeting_id: String,
    pub topic: String,
    /// YYYY-MM-DD（优先取会议开始时间戳，取不到用当前本地日期）
    pub date: String,
    /// 会议主持人 + 参与者的 open_id（已去重）
    pub participants: Vec<String>,
}

/// 妙记导入结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MinutesOutcome {
    /// 已保存 Markdown 并在群里发了“已入库”卡片
    Imported { path: PathBuf, minute_token: String },
    /// 妙记不允许导出（2091005），已在群里发了原因卡片
    ExportDenied { minute_token: String, reason: String },
    /// 超过了最大等待时间仍没拿到录制链接
    TimedOut,
}

impl MeetingEnded {
    /// 从事件 `event` 对象解析
    pub fn from_event(ev: &Value) -> Option<Self> {
        let m = if ev["meeting"].is_object() { &ev["meeting"] } else { ev };
        let meeting_id = m["id"].as_str().or(m["meeting_id"].as_str()).filter(|s| !s.is_empty())?.to_string();
        let topic = m["topic"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("未命名会议").to_string();
        let start_secs = m["start_time"].as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| m["start_time"].as_i64());
        let date = date_from_unix_secs(start_secs);
        let mut participants = Vec::new();
        let mut push_id = |v: &Value| {
            let oid = v["id"]["open_id"].as_str().or(v["open_id"].as_str()).or(v["user_id"]["open_id"].as_str()).unwrap_or_default();
            if !oid.is_empty() && !participants.iter().any(|x| x == oid) {
                participants.push(oid.to_string());
            }
        };
        push_id(&m["host_user"]);
        for key in ["participants", "participant_list"] {
            for p in m[key].as_array().into_iter().flatten() {
                push_id(p);
            }
        }
        for p in ev["participants"].as_array().into_iter().flatten() {
            push_id(p);
        }
        Some(Self { meeting_id, topic, date, participants })
    }
}

fn date_from_unix_secs(secs: Option<i64>) -> String {
    if let Some(ts) = secs.filter(|&s| s > 0) {
        if let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ts) {
            return format!("{:04}-{:02}-{:02}", dt.year(), u8::from(dt.month()), dt.day());
        }
    }
    let (y, m, d, _, _, _) = crate::util::local_now();
    format!("{y:04}-{m:02}-{d:02}")
}

/// 从录制链接里提取 `minute_token`（如 `https://xxx.feishu.cn/minutes/obcn12345?from=vc` → `obcn12345`）
pub fn extract_minute_token(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
    let (_, rest) = clean.rsplit_once("/minutes/")?;
    let token = rest.split('/').next().unwrap_or_default().trim();
    (!token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).then(|| token.to_string())
}

/// 清理文件名里的非法字符
pub fn sanitize_topic(topic: &str) -> String {
    let mut s: String = topic
        .trim()
        .chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c })
        .take(60)
        .collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s = s.trim_matches(['-', '.', ' ']).to_string();
    if s.is_empty() { "meeting".into() } else { s }
}

/// 把逐字稿拼成落盘的 Markdown 文档
pub fn format_transcript_md(meeting: &MeetingEnded, recording_url: &str, transcript: &str) -> String {
    let body = transcript.trim();
    format!(
        "# {topic}\n\n\
         - 日期：{date}\n\
         - 会议 ID：`{id}`\n\
         - 飞书妙记：{url}\n\n\
         ## 逐字稿\n\n\
         {body}\n",
        topic = meeting.topic,
        date = meeting.date,
        id = meeting.meeting_id,
        url = recording_url,
        body = body,
    )
}

impl Api {
    /// 获取会议录制链接（`GET /open-apis/vc/v1/meetings/{meeting_id}/recording`）
    pub async fn meeting_recording(&self, meeting_id: &str) -> Result<String> {
        let d = self.call(reqwest::Method::GET, &format!("/open-apis/vc/v1/meetings/{meeting_id}/recording"), &Value::Null).await?;
        d["recording"]["url"].as_str().filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| anyhow!("录制链接还没有生成"))
    }

    /// 导出妙记逐字稿（带说话人与时间戳，`GET /open-apis/minutes/v1/minutes/{token}/transcript`）
    pub async fn minute_transcript(&self, minute_token: &str) -> Result<String> {
        let path = format!("/open-apis/minutes/v1/minutes/{minute_token}/transcript?need_speaker=true&need_timestamp=true&file_format=txt");
        self.call_text(reqwest::Method::GET, &path).await
    }
}

/// 找出参与者命中的、且开了 `auto_minutes` 的绑定群：`(chat_id, project)`
pub async fn matching_groups(app: &App, api: &Api, participants: &[String]) -> Vec<(String, String)> {
    if participants.is_empty() {
        return vec![];
    }
    let bindings = crate::feishu_bot::load_group_bindings(&app.store);
    let mut matched = Vec::new();
    for proj in app.members.projects() {
        for chat_id in &proj.groups {
            let enabled = bindings.get(chat_id).is_some_and(|b| b.auto_minutes);
            if !enabled {
                continue;
            }
            // 先查本地成员表里已知的群关系，再兜底查一次群成员接口（主人 / 邀请进来的成员也算）
            let local_hit = participants.iter().any(|oid| {
                app.members.by_open_id(oid).is_some_and(|m| m.groups.iter().any(|g| g == chat_id))
            });
            let hit = if local_hit {
                true
            } else {
                match api.chat_member_ids(chat_id).await {
                    Ok(ids) => participants.iter().any(|oid| ids.iter().any(|id| id == oid)),
                    Err(e) => {
                        tracing::debug!(chat = %chat_id, error = %e, "妙记：查群成员失败");
                        false
                    }
                }
            };
            if hit {
                matched.push((chat_id.clone(), proj.project.clone()));
            }
        }
    }
    matched
}

/// 收到 `vc.meeting.all_meeting_ended_v1` 事件的入口：匹配到开了自动拉妙记的群后，起后台轮询任务
pub async fn on_meeting_ended(app: &App, ev: &Value) {
    let Some(meeting) = MeetingEnded::from_event(ev) else { return };
    let Some(f) = load_feishu(&app.store) else { return };
    let api = app.notify.api(&f);
    let targets = matching_groups(app, &api, &meeting.participants).await;
    if targets.is_empty() {
        return;
    }
    let en = load_rules(&app.store).lang.starts_with("en");
    let base_url = page_url(app, "").trim_end_matches('/').to_string();
    let dev = crate::gateway::members_api::own_device(app);
    tracing::info!(meeting = %meeting.meeting_id, topic = %meeting.topic, groups = targets.len(), "妙记：会议结束，准备轮询录制");
    for (chat_id, project) in targets {
        let api = api.clone();
        let meeting = meeting.clone();
        let base_url = base_url.clone();
        let dev = dev.clone();
        tokio::spawn(async move {
            match import_meeting_minutes(&api, &meeting, &chat_id, &project, &base_url, &dev, en, PollConfig::default()).await {
                Ok(MinutesOutcome::Imported { path, .. }) => tracing::info!(meeting = %meeting.meeting_id, path = %path.display(), "妙记：已自动入库"),
                Ok(MinutesOutcome::ExportDenied { .. }) => tracing::info!(meeting = %meeting.meeting_id, "妙记：不允许导出，已通知群"),
                Ok(MinutesOutcome::TimedOut) => tracing::warn!(meeting = %meeting.meeting_id, "妙记：等待录制超时（1 小时）"),
                Err(e) => tracing::warn!(meeting = %meeting.meeting_id, error = %e, "妙记：自动导入失败"),
            }
        });
    }
}

/// 执行单次会议的轮询 → 导出 → 落盘 → 群发卡片流程（方便单元测试直接注入 `PollConfig`）
pub async fn import_meeting_minutes(
    api: &Api,
    meeting: &MeetingEnded,
    chat_id: &str,
    project: &str,
    base_url: &str,
    // 本机设备 id：链接带 `ll_dev`，主人有几台电脑时成员点开也到这台（见 members_api::own_device）
    dev: &str,
    en: bool,
    cfg: PollConfig,
) -> Result<MinutesOutcome> {
    if !cfg.initial_delay.is_zero() {
        tokio::time::sleep(cfg.initial_delay).await;
    }
    let started = Instant::now();
    let recording_url = loop {
        match api.meeting_recording(&meeting.meeting_id).await {
            Ok(url) => break url,
            Err(e) if code_of(&e) == Some(ERR_RECORDING_GENERATING) => {
                if started.elapsed() >= cfg.max_wait {
                    return Ok(MinutesOutcome::TimedOut);
                }
                tokio::time::sleep(cfg.retry_interval).await;
            }
            Err(e) => return Err(e),
        }
    };
    let token = extract_minute_token(&recording_url).ok_or_else(|| anyhow!("录制链接里找不到妙记 token：{recording_url}"))?;
    let proj_name = tabs::project_tab_name(project);
    let open_url = tabs::project_tab_url(base_url, project, dev);
    match api.minute_transcript(&token).await {
        Ok(transcript) => {
            let dir = Path::new(project).join("妙记");
            tokio::fs::create_dir_all(&dir).await?;
            let filename = format!("{}-{}.md", meeting.date, sanitize_topic(&meeting.topic));
            let full_path = dir.join(&filename);
            let md = format_transcript_md(meeting, &recording_url, &transcript);
            tokio::fs::write(&full_path, md).await?;
            let rel = format!("妙记/{filename}");
            let c = card::minutes_imported_card(en, &meeting.topic, &proj_name, Some(&rel), None, &open_url);
            let _ = api.send_card_to_chat(chat_id, &c).await;
            Ok(MinutesOutcome::Imported { path: full_path, minute_token: token })
        }
        Err(e) if code_of(&e) == Some(ERR_EXPORT_NOT_ALLOWED) => {
            let reason = tr(
                en,
                "该飞书妙记未开启「允许导出文字记录」权限（错误码 2091005），请会议组织者在妙记设置中开启或手动导入。",
                "This Feishu Minutes recording does not allow transcript export (code 2091005). Ask the host to enable export or import manually.",
            );
            let c = card::minutes_imported_card(en, &meeting.topic, &proj_name, None, Some(&reason), &open_url);
            let _ = api.send_card_to_chat(chat_id, &c).await;
            Ok(MinutesOutcome::ExportDenied { minute_token: token, reason })
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feishu::fake::Fake;
    use serde_json::json;

    fn fast_poll() -> PollConfig {
        PollConfig { initial_delay: Duration::from_millis(1), retry_interval: Duration::from_millis(1), max_wait: Duration::from_secs(5) }
    }

    fn sample_meeting(id: &str, topic: &str) -> MeetingEnded {
        MeetingEnded { meeting_id: id.into(), topic: topic.into(), date: "2026-12-06".into(), participants: vec!["ou_grp".into()] }
    }

    #[test]
    fn parse_event_and_token() {
        let ev = json!({
            "meeting": {
                "id": "m_123",
                "topic": "产品评审/周会",
                "start_time": "1733443200",
                "host_user": { "id": { "open_id": "ou_host" } },
                "participants": [
                    { "id": { "open_id": "ou_host" } },
                    { "id": { "open_id": "ou_p1" } },
                ]
            }
        });
        let m = MeetingEnded::from_event(&ev).unwrap();
        assert_eq!(m.meeting_id, "m_123");
        assert_eq!(m.topic, "产品评审/周会");
        assert_eq!(m.participants, vec!["ou_host", "ou_p1"]);
        assert_eq!(sanitize_topic(&m.topic), "产品评审-周会");
        assert_eq!(extract_minute_token("https://demo.feishu.cn/minutes/obcn_ok_001?from=vc"), Some("obcn_ok_001".into()));
        assert_eq!(extract_minute_token("https://demo.feishu.cn/other/abc"), None);
    }

    #[tokio::test]
    async fn minutes_happy_path() {
        let fake = Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().display().to_string();

        let out = import_meeting_minutes(&api, &sample_meeting("meeting_ok", "需求对齐会"), "oc_group", &proj, "https://u.test", "", false, fast_poll()).await.unwrap();
        let MinutesOutcome::Imported { path, minute_token } = out else { panic!("expected Imported, got {out:?}") };
        assert_eq!(minute_token, "obcn_ok_001");
        assert!(path.ends_with("妙记/2026-12-06-需求对齐会.md"));
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(md.contains("# 需求对齐会") && md.contains("张三 00:00:05") && md.contains("飞书群绑定和妙记自动导入本周完成"));

        let card_req = fake.reqs().into_iter().find(|r| r.method == "POST" && r.path.contains("receive_id_type=chat_id")).unwrap();
        assert!(card_req.text().contains("会议妙记已入库") && card_req.text().contains("2026-12-06-需求对齐会.md"));
    }

    #[tokio::test]
    async fn minutes_retry_124002() {
        let fake = Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().display().to_string();

        let out = import_meeting_minutes(&api, &sample_meeting("meeting_retry_1", "复盘会"), "oc_group", &proj, "https://u.test", "", false, fast_poll()).await.unwrap();
        assert!(matches!(out, MinutesOutcome::Imported { ref minute_token, .. } if minute_token == "obcn_retry_001"));
        assert_eq!(*fake.recording_calls.lock().unwrap().get("meeting_retry_1").unwrap(), 3);
    }

    #[tokio::test]
    async fn minutes_export_denied_2091005() {
        let fake = Fake::start().await;
        let api = Api::at(Box::leak(fake.base.clone().into_boxed_str()), "cli_a", "sec");
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().display().to_string();

        let out = import_meeting_minutes(&api, &sample_meeting("meeting_denied_1", "保密会"), "oc_group", &proj, "https://u.test", "", false, fast_poll()).await.unwrap();
        assert!(matches!(out, MinutesOutcome::ExportDenied { ref minute_token, .. } if minute_token == "obcn_denied_001"));
        assert!(!dir.path().join("妙记").exists(), "导出被拒时不建文件");

        let card_req = fake.reqs().into_iter().find(|r| r.method == "POST" && r.path.contains("receive_id_type=chat_id")).unwrap();
        assert!(card_req.text().contains("会议妙记未能导入") && card_req.text().contains("2091005"));
    }
}

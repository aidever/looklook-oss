//! 多人协作（原来是要授权的 team 插件，现在是普通功能）：
//!
//! - **操作员签名**：新开的会话记下是谁开的（`created_by`），会话列表能“只看我的”或按人看。默认关（一个人用时不显示这些）。
//! - **飞书群成员提问（只读）**：默认关。群里不是主人的人 @ 机器人时，这里决定答不答（开关、群白名单、
//!   每人/每群/每天限次、问题长度）；答的话 feishu_bot 开一次性的只读会话回答（只读闸门见 assistant::ask_gate）。
//!
//! 设置、最近见过的群、记录存在 kv（`team.*`）；限流按滑动窗口记在内存里（重启清零：上限是防刷屏，不是计费）。
//! 记录最多 200 条，只存问题开头 80 个字，不存答案。以前装过 team 插件的：第一次启动时把它的设置和记录接过来，插件卸掉。

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use looklook_protocol::plugin::{self as proto, GroupDecision, GroupMessage};
use serde::{Deserialize, Serialize};

use crate::store::Store;

const HOUR: i64 = 3600 * 1000;
const DAY: i64 = 24 * HOUR;
const LOG_MAX: usize = 200;
const SEEN_MAX: usize = 30;
const PREVIEW: usize = 80;

const K_SETTINGS: &str = "team.settings";
const K_LOG: &str = "team.log";
const K_GROUPS: &str = "team.groups";

/// 以前的多人协作插件名（接过它的数据后卸掉；插件目录里也不再列出）
pub const OLD_PLUGIN: &str = "team";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 新建会话记下是谁开的
    pub operator: bool,
    /// 群成员 @ 机器人提问
    pub group_ask: bool,
    /// 只许这些群（chat_id）；空 = 机器人在的群都行
    pub groups: Vec<String>,
    pub per_user_hour: u32,
    pub per_group_hour: u32,
    pub per_day: u32,
    /// 问题最长多少字
    pub max_chars: u32,
    /// 只读会话的工作目录（绝对路径）；空 = 看看给的空目录
    pub workdir: String,
    pub timeout_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { operator: false, group_ask: false, groups: vec![], per_user_hour: 5, per_group_hour: 20, per_day: 100, max_chars: 1000, workdir: String::new(), timeout_secs: proto::ASK_TIMEOUT_DEFAULT }
    }
}

impl Settings {
    /// 收进合理范围（界面传来的、手改坏的）
    pub fn clamp(mut self) -> Self {
        self.groups = self.groups.into_iter().map(|g| g.trim().to_string()).filter(|g| !g.is_empty() && g.len() <= 100).take(50).collect();
        self.groups.dedup();
        self.per_user_hour = self.per_user_hour.clamp(1, 100);
        self.per_group_hour = self.per_group_hour.clamp(1, 500);
        self.per_day = self.per_day.clamp(1, 2000);
        self.max_chars = self.max_chars.clamp(20, proto::ASK_QUESTION_MAX as u32);
        self.workdir = self.workdir.trim().to_string();
        self.timeout_secs = self.timeout_secs.clamp(30, proto::ASK_TIMEOUT_MAX);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: i64,
    pub ask_id: String,
    pub chat_id: String,
    pub sender: String,
    pub sender_name: String,
    pub question: String,
    /// `asked`（还没答完）、`limited`、`too_long`、答完的 `answered`/`failed`/`timeout`/`busy`/`unavailable`
    pub outcome: String,
    #[serde(default)]
    pub secs: u64,
    #[serde(default)]
    pub answer_chars: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeenGroup {
    pub chat_id: String,
    pub last_at: i64,
}

#[derive(Default)]
struct Windows {
    users: HashMap<String, VecDeque<i64>>,
    groups: HashMap<String, VecDeque<i64>>,
    all: VecDeque<i64>,
}

fn trim_before(q: &mut VecDeque<i64>, since: i64) {
    while q.front().is_some_and(|t| *t <= since) {
        q.pop_front();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 拒绝的话（中英都给，群里的人不一定说中文）
fn say(zh: &str, en: &str) -> String {
    format!("{zh}\n{en}")
}

pub struct Team {
    store: Arc<Store>,
    settings: Mutex<Settings>,
    windows: Mutex<Windows>,
    log: Mutex<VecDeque<LogEntry>>,
    seen: Mutex<Vec<SeenGroup>>,
}

impl Team {
    pub fn new(store: Arc<Store>) -> Self {
        let get = |k: &str| store.get::<serde_json::Value>(k).ok().flatten();
        let settings: Settings = get(K_SETTINGS).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let log: VecDeque<LogEntry> = get(K_LOG).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let seen: Vec<SeenGroup> = get(K_GROUPS).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        Self { store, settings: Mutex::new(settings.clamp()), windows: Default::default(), log: Mutex::new(log), seen: Mutex::new(seen) }
    }

    fn save(&self, key: &str, v: &impl Serialize) {
        if let Err(e) = self.store.set(key, v) {
            tracing::warn!(error = %e, key, "多人协作：存不进去");
        }
    }

    /// 以前 team 插件的数据目录（`settings.json`、`log.json`、`groups.json`）：这里还没设置过时接过来
    pub fn import_old(&self, dir: &Path) -> bool {
        if self.store.get::<serde_json::Value>(K_SETTINGS).ok().flatten().is_some() {
            return false;
        }
        let read = |f: &str| std::fs::read(dir.join(f)).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let Some(s) = read("settings.json").and_then(|v| serde_json::from_value::<Settings>(v).ok()) else { return false };
        self.set_settings(s);
        if let Some(l) = read("log.json").and_then(|v| serde_json::from_value::<VecDeque<LogEntry>>(v).ok()) {
            self.save(K_LOG, &l);
            *lock(&self.log) = l;
        }
        if let Some(g) = read("groups.json").and_then(|v| serde_json::from_value::<Vec<SeenGroup>>(v).ok()) {
            self.save(K_GROUPS, &g);
            *lock(&self.seen) = g;
        }
        true
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    pub fn set_settings(&self, s: Settings) -> Settings {
        let s = s.clamp();
        *lock(&self.settings) = s.clone();
        self.save(K_SETTINGS, &s);
        s
    }

    pub fn operator(&self) -> bool {
        lock(&self.settings).operator
    }

    pub fn log(&self) -> Vec<LogEntry> {
        lock(&self.log).iter().rev().cloned().collect()
    }

    pub fn seen(&self) -> Vec<SeenGroup> {
        let mut v = lock(&self.seen).clone();
        v.sort_by_key(|g| std::cmp::Reverse(g.last_at));
        v
    }

    /// 最近 24 小时答的次数
    pub fn today(&self, now: i64) -> usize {
        let mut w = lock(&self.windows);
        trim_before(&mut w.all, now - DAY);
        w.all.len()
    }

    fn push_log(&self, e: LogEntry) {
        let mut l = lock(&self.log);
        l.push_back(e);
        while l.len() > LOG_MAX {
            l.pop_front();
        }
        self.save(K_LOG, &*l);
    }

    fn note_group(&self, chat: &str, now: i64) {
        let mut s = lock(&self.seen);
        match s.iter_mut().find(|g| g.chat_id == chat) {
            // 一分钟内不重复写
            Some(g) if now - g.last_at < 60_000 => return,
            Some(g) => g.last_at = now,
            None => s.push(SeenGroup { chat_id: chat.to_string(), last_at: now }),
        }
        s.sort_by_key(|g| std::cmp::Reverse(g.last_at));
        s.truncate(SEEN_MAX);
        self.save(K_GROUPS, &*s);
    }

    /// 现在开着的功能（状态接口给界面看）
    pub fn features(&self) -> Vec<String> {
        let s = self.settings();
        let mut f = vec![];
        if s.operator {
            f.push(proto::FEATURE_OPERATOR.to_string());
        }
        if s.group_ask {
            f.push(proto::FEATURE_GROUP_ASK.to_string());
        }
        f
    }

    /// 群里有人 @ 了机器人：答不答、怎么回
    pub fn decide(&self, m: &GroupMessage, now: i64) -> GroupDecision {
        let s = self.settings();
        if m.chat_id.is_empty() || m.sender.is_empty() {
            return GroupDecision::Ignore;
        }
        self.note_group(&m.chat_id, now);
        if !s.group_ask || (!s.groups.is_empty() && !s.groups.contains(&m.chat_id)) {
            return GroupDecision::Ignore;
        }
        let q = m.text.trim();
        let entry = |outcome: &str, ask_id: &str| LogEntry {
            at: now,
            ask_id: ask_id.to_string(),
            chat_id: m.chat_id.clone(),
            sender: m.sender.clone(),
            sender_name: m.sender_name.clone(),
            question: q.chars().take(PREVIEW).collect(),
            outcome: outcome.to_string(),
            secs: 0,
            answer_chars: 0,
        };
        if q.chars().count() < 2 {
            return GroupDecision::Reply { text: say("@ 我的时候把问题写在后面就行。", "Write your question after the @ mention.") };
        }
        if q.chars().count() > s.max_chars as usize {
            self.push_log(entry("too_long", ""));
            return GroupDecision::Reply { text: say(&format!("问题太长了（最多 {} 个字），精简一下再问吧。", s.max_chars), &format!("That question is too long (max {} characters).", s.max_chars)) };
        }
        let limited = {
            let mut w = lock(&self.windows);
            trim_before(&mut w.all, now - DAY);
            let user = w.users.entry(m.sender.clone()).or_default();
            trim_before(user, now - HOUR);
            let user_n = user.len();
            let user_first = user.front().copied();
            let group = w.groups.entry(m.chat_id.clone()).or_default();
            trim_before(group, now - HOUR);
            let group_n = group.len();
            let group_first = group.front().copied();
            let mins = |first: Option<i64>| (((first.unwrap_or(now) + HOUR - now).max(60_000) + 59_999) / 60_000).to_string();
            if user_n >= s.per_user_hour as usize {
                Some(say(&format!("你这个小时问得有点多了，{} 分钟后再问吧。", mins(user_first)), &format!("You've asked a lot this hour; try again in {} min.", mins(user_first))))
            } else if group_n >= s.per_group_hour as usize {
                Some(say(&format!("这个群这个小时问得有点多了，{} 分钟后再问吧。", mins(group_first)), &format!("This group has asked a lot this hour; try again in {} min.", mins(group_first))))
            } else if w.all.len() >= s.per_day as usize {
                Some(say("今天能答的问题用完了，明天再来吧。", "Today's question limit is used up; please come back tomorrow."))
            } else {
                w.users.entry(m.sender.clone()).or_default().push_back(now);
                w.groups.entry(m.chat_id.clone()).or_default().push_back(now);
                w.all.push_back(now);
                // 不活跃的人别一直占内存
                w.users.retain(|_, q| q.back().is_some_and(|t| now - t < HOUR));
                w.groups.retain(|_, q| q.back().is_some_and(|t| now - t < HOUR));
                None
            }
        };
        if let Some(text) = limited {
            self.push_log(entry("limited", ""));
            return GroupDecision::Reply { text };
        }
        let ask_id = crate::util::random_id(12);
        self.push_log(entry("asked", &ask_id));
        let mut question = q.to_string();
        if m.attachments {
            question.push_str("\n\n（提问的人还发了图片或文件，这里看不到。）");
        }
        GroupDecision::Ask { question, workdir: s.workdir, timeout_secs: s.timeout_secs, ask_id }
    }

    /// 答完了：补上结果
    pub fn done(&self, d: &proto::AskDone) {
        let mut l = lock(&self.log);
        if let Some(e) = l.iter_mut().rev().find(|e| !d.ask_id.is_empty() && e.ask_id == d.ask_id) {
            e.outcome = d.outcome.chars().take(20).collect();
            e.secs = d.secs;
            e.answer_chars = d.answer_chars;
        }
        self.save(K_LOG, &*l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(chat: &str, who: &str, text: &str) -> GroupMessage {
        GroupMessage { chat_id: chat.into(), message_id: "m".into(), sender: who.into(), sender_name: "张三".into(), text: text.into(), attachments: false }
    }

    fn store() -> Arc<Store> {
        Arc::new(Store::memory().unwrap())
    }

    fn on(s: &Arc<Store>) -> Team {
        let t = Team::new(s.clone());
        t.set_settings(Settings { group_ask: true, per_user_hour: 2, per_group_hour: 3, per_day: 4, max_chars: 20, ..Default::default() });
        t
    }

    #[test]
    fn default_off_and_allowlist() {
        let s = store();
        let t = Team::new(s.clone());
        assert!(!t.settings().group_ask && !t.operator());
        assert!(t.features().is_empty());
        assert_eq!(t.decide(&msg("g1", "u1", "这个项目怎么跑起来"), 0), GroupDecision::Ignore);
        // 没开也记下见过的群（设置里好选）
        assert_eq!(t.seen()[0].chat_id, "g1");
        t.set_settings(Settings { group_ask: true, groups: vec!["g2".into()], ..Default::default() });
        assert_eq!(t.decide(&msg("g1", "u1", "这个项目怎么跑起来"), 0), GroupDecision::Ignore);
        assert!(matches!(t.decide(&msg("g2", "u1", "这个项目怎么跑起来"), 0), GroupDecision::Ask { .. }));
        assert_eq!(Team::new(s).settings().groups, vec!["g2"]);
    }

    #[test]
    fn limits_and_length() {
        let s = store();
        let t = on(&s);
        let ask = |t: &Team, chat: &str, who: &str, now: i64| t.decide(&msg(chat, who, "怎么跑测试"), now);
        assert!(matches!(t.decide(&msg("g", "u", "@"), 0), GroupDecision::Reply { .. }));
        assert!(matches!(t.decide(&msg("g", "u", &"长".repeat(21)), 0), GroupDecision::Reply { .. }));
        assert!(matches!(ask(&t, "g", "u", 0), GroupDecision::Ask { .. }));
        assert!(matches!(ask(&t, "g", "u", 1), GroupDecision::Ask { .. }));
        let GroupDecision::Reply { text } = ask(&t, "g", "u", 2) else { panic!() };
        assert!(text.contains("60 分钟"), "{text}");
        assert!(matches!(ask(&t, "g", "v", 3), GroupDecision::Ask { .. }));
        assert!(matches!(ask(&t, "g", "w", 4), GroupDecision::Reply { .. }));
        assert!(matches!(ask(&t, "h", "x", 5), GroupDecision::Ask { .. }));
        assert!(matches!(ask(&t, "h", "y", 6), GroupDecision::Reply { .. }));
        assert_eq!(t.today(7), 4);
        assert!(matches!(ask(&t, "g", "u", HOUR + 10), GroupDecision::Reply { .. }));
        assert!(matches!(ask(&t, "g", "u", DAY + 10), GroupDecision::Ask { .. }));
        let log = t.log();
        assert!(log.iter().any(|e| e.outcome == "limited") && log.iter().any(|e| e.outcome == "too_long"));
        assert!(log.iter().all(|e| e.question.chars().count() <= PREVIEW));
    }

    #[test]
    fn done_updates_log_and_clamp() {
        let s = store();
        let t = on(&s);
        let GroupDecision::Ask { ask_id, timeout_secs, .. } = t.decide(&msg("g", "u", "怎么跑测试"), 0) else { panic!() };
        assert_eq!(timeout_secs, proto::ASK_TIMEOUT_DEFAULT);
        t.done(&proto::AskDone { ask_id: ask_id.clone(), chat_id: "g".into(), sender: "u".into(), outcome: "answered".into(), secs: 12, answer_chars: 300 });
        let e = &Team::new(s).log()[0];
        assert_eq!((e.ask_id.as_str(), e.outcome.as_str(), e.secs), (ask_id.as_str(), "answered", 12));
        let c = Settings { per_user_hour: 0, timeout_secs: 99_999, max_chars: 1, groups: vec![" a ".into(), "".into()], ..Default::default() }.clamp();
        assert_eq!((c.per_user_hour, c.timeout_secs, c.max_chars, c.groups), (1, proto::ASK_TIMEOUT_MAX, 20, vec!["a".to_string()]));
    }

    #[test]
    fn imports_old_plugin_data_once() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("settings.json"), r#"{"operator":true,"group_ask":true,"groups":["g9"]}"#).unwrap();
        std::fs::write(d.path().join("groups.json"), r#"[{"chat_id":"g9","last_at":5}]"#).unwrap();
        let s = store();
        let t = Team::new(s.clone());
        assert!(t.import_old(d.path()));
        let got = Team::new(s.clone());
        assert!(got.operator() && got.settings().group_ask && got.seen()[0].chat_id == "g9");
        // 已经有设置了就不再覆盖
        got.set_settings(Settings::default());
        assert!(!got.import_old(d.path()));
        assert!(!Team::new(s).operator());
    }
}

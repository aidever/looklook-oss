//! 清理后台会话：会话停在后台、很久没在界面上打开过，tmux 会话和里面的程序就一直占着。
//! - 自动：设置里的“闲置后自动停止”（默认 1 小时），每分钟看一次。正在忙的（AI 在回复、等你确认，普通终端有命令在跑）不停；
//!   最近有输入或终端输出的也不停（界面没打开，但在飞书里聊、AI 自己在跑），见 [`Idle::active_at`]。
//! - 手动：会话列表的“清理后台会话”，列出在后台的会话，用户勾选、确认后停掉（[`list`]、gateway 的 `/instances/idle`）。
//!
//! 停掉 = 结束 tmux 会话和里面的程序，会话本身留着，点开就重新启动；AI 工具的会话下次启动接着原来的对话
//! （见 [`crate::instances::Instances::stop_idle`]）。

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::chat::Chat;
use crate::instances::{Instances, View};
use crate::store::Store;

const EVERY: Duration = Duration::from_secs(60);


/// 一个在后台的会话
#[derive(Debug, Serialize)]
pub struct Idle {
    pub id: String,
    pub name: String,
    pub title: Option<String>,
    pub launch: String,
    pub tool: Option<&'static str>,
    pub workdir: String,
    /// 最近一次打开（毫秒）
    pub opened_at: i64,
    /// 最近一次有动静（毫秒）：界面打开过，或者终端里有输出（飞书里聊、AI 自己在跑都算）
    pub active_at: i64,
    /// 正在忙：停掉会打断它
    pub busy: bool,
    pub keep_running: bool,
    /// 普通终端在跑的程序
    pub fg: Option<String>,
}

/// 在忙：对话界面在跑、等你确认、后台还有任务、有定时任务（/loop）、在等额度重置后自动继续；
/// 看进程认出来在忙（AI 在回复、普通终端有命令在跑）
pub(crate) fn busy(chat: &Chat, v: &View) -> bool {
    let brief = chat.brief(&v.row.id);
    let phase = brief.as_ref().and_then(|b| b["phase"].as_str());
    let background = brief.as_ref().and_then(|b| b["background"].as_array()).is_some_and(|a| !a.is_empty());
    let waiting = brief.as_ref().is_some_and(|b| b["crons"] == true || !b["limit"].is_null());
    matches!(phase, Some("running" | "approval" | "tui")) || background || waiting || v.busy == Some(true)
}

impl Idle {
    pub fn expired(&self, minutes: u32, now: i64) -> bool {
        minutes > 0 && !self.busy && !self.keep_running && now.saturating_sub(self.active_at) >= i64::from(minutes) * 60_000
    }
}

pub(crate) fn describe(instances: &Instances, chat: &Chat, v: &View, output: Option<i64>) -> Idle {
    let id = &v.row.id;
    let opened_at = instances.opened_at(id);
    let active_at = opened_at.max(output.unwrap_or(0)).max(instances.input_at(id).unwrap_or(0)).max(chat.turn_at(id));
    Idle {
        id: id.clone(),
        name: v.row.name.clone(),
        title: v.agent_title.clone(),
        launch: v.row.launch.clone(),
        tool: v.tool,
        workdir: v.row.workdir.clone(),
        opened_at,
        active_at,
        busy: busy(chat, v),
        keep_running: v.keep_running,
        fg: v.fg.clone(),
    }
}

/// 在后台跑着的会话（tmux 会话还在），很久没动静的在前
pub async fn list(instances: &Instances, chat: &Chat) -> Vec<Idle> {
    let views = instances.list().await.unwrap_or_default();
    let output = instances.output_activity().await;
    let mut out: Vec<Idle> = views
        .iter()
        .filter(|v| v.running || v.task_alive == Some(true))
        .map(|v| describe(instances, chat, v, output.get(&v.row.id).copied()))
        .collect();
    out.sort_by_key(|i| i.active_at);
    out
}

/// 停掉这些会话（用户在“清理后台会话”里勾选的），返回停掉了几个
pub async fn stop(instances: &Instances, ids: &[String]) -> usize {
    let views = instances.list().await.unwrap_or_default();
    let mut n = 0;
    for v in views.iter().filter(|v| ids.contains(&v.row.id) && (v.running || v.task_alive == Some(true))) {
        match instances.stop_idle(v).await {
            Ok(()) => n += 1,
            Err(e) => tracing::warn!(id = %v.row.id, error = ?e.code, "清理后台会话：停不掉"),
        }
    }
    n
}

/// 仅在二次确认未处于忙碌状态时停掉指定会话，防止提案到执行窗口内会话已重新忙碌时误休眠
pub async fn stop_if_idle(instances: &Instances, chat: &Chat, ids: &[String]) -> usize {
    let views = instances.list().await.unwrap_or_default();
    let mut n = 0;
    for v in views.iter().filter(|v| ids.contains(&v.row.id) && (v.running || v.task_alive == Some(true))) {
        if busy(chat, v) {
            tracing::debug!(id = %v.row.id, "二次校验发现会话已转为忙碌，跳过热休眠");
            continue;
        }
        match instances.stop_idle(v).await {
            Ok(()) => n += 1,
            Err(e) => tracing::warn!(id = %v.row.id, error = ?e.code, "清理后台会话：停不掉"),
        }
    }
    n
}

/// 自动停掉闲置超时、也没在忙的会话
pub async fn run(store: Arc<Store>, instances: Arc<Instances>, chat: Arc<Chat>) {
    loop {
        tokio::time::sleep(EVERY).await;
        let minutes = crate::settings::Settings::load(&store).idle_minutes();
        if minutes == 0 {
            continue;
        }
        let now = crate::util::system_ms();
        let Ok(views) = instances.list().await else { continue };
        let output = instances.output_activity().await;
        let mut snapshot = None;
        for v in views.into_iter().filter(|v| v.running || v.task_alive == Some(true)) {
            let id = v.row.id.clone();
            if !describe(&instances, &chat, &v, output.get(&id).copied()).expired(minutes, now) {
                continue;
            }
            match instances.stop_if_idle(v, &chat, &mut snapshot).await {
                Ok(true) => tracing::info!(minutes, %id, "自动停止闲置会话"),
                Ok(false) => {}
                Err(e) => tracing::warn!(%id, error = ?e.code, "自动停止失败"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_rechecks_activity_busy_and_exemption() {
        let mut item = Idle {
            id: "test".into(), name: String::new(), title: None, launch: String::new(), tool: None,
            workdir: String::new(), opened_at: 10, active_at: 1000, busy: false, keep_running: false, fg: None,
        };
        let now = 3_601_000;
        assert!(!item.expired(0, now));
        assert!(!item.expired(60, now - 1));
        assert!(item.expired(60, now));
        item.keep_running = true;
        assert!(!item.expired(60, now));
        item.keep_running = false;
        item.busy = true;
        assert!(!item.expired(60, now));
        item.busy = false;
        item.active_at = now;
        assert!(!item.expired(60, now));
    }
}

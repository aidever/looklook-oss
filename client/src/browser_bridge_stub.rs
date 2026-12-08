//! Windows 上的网页画面桥接替身：facet-web-bridge 只能在 Unix 上编译（要 Xvfb、进程组、libc），
//! Windows 没有这条路，接口照原样留着，状态永远是“依赖不齐”，打开画面时改为拉起 Facet 客户端窗口（browser.rs 的 profile_web_session_create）。
#![allow(dead_code)]

use std::sync::Arc;

use serde::Serialize;

pub struct BridgeConfig;

impl BridgeConfig {
    pub fn from_env() -> Self {
        BridgeConfig
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DepsStatus {
    pub xvfb: bool,
    pub pulseaudio: bool,
    pub facet_client: bool,
    pub selkies: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub active: bool,
    pub session_id: String,
    pub key: String,
    pub status: &'static str,
    pub upstream: String,
    pub display: u32,
    pub resolution: Resolution,
    pub readonly: bool,
    pub last_active_at: u64,
    pub idle_timeout_sec: u64,
}

pub struct SessionManager;

impl SessionManager {
    pub fn new(_cfg: BridgeConfig) -> Arc<Self> {
        Arc::new(SessionManager)
    }
    pub fn spawn_reaper(self: &Arc<Self>) {}
    pub fn deps_status(&self) -> DepsStatus {
        DepsStatus { xvfb: false, pulseaudio: false, facet_client: false, selkies: false, ready: false }
    }
    pub fn get_and_touch(&self, _key: &str) -> Option<SessionView> {
        None
    }
    pub fn delete(&self, _key: &str) -> bool {
        false
    }
}

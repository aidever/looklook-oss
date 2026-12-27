//! 三路并行竞速与自动热升级引擎（`MultipathRacer`）：
//!
//! 切回前台或切网的第 0 ms 并行拨号 `RelayFast`、`DirectWss/DirectQuic`、`WebRtc`：
//! - 谁先通谁先接管（通常 `RelayFast` 40–150ms 瞬通，用户立即可交互）；
//! - 低优通路接管后**不取消**正在握手的高优通路；
//! - 高优通路就绪后自动原子热迁移，并释放 `RelayFast` 节省平台带宽。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use looklook_protocol::multipath::PathKind;
use tokio::sync::{mpsc, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, info, warn};

use crate::pipe::{PhysicalPipe, PipeError};
use crate::session::MultipathSession;

/// 单条路径的拨号器（由平台实现注入：Relay WSS / Direct WSS / Direct QUIC / 原生 WebRtcPipe）。
#[async_trait]
pub trait PathDialer: Send + Sync + 'static {
    fn kind(&self) -> PathKind;
    async fn dial(&self, device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError>;
}

#[derive(Debug, Clone)]
pub struct RaceConfig {
    /// 短离开（< short_away_threshold）时先探活等待的上限（默认 250ms，替代原 2500ms）。
    pub short_away_threshold: Duration,
    pub short_away_probe_timeout: Duration,
    /// 单轮竞速总超时。
    pub race_timeout: Duration,
}

impl Default for RaceConfig {
    fn default() -> Self {
        Self {
            short_away_threshold: Duration::from_secs(5),
            short_away_probe_timeout: Duration::from_millis(250),
            race_timeout: Duration::from_secs(8),
        }
    }
}

/// 三路竞速控制器。
pub struct MultipathRacer {
    session: MultipathSession,
    dialers: Vec<Arc<dyn PathDialer>>,
    config: RaceConfig,
    promotion_task: Mutex<Option<JoinHandle<()>>>,
}

impl MultipathRacer {
    pub fn new(
        session: MultipathSession,
        dialers: Vec<Arc<dyn PathDialer>>,
        config: RaceConfig,
    ) -> Self {
        Self {
            session,
            dialers,
            config,
            promotion_task: Mutex::new(None),
        }
    }

    /// 原生生命周期切回前台钩子（Android `onStart` / iOS `sceneWillEnterForeground` 第 0 ms 调用）。
    pub async fn on_foreground(&self, device_id: &str, away: Duration) -> Result<PathKind, PipeError> {
        if away < self.config.short_away_threshold {
            if let Some(current) = self.session.active_path().await {
                if self.session.ping(self.config.short_away_probe_timeout).await {
                    debug!("short-away probe ok on {current:?}, skipping race");
                    return Ok(current);
                }
            }
        }
        self.race_and_promote(device_id).await
    }

    /// 原生网络变化钩子（Android `NetworkCallback` / iOS `NWPathMonitor` 第 0 ms 调用）。
    pub async fn on_network_changed(&self, device_id: &str) -> Result<PathKind, PipeError> {
        self.race_and_promote(device_id).await
    }

    /// 0 ms 启动全部拨号器并行竞速：
    /// - 首个成功的管道立刻 `attach_as_client` 让用户可交互，并立即返回该 `PathKind`；
    /// - 后台继续等待更高优先级通路，一旦就绪自动热迁移并关闭旧低优通路。
    pub async fn race_and_promote(&self, device_id: &str) -> Result<PathKind, PipeError> {
        if self.dialers.is_empty() {
            return Err(PipeError::Io("no path dialers configured".into()));
        }

        let (tx, mut rx) = mpsc::channel::<(PathKind, Result<Arc<dyn PhysicalPipe>, PipeError>)>(
            self.dialers.len(),
        );
        let mut dial_tasks = JoinSet::new();
        for dialer in &self.dialers {
            let d = Arc::clone(dialer);
            let dev = device_id.to_string();
            let tx_c = tx.clone();
            dial_tasks.spawn(async move {
                let kind = d.kind();
                let res = d.dial(&dev).await;
                if let Err(mpsc::error::SendError((_, Ok(pipe)))) = tx_c.send((kind, res)).await {
                    pipe.close().await;
                }
            });
        }
        drop(tx);

        // 等待第一条成功附着的通路（若已有更优活跃管道，则用 attach_if_higher_priority 防止并发竞速降级）
        let deadline = tokio::time::Instant::now() + self.config.race_timeout;
        let mut first_attached: Option<PathKind> = None;

        while let Ok(Some((kind, res))) = tokio::time::timeout_at(deadline, rx.recv()).await {
            match res {
                Ok(pipe) => {
                    let attach_res = if self.session.has_live_pipe().await {
                        self.session
                            .attach_if_higher_priority(Arc::clone(&pipe))
                            .await
                            .map(|attached| {
                                if attached { Some(kind) } else { None }
                            })
                    } else {
                        self.session
                            .attach_as_client(Arc::clone(&pipe))
                            .await
                            .map(|()| Some(kind))
                    };
                    match attach_res {
                        Ok(Some(attached_kind)) => {
                            info!("multipath first attach succeeded via {attached_kind:?}");
                            first_attached = Some(attached_kind);
                            break;
                        }
                        Ok(None) => {
                            if let Some(cur) = self.session.active_path().await {
                                first_attached = Some(cur);
                                break;
                            }
                        }
                        Err(e) => {
                            warn!("multipath attach failed on {kind:?}: {e}");
                            pipe.close().await;
                        }
                    }
                }
                Err(e) => {
                    debug!("multipath dial failed on {kind:?}: {e}");
                }
            }
        }

        let Some(initial_kind) = first_attached else {
            dial_tasks.abort_all();
            return Err(PipeError::Timeout);
        };

        // 取消前序未完成的后台升级任务，防止并发切网互相覆盖
        if let Some(prev) = self.promotion_task.lock().await.take() {
            prev.abort();
        }

        // 后台继续接收剩余通路：高优通路热升级；若首条通路已中断，迟到的备用通路也可自动接管
        let session = self.session.clone();
        let handle = tokio::spawn(async move {
            let mut best = initial_kind;
            while let Ok(Some((kind, res))) = tokio::time::timeout_at(deadline, rx.recv()).await {
                let Ok(pipe) = res else { continue };
                match session.attach_if_higher_priority(Arc::clone(&pipe)).await {
                    Ok(true) => {
                        info!("multipath auto-promoted {best:?} -> {kind:?}");
                        best = kind;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        warn!("multipath promotion to {kind:?} failed: {e}");
                        pipe.close().await;
                    }
                }
            }
            dial_tasks.abort_all();
        });
        *self.promotion_task.lock().await = Some(handle);

        Ok(initial_kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::MemoryPipe;
    use looklook_protocol::multipath::DEFAULT_REPLAY_BUFFER_BYTES;

    struct DelayedDialer {
        kind: PathKind,
        delay: Duration,
        server: MultipathSession,
        next_id: std::sync::atomic::AtomicU64,
    }

    #[async_trait]
    impl PathDialer for DelayedDialer {
        fn kind(&self) -> PathKind {
            self.kind
        }

        async fn dial(&self, _device_id: &str) -> Result<Arc<dyn PhysicalPipe>, PipeError> {
            tokio::time::sleep(self.delay).await;
            let id = self.next_id.fetch_add(2, std::sync::atomic::Ordering::Relaxed);
            let (c, s) = MemoryPipe::pair(self.kind, id, id + 1);
            let srv = self.server.clone();
            tokio::spawn(async move {
                let _ = srv.accept_as_server(s).await;
            });
            Ok(c)
        }
    }

    #[tokio::test]
    async fn three_path_race_attaches_relay_first_then_auto_promotes_to_direct() {
        let client = MultipathSession::new_random();
        let server = MultipathSession::with_id(client.session_id(), DEFAULT_REPLAY_BUFFER_BYTES);

        let dialers: Vec<Arc<dyn PathDialer>> = vec![
            Arc::new(DelayedDialer {
                kind: PathKind::RelayFast,
                delay: Duration::from_millis(10),
                server: server.clone(),
                next_id: 10.into(),
            }),
            Arc::new(DelayedDialer {
                kind: PathKind::DirectWss,
                delay: Duration::from_millis(60),
                server: server.clone(),
                next_id: 20.into(),
            }),
            Arc::new(DelayedDialer {
                kind: PathKind::WebRtc,
                delay: Duration::from_millis(120),
                server: server.clone(),
                next_id: 30.into(),
            }),
        ];

        let racer = MultipathRacer::new(client.clone(), dialers, RaceConfig::default());
        let first = racer.on_network_changed("dev-1").await.unwrap();
        // 第一时间 10ms 经 RelayFast 瞬通
        assert_eq!(first, PathKind::RelayFast);
        assert_eq!(client.active_path().await, Some(PathKind::RelayFast));

        // 等待后台自动升级到 DirectWss (60ms)，且不会降级到晚到的 WebRtc (120ms)
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert_eq!(client.active_path().await, Some(PathKind::DirectWss));
        assert_eq!(client.snapshot().migrations, 1);
    }
}

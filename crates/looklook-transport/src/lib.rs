//! Looklook 跨平台多路径零迟滞传输与本地网关底座。
//!
//! - [`pipe`]: 统一物理管道抽象（`PhysicalPipe`）与双端原生 `libwebrtc` 桥接契约（`WebRtcPipe`）；
//! - [`session`]: 多路径逻辑会话（`MultipathSession`），实现 `LL-MP v1` 序号/重放缓冲/原子热迁移；
//! - [`racer`]: 三路并行竞速引擎（`MultipathRacer`），支持 0ms 前台抢跑、250ms 短离探测、自动从快道升级到直连/P2P；
//! - [`cache`]: 本地 0ms 快照缓存（`SnapshotCache`），支持 Stale-While-Revalidate 与落盘恢复；
//! - [`gateway`]: 本地 `127.0.0.1` Axum 网关，直接服务现有 `src-ui`（无需 `shell.html` 与 `iframe`）。

pub mod cache;
pub mod gateway;
pub mod pipe;
pub mod racer;
pub mod session;
pub mod ws_pipe;

pub use cache::SnapshotCache;
pub use gateway::{GatewayConfig, LocalGateway};
pub use looklook_protocol::multipath::{PathKind, SessionId};
pub use pipe::{PhysicalPipe, PipeError, WebRtcPipe};
pub use racer::{MultipathRacer, PathDialer, RaceConfig};
pub use session::{MultipathSession, SessionPhase, SessionSnapshot};
pub use ws_pipe::{
    ClientWsPipe, DirectWssDialer, MultipathRegistry, RelayFastDialer, ServerAxumWsPipe,
    WebRtcDialerAdapter,
};

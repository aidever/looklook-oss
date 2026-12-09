//! `looklook-termd`: persistent per-user terminal multiplexer daemon replacing tmux/ttyd.

pub mod handover;
pub mod keys;
pub mod pty;
pub mod server;
pub mod session;
pub mod transport;

pub use server::{DaemonOptions, run_daemon};

/// 这一份 termd 的版本标识：包版本 + 自己可执行文件内容的哈希（`0.1.0+1a2b…`）。
///
/// 主进程拿“磁盘上的 termd `--version`”和“正在跑的 termd 报的版本”比，不一样才换成新版本。只用包版本时，
/// 包版本一直是 0.1.0，换了新的 termd 也认不出来（Windows 上又没有“文件被替换了”的检查），旧 termd 一直跑着，
/// 1.89.1 修的问题就没生效。启动时（[`init_build_id`]）就读，之后磁盘上的文件被换掉也还是自己的。
pub fn build_id() -> &'static str {
    BUILD_ID.get_or_init(compute_build_id)
}

/// 进程一开始就调用，记下自己文件的哈希
pub fn init_build_id() {
    let _ = build_id();
}

static BUILD_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn compute_build_id() -> String {
    let ver = env!("CARGO_PKG_VERSION");
    let Some(bytes) = std::env::current_exe().ok().and_then(|p| std::fs::read(p).ok()) else {
        return ver.to_string();
    };
    // FNV-1a 64：只用来区分不同的构建，不需要抗碰撞
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{ver}+{h:016x}")
}
pub use transport::default_socket_endpoint;

/// 提升当前进程的 `RLIMIT_NOFILE` 软上限（Unix）；Windows 无此限制，返回 `None`。
///
/// Linux / macOS 默认的软上限常为 1024 或 256；每个活跃 PTY 会话需占用 4 个 FD（master/reader
/// 两个 ptmx + wake pipe 一对），叠加多端 IPC 连接后容易触及 `EMFILE`。
/// 将软上限抬升到 `min(rlim_max, 65536)`（若当前值已更高则保持不变），既给足余量，也避免把
/// 极高的 `rlim_max`（例如部分容器/systemd 环境的 10^9）继承给子进程后拖慢其 `close_fds` 循环。
pub fn raise_fd_limit() -> Option<u64> {
    #[cfg(unix)]
    {
        const PREFERRED_SOFT_LIMIT: libc::rlim_t = 65_536;
        let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } != 0 {
            return None;
        }
        let max_cap = if lim.rlim_max == libc::RLIM_INFINITY {
            PREFERRED_SOFT_LIMIT
        } else {
            lim.rlim_max.min(PREFERRED_SOFT_LIMIT)
        };
        let target = lim.rlim_cur.max(max_cap);
        if lim.rlim_cur >= target {
            return Some(lim.rlim_cur as u64);
        }

        let mut candidates = Vec::with_capacity(2);
        candidates.push(target);
        #[cfg(target_os = "macos")]
        {
            // <sys/syslimits.h> OPEN_MAX；libc crate 在 macOS 上没导出它
            let open_max: libc::rlim_t = 10240;
            if target > open_max {
                candidates.push(open_max);
            }
        }
        for &cur in &candidates {
            if cur <= lim.rlim_cur {
                continue;
            }
            let next = libc::rlimit {
                rlim_cur: cur,
                rlim_max: lim.rlim_max,
            };
            if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &next) } == 0 {
                return Some(cur as u64);
            }
        }
        Some(lim.rlim_cur as u64)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

//! 本机系统监控（移植自 Statbeam）：每 5 秒采集一次 CPU、内存、磁盘、网络指标，
//! 持久化到本地 SQLite（原始 5 秒记录 + 每分钟预聚合，保留 30 天）。
//!
//! - Linux 下直接读取 `/proc`、`/sys` 与根文件系统计数器（零进程遍历开销），容器等受限环境自动降级；
//! - macOS / Windows 下通过 `sysinfo` 提供相同数据结构，保证跨平台构建与展示一致。

#[cfg(target_os = "linux")]
mod bandwidth;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sysinfo::System;

pub const INTERVAL: i64 = 5;
const DAY: i64 = 86_400;
const KEEP: i64 = 30 * DAY;

/// 支持的历史时段（秒）及对应的最小聚合步长（秒）。
pub const RANGES: &[(i64, i64)] = &[
    (900, 5),       // 15 分钟
    (3_600, 5),     // 1 小时
    (21_600, 60),   // 6 小时
    (86_400, 180),  // 24 小时
    (604_800, 1200), // 7 天
    (2_592_000, 5400), // 30 天
];

/// 将前端传入的 `span`（秒）或旧版 `range` 字符串解析为合法的时段秒数。
pub fn parse_span(span: Option<i64>, range: &str) -> i64 {
    if let Some(s) = span {
        if RANGES.iter().any(|&(w, _)| w == s) {
            return s;
        }
    }
    match range {
        "1h" => 3_600,
        "6h" => 21_600,
        "24h" => 86_400,
        "7d" => 604_800,
        "30d" => 2_592_000,
        _ => 900,
    }
}

/// 兼容 `instances.rs` 的进程根结构（已不再由监控页遍历进程树）。
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct Roots {
    pub mux: Option<u32>,
    pub termd: Option<u32>,
    pub sessions: Vec<SessionRoots>,
    pub helpers: Vec<(String, u32)>,
    pub codex_loaded: Option<usize>,
    pub codex_bg: Vec<BgRoot>,
    pub agy: Option<u32>,
    pub agy_loaded: Option<usize>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct BgRoot {
    pub session: String,
    pub process_id: String,
    pub command: String,
    pub pid: Option<u32>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct SessionRoots {
    pub id: String,
    pub name: String,
    pub launch: String,
    pub roots: Vec<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostInfo {
    pub hostname: String,
    pub os: String,
    pub kernel: String,
    pub model: String,
    pub drive: String,
    pub interface: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SampleDetail {
    pub ts: i64,
    pub cpu: f64,
    pub cores: Vec<f64>,
    pub load1: f64,
    pub load5: f64,
    pub load15: f64,
    pub mem_total: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub disk_total: u64,
    pub disk_used: u64,
    pub disk_free: u64,
    pub read_bps: Option<f64>,
    pub write_bps: Option<f64>,
    pub swap_in_bps: Option<f64>,
    pub swap_out_bps: Option<f64>,
    pub memory_psi: Option<f64>,
    pub io_wait: Option<f64>,
    pub dram_read_bps: Option<f64>,
    pub dram_write_bps: Option<f64>,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub uptime: u64,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn pct_f64(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (used as f64 * 100.0) / (total as f64)
    }
}

fn now_secs() -> i64 {
    crate::util::system_ms() / 1000
}

// Keep the original seven fields in wire order. Missing counters are SQL NULL.
const FIELDS: &[&str] = &[
    "cpu", "mem", "disk", "rx", "tx", "rd", "wr", "swap_pct", "swap_in", "swap_out", "psi", "io_wait", "dram_rd",
    "dram_wr",
];

fn minute_columns() -> Vec<String> {
    let mut columns = vec!["n".into(), "max_net".into(), "max_io".into()];
    for f in FIELDS {
        columns.extend([f.to_string(), format!("n_{f}"), format!("min_{f}"), format!("max_{f}")]);
    }
    columns
}

fn minute_select() -> String {
    let mut cols = vec!["COUNT(*)".into(), "MAX(rx+tx)".into(), "MAX(rd+wr)".into()];
    for f in FIELDS {
        cols.push(format!("SUM({f}), COUNT({f}), MIN({f}), MAX({f})"));
    }
    cols.join(",")
}

fn setup_db(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS samples (
             ts INTEGER PRIMARY KEY,
             cpu REAL, mem REAL, disk REAL,
             rx REAL, tx REAL, rd REAL, wr REAL,
             detail TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS minutes (
             ts INTEGER PRIMARY KEY, n INTEGER,
             cpu REAL, mem REAL, disk REAL,
             rx REAL, tx REAL, rd REAL, wr REAL,
             max_cpu REAL, max_mem REAL, max_disk REAL, max_net REAL, max_io REAL
         );
         CREATE TABLE IF NOT EXISTS host (
             id INTEGER PRIMARY KEY,
             data TEXT NOT NULL
         );",
    )?;
    // Additive upgrade. Existing minute sums and peaks stay usable without a history rebuild.
    let tx = db.unchecked_transaction()?;
    for (table, columns) in [
        ("samples", FIELDS.iter().map(|s| s.to_string()).collect()),
        ("minutes", minute_columns()),
    ] {
        let existing = tx
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for col in columns {
            if !existing.contains(&col) {
                tx.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} REAL"), [])?;
            }
        }
    }
    tx.commit()
}

/// Older minute rows only stored combined I/O peaks. Recover bounds from retained
/// samples in small batches, newest first, without holding the DB during startup.
fn recover_bounds(db: &Connection, before: i64) -> rusqlite::Result<Option<i64>> {
    let first: Option<i64> = db.query_row(
        "SELECT MIN(ts) FROM (SELECT ts FROM minutes
         WHERE ts < ?1 AND min_cpu IS NULL ORDER BY ts DESC LIMIT 120)",
        [before],
        |r| r.get(0),
    )?;
    if let Some(first) = first {
        db.execute(
            "UPDATE minutes SET (min_cpu,min_mem,min_disk,min_rx,max_rx,min_tx,max_tx,
                                 min_rd,max_rd,min_wr,max_wr) =
                (SELECT MIN(cpu),MIN(mem),MIN(disk),MIN(rx),MAX(rx),MIN(tx),MAX(tx),
                        MIN(rd),MAX(rd),MIN(wr),MAX(wr)
                 FROM samples WHERE samples.ts >= minutes.ts AND samples.ts < minutes.ts + 60)
             WHERE ts >= ?1 AND ts < ?2 AND min_cpu IS NULL",
            params![first, before],
        )?;
    }
    Ok(first)
}

fn record_sample(db: &mut Connection, data: &SampleDetail) -> rusqlite::Result<()> {
    let ts = data.ts;
    let minute = ts - ts.rem_euclid(60);
    let mem_pct = if data.mem_total > 0 {
        100.0 * (1.0 - (data.mem_available as f64 / data.mem_total as f64))
    } else {
        0.0
    };
    let disk_pct = pct_f64(data.disk_used, data.disk_total);
    let detail = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_string());

    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO samples(ts,cpu,mem,disk,rx,tx,rd,wr,detail,
            swap_pct,swap_in,swap_out,psi,io_wait,dram_rd,dram_wr)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        params![
            ts,
            data.cpu,
            mem_pct,
            disk_pct,
            data.rx_bps,
            data.tx_bps,
            data.read_bps,
            data.write_bps,
            detail,
            (data.swap_total > 0).then(|| pct_f64(data.swap_used, data.swap_total)),
            data.swap_in_bps,
            data.swap_out_bps,
            data.memory_psi,
            data.io_wait,
            data.dram_read_bps,
            data.dram_write_bps,
        ],
    )?;
    // 最多重新汇总该分钟内 12 条样本，保证重复写入不会重复计数。
    tx.execute(
        &format!(
            "INSERT OR REPLACE INTO minutes(ts,{})
                  SELECT ?1, {} FROM samples WHERE ts >= ?1 AND ts < ?2",
            minute_columns().join(","),
            minute_select()
        ),
        params![minute, minute + 60],
    )?;
    tx.commit()
}

fn prune_db(db: &mut Connection, now: i64) -> rusqlite::Result<()> {
    let cutoff = ((now - KEEP) / 60) * 60;
    let tx = db.transaction()?;
    tx.execute("DELETE FROM samples WHERE ts < ?1", params![cutoff])?;
    tx.execute("DELETE FROM minutes WHERE ts < ?1", params![cutoff])?;
    tx.commit()
}

fn read_data(db: &Connection, span: i64, until: Option<i64>) -> rusqlite::Result<Option<Value>> {
    let latest_str: Option<String> = db
        .query_row("SELECT detail FROM samples ORDER BY ts DESC LIMIT 1", [], |r| r.get(0))
        .optional()?;
    let Some(latest_str) = latest_str else {
        return Ok(None);
    };
    let latest: SampleDetail = match serde_json::from_str(&latest_str) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let end = until.unwrap_or(latest.ts).clamp((latest.ts - KEEP).max(0), latest.ts);
    let start = end - span;
    let first: i64 = db
        .query_row("SELECT MIN(ts) FROM samples", [], |r| r.get::<_, Option<i64>>(0))?
        .unwrap_or(end);
    let host_str: Option<String> = db
        .query_row("SELECT data FROM host WHERE id = 1", [], |r| r.get(0))
        .optional()?;
    let host: HostInfo = host_str.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();

    let available = span.min((end - first).max(0));
    let step = RANGES
        .iter()
        .find(|&&(w, _)| w >= available)
        .map(|&(_, s)| s)
        .unwrap_or(5400);

    // Read only complete minutes from the rollup. Both partial edges come from raw data.
    let first_min = (start.div_euclid(60) + i64::from(start.rem_euclid(60) != 0)) * 60;
    let last_min = end.div_euclid(60) * 60;
    let query = if step == INTERVAL {
        format!(
            "SELECT ts,1,rx+tx,rd+wr,{} FROM samples WHERE ts BETWEEN ?1 AND ?2 ORDER BY ts",
            FIELDS
                .iter()
                .map(|f| format!("{f},{f},{f},({f} IS NOT NULL)"))
                .collect::<Vec<_>>()
                .join(",")
        )
    } else {
        let stats = FIELDS
            .iter()
            .map(|f| {
                // Legacy minutes had a single shared count and no per-direction extrema.
                let count = format!("SUM(COALESCE(n_{f}, CASE WHEN {f} IS NOT NULL THEN n ELSE 0 END))");
                format!("SUM({f}) / {count}, MIN(min_{f}), MAX(max_{f}), {count}")
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "WITH buckets AS (
                   SELECT ts,{} FROM minutes WHERE ts >= {first_min} AND ts < {last_min}
                   UNION ALL
                   SELECT ts/60*60 AS stamp,{} FROM samples
                   WHERE (ts >= ?1 AND ts < {first_min}) OR (ts >= {last_min} AND ts <= ?2)
                   GROUP BY stamp
                 )
                 SELECT ts/{step}*{step} AS stamp,SUM(n),MAX(max_net),MAX(max_io),{stats}
                 FROM buckets GROUP BY stamp ORDER BY stamp",
            minute_columns().join(","),
            minute_select()
        )
    };
    let mut stmt = db.prepare(&query)?;
    let mut rows = stmt.query(params![start, end])?;
    let mut series = Vec::new();
    let mut bounds = Vec::new();
    let mut peaks = [0.0_f64; 5];
    while let Some(row) = rows.next()? {
        let mut values = vec![json!(row.get::<_, i64>(0)?), json!(row.get::<_, i64>(1)?)];
        let mut limits = Vec::new();
        for i in 0..2 {
            peaks[i + 3] = peaks[i + 3].max(row.get::<_, Option<f64>>(i + 2)?.unwrap_or_default());
        }
        for i in 0..FIELDS.len() {
            let col = 4 + i * 4;
            let get = |j| row.get::<_, Option<f64>>(j).map(|v| v.map(round3));
            let mean = get(col)?;
            let high = get(col + 2)?;
            values.push(json!(mean));
            if i < 3 {
                peaks[i] = peaks[i].max(high.unwrap_or_default());
            }
            if step != INTERVAL {
                limits.push(json!([get(col + 1)?, high, row.get::<_, f64>(col + 3)?]));
            }
        }
        series.push(values);
        if step != INTERVAL {
            bounds.push(limits);
        }
    }

    Ok(Some(json!({
        "ready": true,
        "host": host,
        "latest": latest,
        "first": first,
        "end": end,
        "series": series,
        "bounds": bounds,
        "span": span,
        "step": step,
        "peaks": {
            "cpu": round3(peaks[0]),
            "mem": round3(peaks[1]),
            "disk": round3(peaks[2]),
            "net": round3(peaks[3]),
            "io": round3(peaks[4]),
        },
        "interval": INTERVAL,
        "server_time": now_secs(),
    })))
}

/// 虚拟网卡不计入回退流量统计。
fn counted_interface(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    !(n == "lo"
        || (n.starts_with("lo") && n[2..].chars().all(|c| c.is_ascii_digit()))
        || n.starts_with("loopback")
        || [
            "veth",
            "docker",
            "br-",
            "virbr",
            "vethernet",
            "cni",
            "flannel",
            "utun",
            "awdl",
            "llw",
        ]
        .iter()
        .any(|p| n.starts_with(p)))
}

// ---------------------------------------------------------------------------
// Linux 原生采样器（对齐 Statbeam sampler.py，受限环境自动回退）
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod platform_sampler {
    use super::*;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    fn read_text(path: &str) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    fn root_drive() -> Option<String> {
        if let Ok(env) = std::env::var("STATBEAM_DRIVE") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        let meta = fs::metadata("/").ok()?;
        let dev = meta.dev();
        let major = libc::major(dev);
        let minor = libc::minor(dev);
        let sys_path = format!("/sys/dev/block/{major}:{minor}");
        let resolved = fs::canonicalize(sys_path).ok()?;
        let name = if resolved.join("partition").exists() {
            resolved.parent()?.file_name()?
        } else {
            resolved.file_name()?
        };
        let drive = name.to_string_lossy().into_owned();
        if PathBuf::from(format!("/sys/class/block/{drive}/stat")).exists() {
            Some(drive)
        } else {
            None
        }
    }

    fn uplink_interface() -> Option<String> {
        if let Ok(env) = std::env::var("STATBEAM_INTERFACE") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if let Some(content) = read_text("/proc/net/route") {
            let mut best: Option<(i64, String)> = None;
            for line in content.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 8 && cols[1] == "00000000" && cols[7] == "00000000" {
                    let flags = u32::from_str_radix(cols[3], 16).unwrap_or(0);
                    if flags & 1 != 0 {
                        let metric = cols[6].parse::<i64>().unwrap_or(i64::MAX);
                        let iface = cols[0].to_string();
                        if best.as_ref().is_none_or(|(m, _)| metric < *m) {
                            best = Some((metric, iface));
                        }
                    }
                }
            }
            if let Some((_, iface)) = best {
                return Some(iface);
            }
        }
        // 回退：从 /proc/net/dev 选第一个非虚拟网卡
        if let Some(content) = read_text("/proc/net/dev") {
            for line in content.lines().skip(2) {
                if let Some((name, _)) = line.split_once(':') {
                    let n = name.trim();
                    if !n.is_empty() && counted_interface(n) {
                        return Some(n.to_string());
                    }
                }
            }
        }
        None
    }

    fn cpu_ticks() -> HashMap<String, [u64; 8]> {
        let mut ticks = HashMap::new();
        let Some(text) = read_text("/proc/stat") else {
            return ticks;
        };
        for line in text.lines() {
            if !line.starts_with("cpu") {
                break;
            }
            let mut parts = line.split_whitespace();
            let Some(name) = parts.next() else { continue };
            let mut vals = [0u64; 8];
            for v in &mut vals {
                *v = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            }
            ticks.insert(name.to_string(), vals);
        }
        ticks
    }

    fn cpu_usage(before: Option<&[u64; 8]>, after: &[u64; 8]) -> Option<f64> {
        let before = before?;
        let mut delta = [0u64; 8];
        let mut total = 0u64;
        for i in 0..8 {
            delta[i] = after[i].saturating_sub(before[i]);
            total += delta[i];
        }
        if total == 0 {
            return Some(0.0);
        }
        let busy = total.saturating_sub(delta[3]).saturating_sub(delta[4]);
        Some(round2(100.0 * (busy as f64) / (total as f64)))
    }

    fn disk_counters(drive: Option<&str>) -> Option<[u64; 2]> {
        let text = read_text(&format!("/sys/class/block/{}/stat", drive?))?;
        let mut fields = text.split_whitespace();
        let read = fields.nth(2)?.parse::<u64>().ok()?;
        let write = fields.nth(3)?.parse::<u64>().ok()?;
        Some([read.checked_mul(512)?, write.checked_mul(512)?])
    }

    fn swap_counters() -> Option<[u64; 2]> {
        let text = read_text("/proc/vmstat")?;
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page <= 0 {
            return None;
        }
        let bytes = |prefix: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(prefix))?
                .trim()
                .parse::<u64>()
                .ok()?
                .checked_mul(page as u64)
        };
        Some([bytes("pswpin ")?, bytes("pswpout ")?])
    }

    fn psi() -> Option<f64> {
        read_text("/proc/pressure/memory")?.lines().find_map(|line| {
            line.strip_prefix("some avg10=")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    }

    fn net_counters(interface: Option<&str>) -> (u64, u64) {
        let Some(text) = read_text("/proc/net/dev") else {
            return (0, 0);
        };
        let mut sum_rx = 0u64;
        let mut sum_tx = 0u64;
        for line in text.lines().skip(2) {
            let Some((name, data)) = line.split_once(':') else {
                continue;
            };
            let n = name.trim();
            let cols: Vec<&str> = data.split_whitespace().collect();
            if cols.len() < 9 {
                continue;
            }
            let rx = cols[0].parse::<u64>().unwrap_or(0);
            let tx = cols[8].parse::<u64>().unwrap_or(0);
            if let Some(target) = interface {
                if n == target {
                    return (rx, tx);
                }
            } else if counted_interface(n) {
                sum_rx = sum_rx.saturating_add(rx);
                sum_tx = sum_tx.saturating_add(tx);
            }
        }
        (sum_rx, sum_tx)
    }

    fn root_statvfs() -> (u64, u64, u64) {
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        let path = std::ffi::CString::new("/").unwrap();
        let rc = unsafe { libc::statvfs(path.as_ptr(), &mut st) };
        if rc == 0 {
            let frsize = st.f_frsize as u64;
            let total = (st.f_blocks as u64).saturating_mul(frsize);
            let used = (st.f_blocks as u64)
                .saturating_sub(st.f_bfree as u64)
                .saturating_mul(frsize);
            let free = (st.f_bavail as u64).saturating_mul(frsize);
            (total, used, free)
        } else {
            (0, 0, 0)
        }
    }

    fn os_pretty_name() -> String {
        if let Some(text) = read_text("/etc/os-release") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
                    return rest.trim().trim_matches('"').to_string();
                }
            }
        }
        System::long_os_version().unwrap_or_else(|| "Linux".to_string())
    }

    fn cpu_model() -> String {
        if let Some(text) = read_text("/proc/cpuinfo") {
            for line in text.lines() {
                if line.starts_with("model name") {
                    if let Some((_, val)) = line.split_once(':') {
                        let m = val.trim();
                        if !m.is_empty() {
                            return m.to_string();
                        }
                    }
                }
            }
        }
        std::env::consts::ARCH.to_string()
    }

    pub struct NativeSampler {
        drive: Option<String>,
        interface: Option<String>,
        prev_ticks: HashMap<String, [u64; 8]>,
        prev_counters: Option<(Instant, [u64; 2])>,
        prev_disk: Option<[u64; 2]>,
        prev_swap: Option<[u64; 2]>,
        bandwidth: bandwidth::Bandwidth,
    }

    impl NativeSampler {
        pub fn new() -> Self {
            Self {
                drive: root_drive(),
                interface: uplink_interface(),
                prev_ticks: HashMap::new(),
                prev_counters: None,
                prev_disk: None,
                prev_swap: None,
                bandwidth: bandwidth::Bandwidth::detect().unwrap_or_default(),
            }
        }

        pub fn host_info(&self) -> HostInfo {
            let hostname = hostname::get()
                .ok()
                .and_then(|s| s.into_string().ok())
                .unwrap_or_else(|| "localhost".to_string());
            HostInfo {
                hostname,
                os: os_pretty_name(),
                kernel: System::kernel_version().unwrap_or_default(),
                model: cpu_model(),
                drive: self.drive.clone().unwrap_or_default(),
                interface: self.interface.clone().unwrap_or_default(),
            }
        }

        /// 采样一次。首次调用建立基线并返回 `None`，之后每次返回带速率的完整样本。
        pub fn sample(&mut self) -> Option<SampleDetail> {
            let ticks = cpu_ticks();
            let disk = disk_counters(self.drive.as_deref());
            let swap = swap_counters();
            let dram = self.bandwidth.sample();
            let (rx, tx) = net_counters(self.interface.as_deref());
            let counters = [rx, tx];
            let now = Instant::now();
            let elapsed = self
                .prev_counters
                .map(|(last, _)| now.duration_since(last).as_secs_f64());
            let rates = |prev: Option<[u64; 2]>, current: Option<[u64; 2]>| {
                let seconds = elapsed.filter(|v| *v > 0.)?;
                let (a, b) = (prev?, current?);
                Some([
                    round2(b[0].checked_sub(a[0])? as f64 / seconds),
                    round2(b[1].checked_sub(a[1])? as f64 / seconds),
                ])
            };
            let io = rates(self.prev_disk, disk);
            let paging = rates(self.prev_swap, swap);
            let rates = self
                .prev_counters
                .map(|(_, prev)| rates(Some(prev), Some(counters)).unwrap_or_default());
            self.prev_disk = disk;
            self.prev_swap = swap;
            let io_wait = ticks.get("cpu").and_then(|after| {
                let before = self.prev_ticks.get("cpu")?;
                let total: u64 = after.iter().zip(before).map(|(a, b)| a.saturating_sub(*b)).sum();
                Some(round2(pct_f64(after[4].checked_sub(before[4])?, total)))
            });

            let cpu_total = ticks
                .get("cpu")
                .and_then(|after| cpu_usage(self.prev_ticks.get("cpu"), after));

            let mut core_keys: Vec<(&String, usize)> = ticks
                .keys()
                .filter_map(|k| {
                    k.strip_prefix("cpu")
                        .and_then(|n| n.parse::<usize>().ok())
                        .map(|idx| (k, idx))
                })
                .collect();
            core_keys.sort_by_key(|&(_, idx)| idx);

            let cores: Option<Vec<f64>> = if !self.prev_ticks.is_empty() {
                Some(
                    core_keys
                        .iter()
                        .map(|(k, _)| {
                            ticks
                                .get(*k)
                                .and_then(|after| cpu_usage(self.prev_ticks.get(*k), after))
                                .unwrap_or(0.0)
                        })
                        .collect(),
                )
            } else {
                None
            };

            self.prev_ticks = ticks;
            self.prev_counters = Some((now, counters));

            let (Some(cpu), Some(cores), Some(rates)) = (cpu_total, cores, rates) else {
                return None;
            };

            let mut mem_total = 0u64;
            let mut mem_available = 0u64;
            let mut swap_total = 0u64;
            let mut swap_free = 0u64;
            if let Some(meminfo) = read_text("/proc/meminfo") {
                for line in meminfo.lines() {
                    let Some((key, rest)) = line.split_once(':') else {
                        continue;
                    };
                    let val = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0)
                        .saturating_mul(1024);
                    match key {
                        "MemTotal" => mem_total = val,
                        "MemAvailable" => mem_available = val,
                        "SwapTotal" => swap_total = val,
                        "SwapFree" => swap_free = val,
                        _ => {}
                    }
                }
            }

            let (disk_total, disk_used, disk_free) = root_statvfs();
            let load = System::load_average();
            let uptime = read_text("/proc/uptime")
                .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
                .map(|v| v as u64)
                .unwrap_or_else(System::uptime);

            Some(SampleDetail {
                ts: now_secs(),
                cpu,
                cores,
                load1: load.one,
                load5: load.five,
                load15: load.fifteen,
                mem_total,
                mem_available,
                swap_total,
                swap_used: swap_total.saturating_sub(swap_free),
                disk_total,
                disk_used,
                disk_free,
                read_bps: io.map(|r| r[0]),
                write_bps: io.map(|r| r[1]),
                swap_in_bps: paging.map(|r| r[0]),
                swap_out_bps: paging.map(|r| r[1]),
                memory_psi: psi(),
                io_wait,
                dram_read_bps: dram.map(|r| r[0]),
                dram_write_bps: dram.map(|r| r[1]),
                rx_bps: rates[0],
                tx_bps: rates[1],
                rx_bytes: rx,
                tx_bytes: tx,
                uptime,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// macOS / Windows 回退采样器（sysinfo）
// ---------------------------------------------------------------------------

#[cfg(not(target_os = "linux"))]
mod platform_sampler {
    use super::*;
    use sysinfo::{Disks, Networks};

    pub struct NativeSampler {
        sys: System,
        nets: Networks,
        disks: Disks,
        prev_at: Option<Instant>,
    }

    impl NativeSampler {
        pub fn new() -> Self {
            let mut sys = System::new();
            sys.refresh_cpu_all();
            sys.refresh_memory();
            Self {
                sys,
                nets: Networks::new_with_refreshed_list(),
                disks: Disks::new_with_refreshed_list(),
                prev_at: None,
            }
        }

        pub fn host_info(&self) -> HostInfo {
            let hostname = hostname::get()
                .ok()
                .and_then(|s| s.into_string().ok())
                .unwrap_or_else(|| "localhost".to_string());
            let interface = self
                .nets
                .iter()
                .find(|(name, _)| counted_interface(name))
                .map(|(name, _)| name.to_string())
                .unwrap_or_default();
            HostInfo {
                hostname,
                os: System::long_os_version().unwrap_or_else(|| std::env::consts::OS.to_string()),
                kernel: System::kernel_version().unwrap_or_default(),
                model: self
                    .sys
                    .cpus()
                    .first()
                    .map(|c| c.brand().trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
                drive: String::new(),
                interface,
            }
        }

        pub fn sample(&mut self) -> Option<SampleDetail> {
            self.sys.refresh_cpu_all();
            self.sys.refresh_memory();
            self.nets.refresh(true);
            self.disks.refresh(true);
            let now = Instant::now();
            let Some(last) = self.prev_at.replace(now) else {
                return None;
            };
            let elapsed = now.duration_since(last).as_secs_f64().max(0.001);

            let (mut rx_delta, mut tx_delta, mut rx_total, mut tx_total) = (0u64, 0u64, 0u64, 0u64);
            for (name, data) in self.nets.iter() {
                if counted_interface(name) {
                    rx_delta = rx_delta.saturating_add(data.received());
                    tx_delta = tx_delta.saturating_add(data.transmitted());
                    rx_total = rx_total.saturating_add(data.total_received());
                    tx_total = tx_total.saturating_add(data.total_transmitted());
                }
            }

            let root_disk = self
                .disks
                .iter()
                .find(|d| d.mount_point() == Path::new("/") || d.mount_point() == Path::new("C:\\"))
                .or_else(|| self.disks.iter().next());
            let (disk_total, disk_free) = root_disk
                .map(|d| (d.total_space(), d.available_space()))
                .unwrap_or((0, 0));
            let disk_used = disk_total.saturating_sub(disk_free);
            let usage = root_disk
                .map(|d| d.usage())
                .filter(|u| u.total_read_bytes != 0 || u.total_written_bytes != 0);

            let load = System::load_average();
            let mem_total = self.sys.total_memory();
            let mem_available = self.sys.available_memory();

            Some(SampleDetail {
                ts: now_secs(),
                cpu: round2(self.sys.global_cpu_usage() as f64),
                cores: self.sys.cpus().iter().map(|c| round2(c.cpu_usage() as f64)).collect(),
                load1: load.one,
                load5: load.five,
                load15: load.fifteen,
                mem_total,
                mem_available,
                swap_total: self.sys.total_swap(),
                swap_used: self.sys.used_swap(),
                disk_total,
                disk_used,
                disk_free,
                read_bps: usage.map(|u| round2(u.read_bytes as f64 / elapsed)),
                write_bps: usage.map(|u| round2(u.written_bytes as f64 / elapsed)),
                rx_bps: round2(rx_delta as f64 / elapsed),
                tx_bps: round2(tx_delta as f64 / elapsed),
                rx_bytes: rx_total,
                tx_bytes: tx_total,
                uptime: System::uptime(),
                ..Default::default()
            })
        }
    }
}

pub struct Metrics {
    db: Mutex<Connection>,
    latest: Mutex<Option<SampleDetail>>,
    pub egress: Arc<crate::egress_ip::EgressMonitor>,
}

impl Metrics {
    /// 内存数据库实例（供测试使用）。
    pub fn new() -> Arc<Self> {
        let db = Connection::open_in_memory().expect("open in-memory metrics sqlite");
        let _ = setup_db(&db);
        Arc::new(Self {
            db: Mutex::new(db),
            latest: Mutex::new(None),
            egress: crate::egress_ip::EgressMonitor::new(),
        })
    }

    /// 持久化到指定 SQLite 文件（默认 `<LOOKLOOK_HOME>/metrics.sqlite3`）。
    pub fn open(path: &Path) -> Arc<Self> {
        let db = match Connection::open(path) {
            Ok(conn) => {
                if let Err(e) = setup_db(&conn) {
                    tracing::warn!(error = %e, path = %path.display(), "初始化监控数据库失败，退回内存模式");
                    let mem = Connection::open_in_memory().expect("open in-memory metrics sqlite");
                    let _ = setup_db(&mem);
                    mem
                } else {
                    conn
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "打开监控数据库失败，退回内存模式");
                let mem = Connection::open_in_memory().expect("open in-memory metrics sqlite");
                let _ = setup_db(&mem);
                mem
            }
        };
        let cached_latest = db
            .query_row("SELECT detail FROM samples ORDER BY ts DESC LIMIT 1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<SampleDetail>(&s).ok());
        Arc::new(Self {
            db: Mutex::new(db),
            latest: Mutex::new(cached_latest),
            egress: crate::egress_ip::EgressMonitor::new(),
        })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save_host(&self, info: &HostInfo) {
        if let Ok(json) = serde_json::to_string(info) {
            let db = self.db();
            let _ = db.execute("INSERT OR REPLACE INTO host(id, data) VALUES(1, ?1)", params![json]);
        }
    }

    pub fn record(&self, data: SampleDetail, do_prune: bool) {
        {
            let mut db = self.db();
            if let Err(e) = record_sample(&mut db, &data) {
                tracing::warn!(error = %e, "写入监控样本失败");
            }
            if do_prune {
                let _ = prune_db(&mut db, data.ts);
            }
        }
        *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(data);
    }

    /// 后台每 5 秒采样并写入 SQLite，每小时清理 30 天前数据。
    pub async fn run(self: Arc<Self>) {
        let sampler = Arc::new(Mutex::new(platform_sampler::NativeSampler::new()));
        let info = {
            let s = sampler.clone();
            tokio::task::spawn_blocking(move || {
                let mut guard = s.lock().unwrap_or_else(|e| e.into_inner());
                let info = guard.host_info();
                // 首次建立采样基线
                let _ = guard.sample();
                info
            })
            .await
        };
        if let Ok(info) = info {
            self.save_host(&info);
        }

        let history = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut before = i64::MAX;
            loop {
                let result = recover_bounds(&history.db(), before);
                match result {
                    Ok(Some(next)) => before = next,
                    Ok(None) => break,
                    Err(error) => {
                        tracing::warn!(%error, "补全监控历史范围失败");
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        });

        // 启动后 1 秒即采集首条有效样本，避免刚打开页面空等 5 秒
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut last_hour: Option<i64> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(INTERVAL as u64));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tick.tick().await;
            let s = sampler.clone();
            let Ok(Some(sample)) = tokio::task::spawn_blocking(move || {
                s.lock().unwrap_or_else(|e| e.into_inner()).sample()
            })
            .await
            else {
                continue;
            };
            let hour = sample.ts / 3600;
            let do_prune = last_hour != Some(hour);
            if do_prune {
                last_hour = Some(hour);
            }
            let me = self.clone();
            let _ = tokio::task::spawn_blocking(move || me.record(sample, do_prune)).await;
        }
    }

    /// 返回最近一次采样快照（供资源守护等只读消费，不触发额外采集）
    pub fn latest(&self) -> Option<SampleDetail> {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 概要（`/api/status` 侧栏与健康检查用）：CPU、内存、磁盘百分比与出口 IP 摘要。
    pub fn brief(&self) -> Option<Value> {
        self.brief_for(true)
    }

    /// 概要（`/api/status`）：量化百分比与字节粒度以减少 `/status/events` 空闲期无效推送；非管理员隐藏出口 IP 地址。
    pub fn brief_for(&self, admin: bool) -> Option<Value> {
        let guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let egress = self.egress.brief_for(admin);
        let Some(d) = guard.as_ref() else {
            return Some(json!({ "egress": egress }));
        };
        let mem_used = d.mem_total.saturating_sub(d.mem_available);
        let disk_pct = (d.disk_total > 0).then(|| pct_f64(d.disk_used, d.disk_total).round() as u8);
        const BUCKET: u64 = 128 * 1024 * 1024;
        Some(json!({
            "cpu": d.cpu.round() as u8,
            "mem": pct_f64(mem_used, d.mem_total).round() as u8,
            "mem_used": quantize_bytes(mem_used, BUCKET),
            "mem_total": d.mem_total,
            "disk": disk_pct,
            "disk_available": quantize_bytes(d.disk_free, BUCKET),
            "disk_total": d.disk_total,
            "egress": egress,
        }))
    }

    /// 系统监控页接口：按 Statbeam 格式返回主机信息、最新采样、时间序列与时段峰值。
    pub fn view(&self, span: i64) -> Value {
        self.window(parse_span(Some(span), ""), None)
    }

    pub fn window(&self, span: i64, until: Option<i64>) -> Value {
        let span = span.clamp(INTERVAL, KEEP);
        let db = self.db();
        match read_data(&db, span, until) {
            Ok(Some(v)) => v,
            Ok(None) => json!({ "ready": false, "interval": INTERVAL, "span": span }),
            Err(e) => {
                tracing::warn!(error = %e, "读取监控数据失败");
                json!({ "ready": false, "interval": INTERVAL, "span": span })
            }
        }
    }
}

fn quantize_bytes(v: u64, bucket: u64) -> u64 {
    if bucket == 0 {
        v
    } else {
        ((v + bucket / 2) / bucket) * bucket
    }
}

/// 汇总 LookLook 自身、活跃会话与后台子进程的根 PID，用于与整机外部进程切分
pub(crate) async fn own_roots(instances: &crate::instances::Instances, chat: &crate::chat::Chat) -> Roots {
    let mut roots = instances.process_roots().await;
    let chat_roots = chat.process_roots().await;
    for (id, pid) in chat_roots.sdk {
        if let Some(s) = roots.sessions.iter_mut().find(|s| s.id == id) {
            s.roots.push(pid);
        }
    }
    roots.helpers.extend(chat_roots.codex.into_iter().map(|p| ("Codex app-server".to_string(), p)));
    roots.codex_loaded = chat_roots.codex_loaded;
    roots.codex_bg = chat_roots.codex_bg.into_iter().map(|b| BgRoot { session: b.session, process_id: b.process_id, command: b.command, pid: b.pid }).collect();
    roots.helpers.extend(chat_roots.agy.iter().map(|p| ("Antigravity ACP".to_string(), *p)));
    roots.agy = chat_roots.agy.first().copied();
    roots.agy_loaded = chat_roots.agy_loaded;
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn mk_sample(ts: i64, cpu: f64, rx: f64, tx: f64, rd: f64, wr: f64) -> SampleDetail {
        SampleDetail {
            ts,
            cpu,
            cores: vec![cpu, cpu],
            load1: 0.5,
            load5: 0.4,
            load15: 0.3,
            mem_total: 1000 * MIB,
            mem_available: 400 * MIB, // 60% used
            swap_total: 500,
            swap_used: 50,
            disk_total: 2000,
            disk_used: 800, // 40% used
            disk_free: 1100,
            read_bps: Some(rd),
            write_bps: Some(wr),
            rx_bps: rx,
            tx_bps: tx,
            rx_bytes: 10_000,
            tx_bytes: 5_000,
            uptime: 3600,
            ..Default::default()
        }
    }

    #[test]
    fn parse_span_maps_new_and_legacy_values() {
        assert_eq!(parse_span(Some(900), ""), 900);
        assert_eq!(parse_span(Some(2_592_000), ""), 2_592_000);
        assert_eq!(parse_span(Some(12345), "6h"), 21_600);
        assert_eq!(parse_span(None, "24h"), 86_400);
        assert_eq!(parse_span(None, "7d"), 604_800);
        assert_eq!(parse_span(None, "unknown"), 900);
    }

    #[test]
    fn sqlite_aggregates_and_preserves_peaks() {
        let m = Metrics::new();
        m.save_host(&HostInfo {
            hostname: "devbox".into(),
            os: "Debian 13".into(),
            kernel: "6.12".into(),
            model: "Test CPU".into(),
            drive: "nvme0n1".into(),
            interface: "eth0".into(),
        });
        // 写入跨越 2 小时的样本，触发分钟级聚合（step = 60）
        let base = 1_700_000_040; // 整分钟
        m.record(mk_sample(base, 20.0, 100.0, 50.0, 10.0, 20.0), false);
        m.record(mk_sample(base + 5, 80.0, 400.0, 100.0, 50.0, 50.0), false);
        m.record(mk_sample(base + 7200, 40.0, 200.0, 100.0, 30.0, 10.0), false);

        // 15 分钟窗口内只有最后一条
        let v15 = m.view(900);
        assert_eq!(v15["ready"], true);
        assert_eq!(v15["step"], 5);
        assert_eq!(v15["series"].as_array().unwrap().len(), 1);
        assert_eq!(v15["host"]["hostname"], "devbox");

        // 6 小时窗口包含全部，步长切到 60s，峰值来自 5s 原始记录
        let v6h = m.view(21_600);
        assert_eq!(v6h["step"], 60);
        assert_eq!(v6h["series"].as_array().unwrap().len(), 2);
        assert_eq!(v6h["series"][0][2].as_f64().unwrap(), 50.0); // (20+80)/2
        assert_eq!(v6h["peaks"]["cpu"].as_f64().unwrap(), 80.0);
        assert_eq!(v6h["peaks"]["net"].as_f64().unwrap(), 500.0); // 400+100
        assert_eq!(v6h["peaks"]["io"].as_f64().unwrap(), 100.0); // 50+50

        let brief = m.brief().unwrap();
        assert_eq!(brief["cpu"].as_f64().unwrap(), 40.0);
        assert_eq!(brief["mem"].as_f64().unwrap(), 60.0);
        // 概要按 128 MiB 就近取整，实际使用的 600 MiB 显示为 640 MiB。
        assert_eq!(brief["mem_used"].as_u64().unwrap(), 640 * MIB);
        assert_eq!(v6h["latest"]["mem_available"], 400 * MIB);
    }

    #[test]
    fn historical_window_excludes_both_edges_and_counts_only_available_counters() {
        let m = Metrics::new();
        let base = 1_700_000_040;
        for (offset, cpu) in [(0, 99.), (5, 10.), (60, 30.), (65, 50.), (7205, 40.), (7210, 90.)] {
            let mut d = mk_sample(base + offset, cpu, 2., 3., cpu, 100. - cpu);
            if offset == 60 {
                d.dram_read_bps = Some(1024.);
            }
            m.record(d, false);
        }
        let v = m.window(7200, Some(base + 7205));
        assert_eq!(v["latest"]["ts"], base + 7210);
        assert_eq!(v["end"], base + 7205);
        assert_eq!(v["peaks"]["cpu"], 50.);
        assert_eq!(v["series"][1][2], 40.);
        assert_eq!(v["series"][1][9], 10.);
        assert_eq!(v["bounds"][1][5], json!([30., 50., 2.]));
        assert_eq!(v["bounds"][1][6], json!([50., 70., 2.]));
        assert_eq!(v["bounds"][1][12], json!([1024., 1024., 1.]));
        assert_eq!(v["series"][1][14], 1024.);
        assert!(v["series"][1][15].is_null());
        let raw = m.window(5, Some(base + 65));
        assert_eq!(raw["step"], 5);
        assert_eq!(raw["series"].as_array().unwrap().len(), 2);
        assert_eq!(raw["series"][1][2], 50.);
        assert!(m.window(30, Some(base + 200))["series"].as_array().unwrap().is_empty());
    }

    #[test]
    fn legacy_schema_keeps_original_samples_and_minute_peaks() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE samples(ts INTEGER PRIMARY KEY,cpu REAL,mem REAL,disk REAL,
            rx REAL,tx REAL,rd REAL,wr REAL,detail TEXT NOT NULL);
            CREATE TABLE minutes(ts INTEGER PRIMARY KEY,n INTEGER,cpu REAL,mem REAL,disk REAL,
            rx REAL,tx REAL,rd REAL,wr REAL,max_cpu REAL,max_mem REAL,max_disk REAL,max_net REAL,max_io REAL);
            INSERT INTO minutes VALUES(6000,1,42,10,20,1,2,3,4,42,10,20,3,7);",
        )
        .unwrap();
        let sample = mk_sample(6000, 42., 1., 2., 3., 4.);
        let mut detail = json!(sample);
        detail.as_object_mut().unwrap().retain(|_, value| !value.is_null());
        db.execute(
            "INSERT INTO samples VALUES(6000,42,10,20,1,2,3,4,?1)",
            [detail.to_string()],
        )
        .unwrap();
        setup_db(&db).unwrap();
        setup_db(&db).unwrap();
        assert_eq!(read_data(&db, 900, None).unwrap().unwrap()["series"][0][2], 42.);
        record_sample(&mut db, &mk_sample(13200, 20., 1., 2., 3., 4.)).unwrap();
        let view = read_data(&db, 7200, None).unwrap().unwrap();
        assert_eq!(recover_bounds(&db, i64::MAX).unwrap(), Some(6000));
        assert_eq!(recover_bounds(&db, i64::MAX).unwrap(), None);
        let recovered = read_data(&db, 7200, None).unwrap().unwrap();
        assert_eq!(recovered["bounds"][0][5], json!([3., 3., 1.]));
        assert_eq!(view["peaks"]["cpu"], 42.);
        assert_eq!(view["series"][0][2], 42.);
        assert!(view["series"][0][12].is_null());
    }

    #[test]
    fn prune_removes_samples_older_than_30_days() {
        let m = Metrics::new();
        let now = 1_750_000_000;
        m.record(mk_sample(now - 31 * DAY, 10.0, 0.0, 0.0, 0.0, 0.0), false);
        m.record(mk_sample(now, 25.0, 0.0, 0.0, 0.0, 0.0), true);
        let v = m.view(2_592_000);
        assert_eq!(v["series"].as_array().unwrap().len(), 1);
        assert_eq!(v["first"].as_i64().unwrap(), now);
    }

    #[test]
    fn native_sampler_collects_host_metrics() {
        let mut s = platform_sampler::NativeSampler::new();
        let info = s.host_info();
        assert!(!info.hostname.is_empty());
        assert!(s.sample().is_none(), "首次采样建立基线");
        std::thread::sleep(Duration::from_millis(120));
        let d = s.sample().expect("第二次采样产出有效数据");
        assert!(d.mem_total > 0);
        assert!(!d.cores.is_empty());
        assert!(d.cpu >= 0.0 && d.cpu <= 100.0);
    }
}

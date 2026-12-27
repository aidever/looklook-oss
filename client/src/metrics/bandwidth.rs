//! Linux Intel IMC counters. Accept only PMUs publishing the event layout and
//! MiB scale we understand. A partial set of sockets/channels is not a host total.
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::FromRawFd;
use std::path::Path;

struct Counter {
    file: File,
    bytes: f64,
    previous: Option<[u64; 3]>,
}

fn config(text: &str) -> Option<u64> {
    let mut event = None;
    let mut mask = None;
    for field in text.trim().split(',') {
        let (key, value) = field.split_once('=')?;
        let value = u8::from_str_radix(value.strip_prefix("0x")?, 16).ok()? as u64;
        match key {
            "event" => event = Some(value),
            "umask" => mask = Some(value),
            _ => return None,
        }
    }
    Some(event? | (mask? << 8))
}

impl Counter {
    fn open(dir: &Path, cpu: i32, name: &str) -> Option<Self> {
        let read = |key: &str| fs::read_to_string(dir.join(key)).ok();
        let event = format!("events/cas_count_{name}");
        if read("format/event")?.trim() != "config:0-7"
            || read("format/umask")?.trim() != "config:8-15"
            || read(&format!("{event}.unit"))?.trim() != "MiB"
        {
            return None;
        }
        let bytes = read(&format!("{event}.scale"))?.trim().parse::<f64>().ok()? * 1048576.;
        if !bytes.is_finite() || bytes <= 0. {
            return None;
        }
        // perf_event_attr VER0, read_format = TOTAL_TIME_ENABLED | TOTAL_TIME_RUNNING.
        #[repr(C)]
        struct Attr {
            kind: u32,
            size: u32,
            config: u64,
            period: u64,
            sample_type: u64,
            read_format: u64,
            reserved: [u64; 3],
        }
        let attr = Attr {
            kind: read("type")?.trim().parse().ok()?,
            size: std::mem::size_of::<Attr>() as u32,
            config: config(&read(&event)?)?,
            period: 0,
            sample_type: 0,
            read_format: 3,
            reserved: [0; 3],
        };
        // SAFETY: attr lives through the call. Successful calls return a fresh
        // descriptor, owned exclusively by File. PERF_FLAG_FD_CLOEXEC = 8.
        let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attr, -1, cpu, -1, 8) };
        if fd < 0 {
            return None;
        }
        let file = unsafe { File::from_raw_fd(fd as i32) };
        Some(Self {
            file,
            bytes,
            previous: None,
        })
    }

    fn rate(&mut self) -> Option<f64> {
        let mut buf = [0u8; 24];
        if self.file.read(&mut buf).ok() != Some(buf.len()) {
            self.previous = None;
            return None;
        }
        let now = std::array::from_fn(|i| u64::from_ne_bytes(buf[i * 8..i * 8 + 8].try_into().unwrap()));
        let prev = self.previous.replace(now)?;
        let running = now[2].checked_sub(prev[2])?;
        let enabled = now[1].checked_sub(prev[1])?;
        if running == 0 || running != enabled {
            return None;
        }
        Some(now[0].checked_sub(prev[0])? as f64 * self.bytes * 1e9 / running as f64)
    }
}

#[derive(Default)]
pub(super) struct Bandwidth(Vec<[Counter; 2]>);

impl Bandwidth {
    pub(super) fn detect() -> Option<Self> {
        let mut counters = Vec::new();
        for entry in fs::read_dir("/sys/bus/event_source/devices").ok()? {
            let dir = entry.ok()?.path();
            let name = dir.file_name()?.to_str()?;
            if !name
                .strip_prefix("uncore_imc_")
                .is_some_and(|n| n.parse::<u32>().is_ok())
            {
                continue;
            }
            let cpus = fs::read_to_string(dir.join("cpumask")).ok()?;
            for item in cpus.trim().split(',') {
                let (lo, hi) = item.split_once('-').unwrap_or((item, item));
                for cpu in lo.parse::<i32>().ok()?..=hi.parse().ok()? {
                    counters.push([Counter::open(&dir, cpu, "read")?, Counter::open(&dir, cpu, "write")?]);
                }
            }
        }
        Some(Self(counters))
    }

    pub(super) fn sample(&mut self) -> Option<[f64; 2]> {
        let mut total = [0.; 2];
        let mut valid = !self.0.is_empty();
        for pair in &mut self.0 {
            for (i, counter) in pair.iter_mut().enumerate() {
                match counter.rate() {
                    Some(rate) => total[i] += rate,
                    None => valid = false,
                }
            }
        }
        valid.then_some(total)
    }
}

#[test]
fn accepts_only_known_imc_fields() {
    assert_eq!(config("event=0x04,umask=0x03\n"), Some(0x304));
    assert_eq!(config("event=0x04,other=0x01"), None);
}

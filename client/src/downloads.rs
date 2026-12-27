//! 桌面应用（Win/Mac App）内置下载管理器：
//! - 支持流式下载到系统 Downloads 目录（先写 `.part` 临时文件，完成后原子改名，自动去重文件名如 `foo (1).ext`）
//! - 实时追踪已下载字节数、总大小、下载速度（bytes/s）、状态（queued / downloading / done / failed / cancelled）
//! - 支持取消、重试、打开文件、在文件管理器中定位、删除与清理已完成记录
//! - 同时接收 Tauri `WebviewWindowBuilder::on_download` 回调，避免 WebView 静默下载无进度反馈

#[cfg(any(windows, target_os = "macos"))]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::error::LocalError;

const MAX_ITEMS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: String,
    pub filename: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<String>,
    #[serde(default)]
    pub native: bool,
    /// `queued` | `downloading` | `done` | `failed` | `cancelled`
    pub state: String,
    pub received: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub speed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
}

struct Entry {
    item: DownloadItem,
    cancel: Option<CancellationToken>,
    explicit_name: Option<String>,
}

struct Manager {
    items: Vec<Entry>,
    /// 记录由 WebView 原生下载（例如 blob: 链接）对应的 URL -> id
    #[cfg(any(windows, target_os = "macos"))]
    webview_by_url: HashMap<String, String>,
}

static MGR: OnceLock<Mutex<Manager>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn mgr() -> &'static Mutex<Manager> {
    MGR.get_or_init(|| {
        Mutex::new(Manager {
            items: Vec::new(),
            #[cfg(any(windows, target_os = "macos"))]
            webview_by_url: HashMap::new(),
        })
    })
}

fn next_id() -> String {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("dl-{}-{}", crate::util::system_ms(), n)
}

/// 下载目录：优先系统 Downloads 目录，回退 ~/Downloads
pub fn download_dir() -> PathBuf {
    if let Some(d) = dirs::download_dir() {
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    let fallback = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("Downloads");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// 清洗文件名，防止路径穿越或非法字符
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

/// 在下载目录里挑一个不重名的目标路径（`foo.txt` → `foo (1).txt`）
#[cfg(any(windows, target_os = "macos"))]
pub fn pick_dest(filename: &str) -> PathBuf {
    let dir = download_dir();
    let name = sanitize_filename(filename);
    let candidate = dir.join(&name);
    if !candidate.exists() && !part_path(&candidate).exists() {
        return candidate;
    }
    let (stem, ext) = match Path::new(&name).file_stem().and_then(|s| s.to_str()) {
        Some(st) => {
            let ex = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("");
            (st.to_string(), ex.to_string())
        }
        None => (name.clone(), String::new()),
    };
    for i in 1..=9999 {
        let next = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let p = dir.join(next);
        if !p.exists() && !part_path(&p).exists() {
            return p;
        }
    }
    dir.join(format!("{stem}-{}", crate::util::system_ms()))
}

/// 在下载目录里挑一个不重名的目标路径，并原子创建对应的 `.part` 文件，避免并发同名下载互相覆盖
async fn create_dest_part(dir: &Path, filename: &str) -> std::io::Result<(PathBuf, PathBuf, tokio::fs::File)> {
    let name = sanitize_filename(filename);
    let (stem, ext) = match Path::new(&name).file_stem().and_then(|s| s.to_str()) {
        Some(st) => {
            let ex = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("");
            (st.to_string(), ex.to_string())
        }
        None => (name.clone(), String::new()),
    };

    for i in 0..=9999u32 {
        let next = if i == 0 {
            name.clone()
        } else if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let candidate = dir.join(next);
        if candidate.exists() {
            continue;
        }
        let part = part_path(&candidate);
        match tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await {
            Ok(file) => return Ok((candidate, part, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let fallback = dir.join(format!("{stem}-{}", crate::util::system_ms()));
    let part = part_path(&fallback);
    let file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await?;
    Ok((fallback, part, file))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn filename_from_url(url: &str) -> String {
    if let Ok(parsed) = reqwest::Url::parse(url) {
        // 优先看 ?path=... 或 ?name=...（看看的 /api/fs/download?path=...）
        for (k, v) in parsed.query_pairs() {
            if matches!(k.as_ref(), "name" | "path" | "file") && !v.is_empty() {
                let s = sanitize_filename(&v);
                if s != "download" {
                    return s;
                }
            }
        }
        if let Some(seg) = parsed.path_segments().and_then(|mut s| s.next_back()) {
            if !seg.is_empty() && seg != "download" && seg != "zip" {
                let decoded = urlencoding_decode(seg);
                let s = sanitize_filename(&decoded);
                if s != "download" {
                    return s;
                }
            }
        }
    }
    "download".to_string()
}

fn urlencoding_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn filename_from_disposition(hdr: &str) -> Option<String> {
    // filename*=UTF-8''... 或 filename="..."
    for part in hdr.split(';') {
        let p = part.trim();
        if let Some(rest) = p.strip_prefix("filename*=").or_else(|| p.strip_prefix("FILENAME*=")) {
            let val = rest.trim().trim_matches('"');
            let encoded = val.split_once("''").map(|(_, r)| r).unwrap_or(val);
            let decoded = urlencoding_decode(encoded);
            if !decoded.is_empty() {
                return Some(sanitize_filename(&decoded));
            }
        }
    }
    for part in hdr.split(';') {
        let p = part.trim();
        if let Some(rest) = p.strip_prefix("filename=").or_else(|| p.strip_prefix("FILENAME=")) {
            let val = rest.trim().trim_matches('"');
            if !val.is_empty() {
                return Some(sanitize_filename(val));
            }
        }
    }
    None
}

fn trim_history(m: &mut Manager) {
    while m.items.len() > MAX_ITEMS {
        if let Some(pos) = m.items.iter().rposition(|e| matches!(e.item.state.as_str(), "done" | "failed" | "cancelled")) {
            m.items.remove(pos);
        } else {
            break;
        }
    }
}

pub fn list() -> Vec<DownloadItem> {
    let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.items.iter().map(|e| e.item.clone()).collect()
}

/// 校验并补全下载地址：仅允许本机管理台同源的 `/api/` 路径，防止传入任意外部地址
fn resolve_download_url(base_url: Option<&str>, raw_url: &str) -> Result<String, LocalError> {
    let base = base_url.ok_or_else(|| LocalError::new("DOWNLOAD_UNAVAILABLE"))?;
    let base_parsed = reqwest::Url::parse(base).map_err(|_| LocalError::new("DOWNLOAD_UNAVAILABLE"))?;
    let full = if raw_url.starts_with("/api/") {
        format!("{}{}", base.trim_end_matches('/'), raw_url)
    } else if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
        raw_url.to_string()
    } else {
        return Err(LocalError::invalid("url", "invalid"));
    };
    let parsed = reqwest::Url::parse(&full).map_err(|_| LocalError::invalid("url", "invalid"))?;
    if parsed.origin() != base_parsed.origin() || !parsed.path().starts_with("/api/") {
        return Err(LocalError::invalid("url", "invalid"));
    }
    Ok(parsed.into())
}

/// 发起一个受管理的流式下载（仅支持本机管理台 `/api/...` 地址）
pub fn start(
    base_url: Option<&str>,
    raw_url: String,
    filename: Option<String>,
    device: Option<String>,
    shared: Option<String>,
) -> Result<DownloadItem, LocalError> {
    let full_url = resolve_download_url(base_url, &raw_url)?;

    let init_name = filename
        .as_deref()
        .map(sanitize_filename)
        .filter(|s| !s.is_empty() && s != "download")
        .unwrap_or_else(|| filename_from_url(&full_url));

    let explicit_name = filename.filter(|s| !s.trim().is_empty());
    let id = next_id();
    let cancel = CancellationToken::new();
    let item = DownloadItem {
        id: id.clone(),
        filename: init_name,
        url: full_url.clone(),
        device: device.clone(),
        shared: shared.clone(),
        native: false,
        state: "queued".to_string(),
        received: 0,
        total: None,
        speed: 0,
        path: None,
        error: None,
        started_at: crate::util::system_ms(),
        finished_at: None,
    };
    {
        let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        m.items.insert(0, Entry { item: item.clone(), cancel: Some(cancel.clone()), explicit_name: explicit_name.clone() });
        trim_history(&mut m);
    }

    tokio::spawn(run_download(id, full_url, explicit_name, device, shared, cancel));
    Ok(item)
}

async fn run_download(
    id: String,
    url: String,
    explicit_name: Option<String>,
    device: Option<String>,
    shared: Option<String>,
    cancel: CancellationToken,
) {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
    let _permit = tokio::select! {
        biased;
        _ = cancel.cancelled() => return finish_state(&id, "cancelled", None, None),
        slot = SLOTS.acquire() => slot.expect("download semaphore never closes"),
    };
    {
        let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = m.items.iter_mut().find(|e| e.item.id == id) else { return };
        e.item.state = "downloading".into();
    }
    // 不让回环请求或设备头被系统代理、HTTP 重定向带到其他来源。
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(120))
        .build()
    {
        Ok(client) => client,
        Err(e) => return finish_state(&id, "failed", None, Some(e.to_string())),
    };
    let mut req = client.get(&url);
    if let Some(d) = device.as_deref().filter(|s| !s.is_empty()) {
        req = req.header("X-LL-Device", d);
    }
    if let Some(s) = shared.as_deref().filter(|s| !s.is_empty()) {
        req = req.header("X-Looklook-Shared", s);
    }

    let resp = tokio::select! {
        _ = cancel.cancelled() => {
            finish_state(&id, "cancelled", None, None);
            return;
        }
        r = req.send() => r,
    };

    let mut resp = match resp {
        Ok(r) => r,
        Err(e) => {
            finish_state(&id, "failed", None, Some(e.without_url().to_string()));
            return;
        }
    };
    if resp.status() != reqwest::StatusCode::OK {
        finish_state(&id, "failed", None, Some(format!("HTTP {}", resp.status().as_u16())));
        return;
    }

    let total = resp.content_length();
    let disp_name = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(filename_from_disposition);
    let final_name = explicit_name
        .as_deref()
        .map(sanitize_filename)
        .or(disp_name)
        .unwrap_or_else(|| filename_from_url(&url));

    let (dest, part, mut file) = match create_dest_part(&download_dir(), &final_name).await {
        Ok(v) => v,
        Err(e) => {
            finish_state(&id, "failed", None, Some(e.to_string()));
            return;
        }
    };
    let actual_filename = dest.file_name().and_then(|n| n.to_str()).unwrap_or(&final_name).to_string();

    {
        let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = m.items.iter_mut().find(|e| e.item.id == id) {
            e.item.filename = actual_filename;
            e.item.total = total;
            e.item.path = Some(dest.display().to_string());
        }
    }

    let mut received: u64 = 0;
    let mut last_tick = Instant::now();
    let mut last_bytes: u64 = 0;

    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                finish_state(&id, "cancelled", None, None);
                return;
            }
            c = resp.chunk() => c,
        };
        match chunk {
            Ok(Some(bytes)) => {
                if let Err(e) = file.write_all(&bytes).await {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part).await;
                    finish_state(&id, "failed", None, Some(e.to_string()));
                    return;
                }
                received += bytes.len() as u64;
                let elapsed = last_tick.elapsed();
                if elapsed >= Duration::from_millis(250) {
                    let delta = received.saturating_sub(last_bytes);
                    let speed = (delta as f64 / elapsed.as_secs_f64().max(0.05)) as u64;
                    last_tick = Instant::now();
                    last_bytes = received;
                    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(e) = m.items.iter_mut().find(|e| e.item.id == id) {
                        e.item.received = received;
                        e.item.speed = speed;
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                finish_state(&id, "failed", None, Some(e.to_string()));
                return;
            }
        }
    }

    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        finish_state(&id, "failed", None, Some(e.to_string()));
        return;
    }
    drop(file);

    if cancel.is_cancelled() || total.is_some_and(|n| n != received) {
        let _ = tokio::fs::remove_file(&part).await;
        if cancel.is_cancelled() {
            return finish_state(&id, "cancelled", None, None);
        }
        return finish_state(&id, "failed", None, Some("Incomplete download".into()));
    }

    // Publish without replacing a file created by another app during the transfer.
    let publish = publish_part(part, dest.clone()).await;
    if let Err(e) = publish {
        finish_state(&id, "failed", None, Some(e.to_string()));
        return;
    }

    {
        let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = m.items.iter_mut().find(|e| e.item.id == id) {
            e.item.received = received;
            if e.item.total.is_none() {
                e.item.total = Some(received);
            }
            e.item.speed = 0;
        }
    }
    finish_state(&id, "done", Some(dest.display().to_string()), None);
}

async fn publish_part(part: PathBuf, dest: PathBuf) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        tempfile::TempPath::try_from_path(part)?.persist_noclobber(dest).map_err(|e| e.error)
    })
    .await?
}

fn finish_state(id: &str, state: &str, path: Option<String>, error: Option<String>) {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = m.items.iter_mut().find(|e| e.item.id == id) {
        e.item.state = state.to_string();
        e.item.speed = 0;
        e.item.finished_at = Some(crate::util::system_ms());
        if let Some(p) = path {
            e.item.path = Some(p);
        }
        e.item.error = error;
        e.cancel = None;
    }
    trim_history(&mut m);
}

/// Tauri WebView 原生下载（例如 blob: 链接）开始时登记
#[cfg(any(windows, target_os = "macos"))]
pub fn track_webview_start(url: String, dest: &Path) {
    let id = next_id();
    let filename = dest.file_name().and_then(|n| n.to_str()).unwrap_or("download").to_string();
    let item = DownloadItem {
        id: id.clone(),
        filename,
        url: url.clone(),
        device: None,
        shared: None,
        native: true,
        state: "downloading".to_string(),
        received: 0,
        total: None,
        speed: 0,
        path: Some(dest.display().to_string()),
        error: None,
        started_at: crate::util::system_ms(),
        finished_at: None,
    };
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.webview_by_url.insert(url, id);
    m.items.insert(0, Entry { item, cancel: None, explicit_name: None });
    trim_history(&mut m);
}

/// Tauri WebView 原生下载结束时更新状态
#[cfg(any(windows, target_os = "macos"))]
pub fn track_webview_finish(url: &str, path: Option<PathBuf>, success: bool) {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = m.webview_by_url.remove(url) else { return };
    if let Some(e) = m.items.iter_mut().find(|e| e.item.id == id) {
        e.item.state = if success { "done" } else { "failed" }.to_string();
        e.item.finished_at = Some(crate::util::system_ms());
        if let Some(p) = path {
            if let Ok(meta) = std::fs::metadata(&p) {
                e.item.received = meta.len();
                e.item.total = Some(meta.len());
            }
            e.item.path = Some(p.display().to_string());
        }
    }
}

pub fn cancel(id: &str) -> Result<(), LocalError> {
    let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = m.items.iter().find(|e| e.item.id == id) else {
        return Err(LocalError::not_found());
    };
    let c = e.cancel.as_ref().ok_or_else(|| LocalError::invalid("id", "invalid"))?;
    c.cancel();
    Ok(())
}

pub fn retry(base_url: Option<&str>, id: &str) -> Result<DownloadItem, LocalError> {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let e = m.items.iter_mut().find(|e| e.item.id == id).ok_or_else(LocalError::not_found)?;
    if e.item.native || !matches!(e.item.state.as_str(), "failed" | "cancelled") {
        return Err(LocalError::invalid("id", "invalid"));
    }
    let url = resolve_download_url(base_url, &e.item.url)?;
    let cancel = CancellationToken::new();
    e.cancel = Some(cancel.clone());
    let item = &mut e.item;
    item.state = "queued".into();
    item.received = 0;
    item.total = None;
    item.error = None;
    item.path = None;
    item.finished_at = None;
    item.started_at = crate::util::system_ms();
    tokio::spawn(run_download(item.id.clone(), url, e.explicit_name.clone(), item.device.clone(), item.shared.clone(), cancel));
    Ok(item.clone())
}

pub fn remove(id: &str) -> Result<(), LocalError> {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = m.items.iter().position(|e| e.item.id == id) else {
        return Err(LocalError::not_found());
    };
    if matches!(m.items[pos].item.state.as_str(), "queued" | "downloading") {
        return Err(LocalError::invalid("id", "invalid"));
    }
    m.items.remove(pos);
    Ok(())
}

pub fn reset() {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    for entry in m.items.drain(..) {
        if let Some(cancel) = entry.cancel {
            cancel.cancel();
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    m.webview_by_url.clear();
}

pub fn clear_finished() {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.items.retain(|e| e.item.state != "done");
}

pub fn reveal(id: &str) -> Result<(), LocalError> {
    let path = {
        let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        m.items.iter().find(|e| e.item.id == id && e.item.state == "done").and_then(|e| e.item.path.clone())
    }
    .ok_or_else(LocalError::not_found)?;
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err(LocalError::not_found());
    }
    if crate::util::reveal_in_file_manager(&p) {
        Ok(())
    } else {
        Err(LocalError::new("REVEAL_FAILED"))
    }
}

pub fn open_file(id: &str) -> Result<(), LocalError> {
    let path = {
        let m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        m.items.iter().find(|e| e.item.id == id && e.item.state == "done").and_then(|e| e.item.path.clone())
    }
    .ok_or_else(LocalError::not_found)?;
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err(LocalError::not_found());
    }
    if crate::util::open_url(&path) { Ok(()) } else { Err(LocalError::new("REVEAL_FAILED")) }
}

#[cfg(test)]
mod tests {
    use super::{filename_from_disposition, filename_from_url, resolve_download_url, sanitize_filename};

    #[tokio::test]
    async fn concurrent_names_and_late_collision_preserve_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (a, b) = tokio::join!(super::create_dest_part(dir, "abc.txt"), super::create_dest_part(dir, "abc.txt"));
        let (first, part, file) = a.unwrap();
        let (second, part2, file2) = b.unwrap();
        assert_ne!(first, second);
        drop((file, file2));
        std::fs::write(&first, "other file").unwrap();
        assert!(super::publish_part(part.clone(), first.clone()).await.is_err());
        assert_eq!(std::fs::read_to_string(first).unwrap(), "other file");
        assert!(!part.exists());
        super::publish_part(part2, second.clone()).await.unwrap();
        assert!(second.exists());
    }

    #[tokio::test]
    async fn queued_cancel_retry_and_clear_preserve_recoverable_records() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let base = Some(url.as_str());
        let jobs: Vec<_> = (0..4).map(|_| super::start(base, "/api/fs/download".into(), None, None, None).unwrap()).collect();
        let id = &jobs[3].id;
        async fn wait(id: &str, state: &str) {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !super::list().iter().any(|x| x.id == id && x.state == state) {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }).await.unwrap();
        }
        wait(&jobs[2].id, "downloading").await;
        wait(id, "queued").await;
        assert!(super::remove(id).is_err());
        super::cancel(id).unwrap();
        wait(id, "cancelled").await;
        super::clear_finished();
        assert_eq!(super::retry(base, id).unwrap().id, *id);
        assert!(super::retry(base, id).is_err());
        drop(listener);
        for job in jobs {
            wait(&job.id, "failed").await;
            super::remove(&job.id).unwrap();
        }
    }

    #[test]
    fn parses_disposition_filenames() {
        assert_eq!(filename_from_disposition(r#"attachment; filename="report.pdf""#).as_deref(), Some("report.pdf"));
        assert_eq!(filename_from_disposition("attachment; filename*=UTF-8''%E6%B5%8B%E8%AF%95.txt").as_deref(), Some("测试.txt"));
    }

    #[test]
    fn parses_url_and_sanitizes() {
        assert_eq!(filename_from_url("http://127.0.0.1:7681/api/fs/download?path=%2Ftmp%2Fhello.zip"), "hello.zip");
        assert_eq!(sanitize_filename("../../evil:name?.txt"), "evil_name_.txt");
    }

    #[test]
    fn resolves_only_same_origin_api_urls() {
        let base = Some("http://127.0.0.1:7681");
        assert_eq!(
            resolve_download_url(base, "/api/fs/download?path=%2Ftmp%2Fa.txt").unwrap(),
            "http://127.0.0.1:7681/api/fs/download?path=%2Ftmp%2Fa.txt"
        );
        assert_eq!(
            resolve_download_url(base, "http://127.0.0.1:7681/api/fs/zip?p=1").unwrap(),
            "http://127.0.0.1:7681/api/fs/zip?p=1"
        );
        assert!(resolve_download_url(base, "https://evil.example.com/api/fs/download").is_err());
        assert!(resolve_download_url(base, "http://127.0.0.1:7681/other").is_err());
        assert!(resolve_download_url(base, "/other").is_err());
        assert!(resolve_download_url(None, "/api/fs/download").is_err());
    }
}

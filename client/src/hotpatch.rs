//! 小补丁热更新运行时（Hot Patch）：
//!
//! - 不替换二进制、不重启客户端、不中断终端/AI 会话与 WebRTC 连接，秒级原子热切换管理台前端与注入脚本。
//! - 磁盘目录：`{home}/patches/<patch_id>/files/` + `meta.json`，状态记录在 `{home}/patches/state.json`。
//! - 兼容性绑定：每个补丁声明 `min_core_version` / `max_core_version`；当客户端大版本升级后，旧补丁自动失效并清理，
//!   无缝切回新大版本自带的内置前端。
//! - 自愈看门狗：新补丁激活后在 `index.html` 注入 `<meta name="ll-patch" content="{id}">`；前端挂载成功后调用
//!   `POST /api/update/patch/ack` 确认健康。若未确认前连续失败（前端上报启动报错，或多次返回页面仍无 ACK），
//!   自动回退到上一可用补丁或内置界面，并拉黑坏补丁，彻底杜绝“白屏锁死”。

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::account::VERSION;

pub const MAX_PATCH_ARCHIVE: u64 = 32 << 20;
pub const MAX_PATCH_UNPACKED: u64 = 128 << 20;
pub const MAX_PATCH_FILES: usize = 2000;
/// 未收到前端 ACK 时最多下发几次 `index.html`；超过即判定该补丁无法正常启动并自动回退。
const MAX_UNACKED_SERVES: u32 = 6;
/// 本地最多保留的历史补丁数量（除当前激活补丁外，用于一键秒级回退）。
const KEEP_HISTORY_PATCHES: usize = 3;

const STATE_FILE: &str = "state.json";
const META_FILE: &str = "meta.json";
const FILES_DIR: &str = "files";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PatchState {
    pub active: Option<String>,
    pub previous: Option<String>,
    #[serde(default)]
    pub verified: Vec<String>,
    #[serde(default)]
    pub bad: Vec<String>,
    #[serde(default)]
    pub unacked_serves: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledPatchMeta {
    pub id: String,
    pub min_core_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_core_version: Option<String>,
    pub sha256: String,
    pub size_bytes: u64,
    pub files_count: u32,
    pub installed_at: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct ActivePatch {
    pub meta: InstalledPatchMeta,
    pub files_dir: PathBuf,
    pub verified: bool,
    pub index_html: Vec<u8>,
}

static HOME: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
static ACTIVE: OnceLock<RwLock<Option<Arc<ActivePatch>>>> = OnceLock::new();

fn home_lock() -> &'static RwLock<Option<PathBuf>> {
    HOME.get_or_init(|| RwLock::new(None))
}

fn active_lock() -> &'static RwLock<Option<Arc<ActivePatch>>> {
    ACTIVE.get_or_init(|| RwLock::new(None))
}

fn patches_root(home: &Path) -> PathBuf {
    home.join("patches")
}

fn state_path(home: &Path) -> PathBuf {
    patches_root(home).join(STATE_FILE)
}

fn patch_dir(home: &Path, id: &str) -> PathBuf {
    patches_root(home).join(id)
}

pub fn is_valid_patch_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('.')
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && !id.contains("..")
}

/// 补丁是否兼容当前客户端核心版本。
pub fn compatible_with_core(core_version: &str, min_core: &str, max_core: Option<&str>) -> bool {
    let parse = |s: &str| Version::parse(s.trim().trim_start_matches('v')).ok();
    let (Some(cur), Some(min)) = (parse(core_version), parse(min_core)) else {
        return false;
    };
    if cur < min {
        return false;
    }
    match max_core.map(str::trim).filter(|s| !s.is_empty()) {
        Some(max_s) => parse(max_s).is_some_and(|max| cur <= max),
        None => cur.major == min.major && cur.minor == min.minor,
    }
}

fn read_state(home: &Path) -> PatchState {
    std::fs::read_to_string(state_path(home))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_state(home: &Path, st: &PatchState) -> Result<(), String> {
    let root = patches_root(home);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let tmp = root.join(format!(".state.tmp-{}", crate::util::random_id(6)));
    let body = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, state_path(home)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn read_meta(home: &Path, id: &str) -> Option<InstalledPatchMeta> {
    if !is_valid_patch_id(id) {
        return None;
    }
    let raw = std::fs::read_to_string(patch_dir(home, id).join(META_FILE)).ok()?;
    let meta: InstalledPatchMeta = serde_json::from_str(&raw).ok()?;
    (meta.id == id).then_some(meta)
}

/// 在 HTML 的 `<head>` 后注入 `<meta name="ll-patch" content="{id}">`，让前端精准感知自己加载的是哪一版热补丁。
fn inject_patch_meta(html: &str, id: &str) -> Vec<u8> {
    let tag = format!(r#"<meta name="ll-patch" content="{id}">"#);
    if html.contains(r#"name="ll-patch""#) {
        return html.as_bytes().to_vec();
    }
    if let Some(pos) = html.find("<head>") {
        let idx = pos + "<head>".len();
        let mut out = String::with_capacity(html.len() + tag.len());
        out.push_str(&html[..idx]);
        out.push_str(&tag);
        out.push_str(&html[idx..]);
        return out.into_bytes();
    }
    if let Some(pos) = html.find("</head>") {
        let mut out = String::with_capacity(html.len() + tag.len());
        out.push_str(&html[..pos]);
        out.push_str(&tag);
        out.push_str(&html[pos..]);
        return out.into_bytes();
    }
    format!("{tag}{html}").into_bytes()
}

fn load_active_from_disk(home: &Path, id: &str, verified: bool) -> Option<Arc<ActivePatch>> {
    let meta = read_meta(home, id)?;
    if !compatible_with_core(VERSION, &meta.min_core_version, meta.max_core_version.as_deref()) {
        return None;
    }
    let files_dir = patch_dir(home, id).join(FILES_DIR);
    let html_raw = std::fs::read_to_string(files_dir.join("index.html")).ok()?;
    if html_raw.trim().is_empty() {
        return None;
    }
    let index_html = inject_patch_meta(&html_raw, &meta.id);
    Some(Arc::new(ActivePatch { meta, files_dir, verified, index_html }))
}

fn set_active_mem(patch: Option<Arc<ActivePatch>>) {
    if let Ok(mut g) = active_lock().write() {
        *g = patch;
    }
}

/// 进程启动时初始化热补丁状态：加载兼容的已激活补丁；大版本升级后自动停用并清理旧核心版本的补丁。
pub fn init(home: &Path) {
    if let Ok(mut h) = home_lock().write() {
        *h = Some(home.to_path_buf());
    }
    let mut st = read_state(home);
    let mut changed = false;

    if let Some(id) = st.active.clone() {
        let verified = st.verified.iter().any(|v| v == &id);
        match load_active_from_disk(home, &id, verified) {
            Some(ap) => {
                tracing::info!(patch_id = %ap.meta.id, verified, "已加载小补丁热更新覆盖层");
                set_active_mem(Some(ap));
            }
            None => {
                tracing::info!(patch_id = %id, core = VERSION, "旧热更新补丁与当前核心版本不兼容或已失效，已自动恢复内置界面");
                st.active = None;
                st.unacked_serves = 0;
                changed = true;
                set_active_mem(None);
            }
        }
    } else {
        set_active_mem(None);
    }

    if let Some(prev) = st.previous.clone() {
        if read_meta(home, &prev).is_none_or(|m| !compatible_with_core(VERSION, &m.min_core_version, m.max_core_version.as_deref())) {
            st.previous = None;
            changed = true;
        }
    }

    if changed {
        let _ = write_state(home, &st);
    }
    prune_incompatible_and_old(home, &st);
}

/// 当前激活的热补丁快照（O(1) 内存读取）。
pub fn current() -> Option<Arc<ActivePatch>> {
    active_lock().read().ok().and_then(|g| g.clone())
}

/// 当前激活的热补丁 id。
pub fn active_id() -> Option<String> {
    current().map(|p| p.meta.id.clone())
}

/// 检查路径是否为允许的补丁内相对路径（白名单 + 路径穿越防护）。
fn is_allowed_patch_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.len() > 240 {
        return false;
    }
    if rel.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.')) {
        return false;
    }
    // 和 scripts/hotpatch.sh 共用同一份清单；根目录图标按文件名精确匹配。
    #[derive(Deserialize)]
    struct AllowedPaths {
        files: HashSet<String>,
        asset_extensions: HashSet<String>,
    }
    static PATHS: OnceLock<AllowedPaths> = OnceLock::new();
    let paths = PATHS.get_or_init(|| {
        serde_json::from_str(include_str!("hotpatch-paths.json")).expect("invalid hotpatch-paths.json")
    });
    paths.files.contains(rel)
        || rel
            .strip_prefix("assets/")
            .filter(|name| !name.contains('/'))
            .and_then(|name| name.rsplit_once('.'))
            .is_some_and(|(_, ext)| paths.asset_extensions.contains(ext))
}

/// 从 `index.html` 中提取所有引用的 `/assets/<name>` 文件名，用于激活前完整性校验。
fn referenced_assets(html: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = html;
    while let Some(idx) = rest.find("/assets/") {
        rest = &rest[idx + "/assets/".len()..];
        let end = rest.find(|c: char| matches!(c, '"' | '\'' | '?' | '#' | ')' | '>' | ' ' | '\n' | '\r')).unwrap_or(rest.len());
        let name = &rest[..end];
        if !name.is_empty() && !name.contains('/') && !out.iter().any(|x| x == name) {
            out.push(name.to_string());
        }
        rest = &rest[end..];
    }
    out
}

/// 安全解压、校验并立即在内存中原子热切换新补丁（零重启！）。
/// `embedded_has` 用于检查未随补丁打包的静态资源是否已在内置 `Ui` 中存在（支持全量与增量小补丁）。
pub fn install_and_activate<F>(
    home: &Path,
    meta: InstalledPatchMeta,
    archive_bytes: &[u8],
    manual: bool,
    embedded_has: F,
) -> Result<Arc<ActivePatch>, String>
where
    F: Fn(&str) -> bool,
{
    if !is_valid_patch_id(&meta.id) {
        return Err("补丁 id 格式无效".into());
    }
    if !compatible_with_core(VERSION, &meta.min_core_version, meta.max_core_version.as_deref()) {
        return Err(format!("补丁 {} 不兼容当前核心版本 {}", meta.id, VERSION));
    }
    if archive_bytes.is_empty() || archive_bytes.len() as u64 > MAX_PATCH_ARCHIVE {
        return Err("补丁包大小超出限制".into());
    }

    let root = patches_root(home);
    std::fs::create_dir_all(&root).map_err(|e| format!("创建补丁目录失败: {e}"))?;
    let tmp = root.join(format!(".tmp-{}-{}", meta.id, crate::util::random_id(6)));
    let files_tmp = tmp.join(FILES_DIR);
    std::fs::create_dir_all(&files_tmp).map_err(|e| format!("创建临时目录失败: {e}"))?;

    let unpack_res = (|| -> Result<u32, String> {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive_bytes));
        let mut total = 0u64;
        let mut count = 0usize;
        for entry in tar.entries().map_err(|e| format!("解压补丁失败: {e}"))? {
            let mut entry = entry.map_err(|e| format!("补丁条目损坏: {e}"))?;
            let et = entry.header().entry_type();
            if et.is_dir() {
                continue;
            }
            if !et.is_file() {
                return Err("补丁包禁止包含符号链接或特殊文件".into());
            }
            let raw_path = entry.path().map_err(|e| format!("无效路径: {e}"))?.to_string_lossy().into_owned();
            let norm = raw_path.trim_start_matches("./");
            if !is_allowed_patch_path(norm) {
                return Err(format!("补丁包包含不允许的文件路径: {norm}"));
            }
            count += 1;
            if count > MAX_PATCH_FILES {
                return Err("补丁包文件数超限".into());
            }
            let mut buf = vec![];
            entry.by_ref().take(MAX_PATCH_UNPACKED - total + 1).read_to_end(&mut buf).map_err(|e| format!("读取文件失败: {e}"))?;
            total += buf.len() as u64;
            if total > MAX_PATCH_UNPACKED {
                return Err("补丁包解压体积超限".into());
            }
            let dest = files_tmp.join(norm);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&dest, &buf).map_err(|e| format!("写入 {norm} 失败: {e}"))?;
        }

        // 激活前强完整性校验：index.html 存在、有效 UTF-8、且引用的所有 /assets/* 都可命中（补丁或内置）
        let html = std::fs::read_to_string(files_tmp.join("index.html")).map_err(|_| "补丁缺少 index.html".to_string())?;
        if !html.contains("<script") && !html.contains("id=\"root\"") {
            return Err("补丁 index.html 结构不完整".into());
        }
        for asset in referenced_assets(&html) {
            let rel = format!("assets/{asset}");
            if !files_tmp.join(&rel).is_file() && !embedded_has(&rel) {
                return Err(format!("补丁缺少入口引用的静态资源: {rel}"));
            }
        }
        Ok(count as u32)
    })();

    let files_count = match unpack_res {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };

    let mut final_meta = meta;
    final_meta.files_count = files_count;
    let meta_json = serde_json::to_string_pretty(&final_meta).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::write(tmp.join(META_FILE), meta_json) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("写入补丁元数据失败: {e}"));
    }

    let dest = patch_dir(home, &final_meta.id);
    let old = root.join(format!(".replaced-{}-{}", final_meta.id, crate::util::random_id(4)));
    let had_old = std::fs::rename(&dest, &old).is_ok();
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        if had_old {
            let _ = std::fs::rename(&old, &dest);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("切换补丁目录失败: {e}"));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&old);
    }

    let mut st = read_state(home);
    if st.active.as_deref() != Some(final_meta.id.as_str()) {
        if let Some(prev) = st.active.take() {
            st.previous = Some(prev);
        }
    }
    st.active = Some(final_meta.id.clone());
    st.unacked_serves = 0;
    if manual {
        st.bad.retain(|b| b != &final_meta.id);
    }
    write_state(home, &st)?;

    let verified = st.verified.iter().any(|v| v == &final_meta.id);
    let ap = load_active_from_disk(home, &final_meta.id, verified).ok_or_else(|| "加载刚安装的补丁失败".to_string())?;
    set_active_mem(Some(ap.clone()));
    prune_incompatible_and_old(home, &st);
    tracing::info!(patch_id = %ap.meta.id, files = files_count, "小补丁热更新已在内存中原子生效（无需重启）");
    Ok(ap)
}

/// 前端健康挂载确认：标记该热补丁为已验证，解除自愈回退看门狗。
pub fn ack(home: &Path, id: &str) -> Result<bool, String> {
    if !is_valid_patch_id(id) {
        return Ok(false);
    }
    let mut st = read_state(home);
    if st.active.as_deref() != Some(id) {
        return Ok(false);
    }
    st.unacked_serves = 0;
    if !st.verified.iter().any(|v| v == id) {
        st.verified.push(id.to_string());
        if st.verified.len() > 20 {
            let skip = st.verified.len() - 20;
            st.verified.drain(..skip);
        }
    }
    write_state(home, &st)?;
    if let Some(ap) = load_active_from_disk(home, id, true) {
        set_active_mem(Some(ap));
    }
    Ok(true)
}

/// 前端上报热补丁启动失败（或看门狗超时）：自动回退到上一可用补丁或内置界面，并拉黑该坏补丁。
pub fn report_failure(home: &Path, id: &str, reason: &str) -> Result<Option<String>, String> {
    let mut st = read_state(home);
    if !st.bad.iter().any(|b| b == id) {
        st.bad.push(id.to_string());
        if st.bad.len() > 20 {
            let skip = st.bad.len() - 20;
            st.bad.drain(..skip);
        }
    }
    st.verified.retain(|v| v != id);
    if st.active.as_deref() != Some(id) {
        write_state(home, &st)?;
        return Ok(st.active);
    }
    let fallback = st
        .previous
        .take()
        .filter(|prev| prev != id && !st.bad.iter().any(|b| b == prev))
        .and_then(|prev| {
            let ver = st.verified.iter().any(|v| v == &prev);
            load_active_from_disk(home, &prev, ver).map(|ap| (prev, ap))
        });
    match fallback {
        Some((prev_id, ap)) => {
            st.active = Some(prev_id.clone());
            st.unacked_serves = 0;
            write_state(home, &st)?;
            set_active_mem(Some(ap));
            tracing::warn!(bad_patch = id, rollback_to = %prev_id, %reason, "热更新补丁自检异常，已自动回退到上一可用补丁");
            Ok(Some(prev_id))
        }
        None => {
            st.active = None;
            st.unacked_serves = 0;
            write_state(home, &st)?;
            set_active_mem(None);
            tracing::warn!(bad_patch = id, %reason, "热更新补丁自检异常，已自动恢复内置界面");
            Ok(None)
        }
    }
}

/// 手动秒级热回退（零重启）：`target` 为 `Some("builtin")` 恢复内置界面；为 `Some(id)` 切到指定已装补丁；
/// 为 `None` 时优先切回 `previous`，没有 `previous` 则恢复内置界面。
pub fn rollback(home: &Path, target: Option<&str>) -> Result<Option<String>, String> {
    let mut st = read_state(home);
    let desired = match target.map(str::trim).filter(|s| !s.is_empty()) {
        Some("builtin") => None,
        Some(id) => Some(id.to_string()),
        None => st.previous.clone(),
    };
    match desired {
        None => {
            if let Some(cur) = st.active.take() {
                st.previous = Some(cur);
            }
            st.unacked_serves = 0;
            write_state(home, &st)?;
            set_active_mem(None);
            tracing::info!("已秒级热回退到客户端内置界面（无需重启）");
            Ok(None)
        }
        Some(id) => {
            let ver = st.verified.iter().any(|v| v == &id);
            let ap = load_active_from_disk(home, &id, ver).ok_or_else(|| format!("找不到兼容的历史补丁 {id}"))?;
            if st.active.as_deref() != Some(id.as_str()) {
                st.previous = st.active.take();
            }
            st.active = Some(id.clone());
            st.unacked_serves = 0;
            write_state(home, &st)?;
            set_active_mem(Some(ap));
            tracing::info!(patch_id = %id, "已秒级热切换到指定补丁（无需重启）");
            Ok(Some(id))
        }
    }
}

pub fn is_bad(home: &Path, id: &str) -> bool {
    read_state(home).bad.iter().any(|b| b == id)
}

/// 为 `assets::ui` 提供 `index.html`（含看门狗自愈检查）。
pub fn serve_index_html() -> Option<Vec<u8>> {
    let ap = current()?;
    if ap.verified {
        return Some(ap.index_html.clone());
    }
    let home = home_lock().read().ok().and_then(|g| g.clone());
    if let Some(home) = home {
        let mut st = read_state(&home);
        if st.active.as_deref() == Some(ap.meta.id.as_str()) {
            st.unacked_serves = st.unacked_serves.saturating_add(1);
            if st.unacked_serves > MAX_UNACKED_SERVES {
                let _ = report_failure(&home, &ap.meta.id, "exceeded max unacked serves");
                return current().map(|next| next.index_html.clone());
            }
            let _ = write_state(&home, &st);
        }
    }
    Some(ap.index_html.clone())
}

/// 为 `assets::ui` 提供补丁内的静态文件（支持 `/assets/*`、`/favicon.svg` 等）。
/// 请求 `index.html` 时统一走 [`serve_index_html`]，确保始终注入 `<meta name="ll-patch">` 并触发启动看门狗。
pub fn serve_file(rel_path: &str) -> Option<Vec<u8>> {
    if rel_path == "index.html" {
        return serve_index_html();
    }
    let ap = current()?;
    if !is_allowed_patch_path(rel_path) {
        return None;
    }
    std::fs::read(ap.files_dir.join(rel_path)).ok()
}

/// 为 `assets::term_page` 提供热更新的 `term.html`（如有）。
pub fn serve_term_html() -> Option<Vec<u8>> {
    serve_file("term.html")
}

/// 为 `assets::term_js` / `assets::web_js` 提供热更新的注入脚本（如有）。
pub fn serve_inject_script(name: &str) -> Option<String> {
    let rel = format!("inject/{name}");
    let bytes = serve_file(&rel)?;
    String::from_utf8(bytes).ok()
}

/// 列出本地已安装且兼容当前核心版本的补丁。
pub fn list_installed(home: &Path) -> Vec<Value> {
    let st = read_state(home);
    let Ok(rd) = std::fs::read_dir(patches_root(home)) else { return vec![] };
    let mut items = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Some(meta) = read_meta(home, &name) else { continue };
        if !compatible_with_core(VERSION, &meta.min_core_version, meta.max_core_version.as_deref()) {
            continue;
        }
        items.push((
            meta.installed_at.clone(),
            json!({
                "id": meta.id,
                "active": st.active.as_deref() == Some(name.as_str()),
                "verified": st.verified.iter().any(|v| v == &name),
                "bad": st.bad.iter().any(|b| b == &name),
                "size_bytes": meta.size_bytes,
                "files_count": meta.files_count,
                "installed_at": meta.installed_at,
                "min_core_version": meta.min_core_version,
                "max_core_version": meta.max_core_version,
            }),
        ));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, v)| v).collect()
}

/// 给 `/api/status` 返回当前本地热补丁状态。
pub fn local_view(home: &Path) -> Value {
    let st = read_state(home);
    let active = current();
    json!({
        "active": active.as_ref().map(|p| p.meta.id.clone()),
        "verified": active.as_ref().is_some_and(|p| p.verified),
        "installed_at": active.as_ref().map(|p| p.meta.installed_at.clone()),
        "size_bytes": active.as_ref().map(|p| p.meta.size_bytes),
        "files_count": active.as_ref().map(|p| p.meta.files_count),
        "previous": st.previous,
        "installed": list_installed(home),
    })
}

/// 清理与当前核心版本不兼容的补丁、残留临时目录、以及超出保留数量的旧补丁。
fn prune_incompatible_and_old(home: &Path, st: &PatchState) {
    let root = patches_root(home);
    let Ok(rd) = std::fs::read_dir(&root) else { return };
    let mut keep: HashSet<String> = HashSet::new();
    if let Some(a) = &st.active {
        keep.insert(a.clone());
    }
    if let Some(p) = &st.previous {
        keep.insert(p.clone());
    }
    let mut candidates: Vec<(String, PathBuf, String)> = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if name.starts_with(".tmp-") || name.starts_with(".replaced-") {
            let _ = std::fs::remove_dir_all(&path);
            continue;
        }
        if name.starts_with('.') {
            continue;
        }
        let Some(meta) = read_meta(home, &name) else {
            let _ = std::fs::remove_dir_all(&path);
            continue;
        };
        if !compatible_with_core(VERSION, &meta.min_core_version, meta.max_core_version.as_deref()) {
            let _ = std::fs::remove_dir_all(&path);
            continue;
        }
        if !keep.contains(&name) {
            candidates.push((name, path, meta.installed_at));
        }
    }
    candidates.sort_by(|a, b| b.2.cmp(&a.2));
    for (_, path, _) in candidates.into_iter().skip(KEEP_HISTORY_PATCHES) {
        let _ = std::fs::remove_dir_all(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
        for (path, body) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, path, *body).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn compatibility_and_meta_injection() {
        assert!(compatible_with_core("1.107.0", "1.107.0", None));
        assert!(compatible_with_core("1.107.5", "1.107.0", None));
        assert!(!compatible_with_core("1.108.0", "1.107.0", None));
        assert!(!compatible_with_core("1.106.9", "1.107.0", None));
        assert!(compatible_with_core("1.108.0", "1.107.0", Some("1.108.5")));
        assert!(!compatible_with_core("1.108.6", "1.107.0", Some("1.108.5")));

        let injected = String::from_utf8(inject_patch_meta("<html><head><title>x</title></head></html>", "1.107.0-p1")).unwrap();
        assert!(injected.contains(r#"<meta name="ll-patch" content="1.107.0-p1">"#));
        assert_eq!(referenced_assets(r#"<script src="/assets/app-123.js"></script><link href="/assets/main-456.css">"#), vec!["app-123.js", "main-456.css"]);
    }

    // 用默认 Vite 输出结构做离线打包，不依赖 npm、GitHub 或真实发布环境。
    #[cfg(unix)]
    #[test]
    fn builder_and_installer_agree_on_patch_paths() {
        use std::fs::{create_dir_all, write};
        use std::process::Command;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for folder in ["scripts", "src", "static/assets"] {
            create_dir_all(dir.join(folder)).unwrap();
        }
        write(dir.join("scripts/hotpatch.sh"), include_str!("../scripts/hotpatch.sh")).unwrap();
        write(dir.join("src/hotpatch-paths.json"), include_str!("hotpatch-paths.json")).unwrap();
        write(dir.join("Cargo.toml"), r#"version = "1.107.0""#).unwrap();
        for file in ["index.html", "term.html", "apple-touch-icon.png", "favicon.svg", "favicon.ico", "assets/app.js"] {
            write(dir.join("static").join(file), file).unwrap();
        }
        write(dir.join("src/term-inject.js"), "test").unwrap();
        let build = || Command::new("bash")
            .current_dir(dir)
            .args(["scripts/hotpatch.sh", "build", "--skip-build", "--id", "1.107.0-p1", "--notes-zh", "测试"])
            .output().unwrap();
        let result = build();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let file = std::fs::File::open(dir.join("dist/patches/looklook-patch-1.107.0-p1.tar.gz")).unwrap();
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let mut names = HashSet::new();
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            let name = entry.path().unwrap().to_str().unwrap().to_owned();
            assert!(entry.header().entry_type().is_file() && is_allowed_patch_path(&name), "{name}");
            names.insert(name);
        }
        assert_eq!(names.len(), 7);
        assert!(names.contains("apple-touch-icon.png") && names.contains("inject/term-inject.js"));
        write(dir.join("static/other.png"), "extra").unwrap();
        assert!(!build().status.success());
    }

    #[test]
    fn install_ack_rollback_and_watchdog() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        init(home);
        assert!(active_id().is_none());

        let tar1 = make_tar(&[
            ("index.html", b"<!doctype html><html><head></head><body><div id=\"root\"></div><script src=\"/assets/v1.js\"></script></body></html>"),
            ("assets/v1.js", b"console.log(1)"),
            ("apple-touch-icon.png", b"icon"),
        ]);
        let meta1 = InstalledPatchMeta {
            id: format!("{VERSION}-p1"),
            min_core_version: VERSION.into(),
            max_core_version: None,
            sha256: "a".repeat(64),
            size_bytes: tar1.len() as u64,
            files_count: 0,
            installed_at: "2026-12-13T19:00:00Z".into(),
            notes: "patch 1".into(),
        };
        let ap1 = install_and_activate(home, meta1, &tar1, true, |_| false).unwrap();
        assert_eq!(ap1.meta.id, format!("{VERSION}-p1"));
        assert_eq!(active_id().as_deref(), Some(format!("{VERSION}-p1").as_str()));
        assert_eq!(serve_file("assets/v1.js").as_deref(), Some(&b"console.log(1)"[..]));
        assert_eq!(serve_file("apple-touch-icon.png").as_deref(), Some(&b"icon"[..]));
        let patched_index = String::from_utf8(serve_file("index.html").unwrap()).unwrap();
        assert!(patched_index.contains(&format!(r#"<meta name="ll-patch" content="{VERSION}-p1">"#)));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let resp = rt.block_on(crate::gateway::assets::ui("/index.html".parse().unwrap()));
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert_eq!(resp.headers().get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("text/html; charset=utf-8"));
        let body = rt.block_on(axum::body::to_bytes(resp.into_body(), 1024 * 64)).unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_str.contains(&format!(r#"<meta name="ll-patch" content="{VERSION}-p1">"#)));
        let raw_resp = rt.block_on(crate::gateway::assets::ui("/index.html?no_patch=1".parse().unwrap()));
        let raw_body = rt.block_on(axum::body::to_bytes(raw_resp.into_body(), 1024 * 64)).unwrap();
        assert!(!String::from_utf8_lossy(&raw_body).contains(r#"name="ll-patch""#));
        assert!(!is_allowed_patch_path("other.png"));
        assert!(ack(home, &format!("{VERSION}-p1")).unwrap());
        assert!(current().unwrap().verified);

        // Install broken patch 2 (missing referenced asset should be rejected BEFORE activation!)
        let tar_broken = make_tar(&[("index.html", b"<html><script src=\"/assets/missing.js\"></script></html>")]);
        let meta_broken = InstalledPatchMeta {
            id: format!("{VERSION}-p2"),
            min_core_version: VERSION.into(),
            max_core_version: None,
            sha256: "b".repeat(64),
            size_bytes: tar_broken.len() as u64,
            files_count: 0,
            installed_at: "2026-12-13T19:01:00Z".into(),
            notes: "broken".into(),
        };
        assert!(install_and_activate(home, meta_broken, &tar_broken, true, |_| false).is_err());
        // Patch 1 stays active!
        assert_eq!(active_id().as_deref(), Some(format!("{VERSION}-p1").as_str()));

        // Install patch 2 then simulate crash -> auto rollback to patch 1!
        let tar2 = make_tar(&[
            ("index.html", b"<!doctype html><html><head></head><body><div id=\"root\"></div><script src=\"/assets/v2.js\"></script></body></html>"),
            ("assets/v2.js", b"console.log(2)"),
        ]);
        let meta2 = InstalledPatchMeta {
            id: format!("{VERSION}-p2"),
            min_core_version: VERSION.into(),
            max_core_version: None,
            sha256: "c".repeat(64),
            size_bytes: tar2.len() as u64,
            files_count: 0,
            installed_at: "2026-12-13T19:02:00Z".into(),
            notes: "patch 2".into(),
        };
        install_and_activate(home, meta2, &tar2, true, |_| false).unwrap();
        assert_eq!(active_id().as_deref(), Some(format!("{VERSION}-p2").as_str()));

        let rolled = report_failure(home, &format!("{VERSION}-p2"), "boot crash").unwrap();
        assert_eq!(rolled.as_deref(), Some(format!("{VERSION}-p1").as_str()));
        assert_eq!(active_id().as_deref(), Some(format!("{VERSION}-p1").as_str()));
        assert!(is_bad(home, &format!("{VERSION}-p2")));

        // Manual rollback to built-in UI
        assert_eq!(rollback(home, Some("builtin")).unwrap(), None);
        assert!(active_id().is_none());
    }
}

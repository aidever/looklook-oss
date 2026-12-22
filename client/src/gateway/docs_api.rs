//! 文档空间 HTTP 接口（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §5）：
//!
//! - `/api/docs/tree`、`/api/docs/file`（GET/PUT）、`/api/docs/mode`
//! - `/api/docs/history`、`/api/docs/diff`、`/api/docs/rollback`
//! - `/api/docs/share`、`/api/docs/shares`、`/api/docs/share/{token}`
//! - `/api/docs/context`（同步右侧 AI 会话正在查看哪篇文档）
//! - `/api/docs/import`（拖入 Word/PDF/PPT/截图，提取文字或落盘附件交给 AI 整理）
//! - 公开只读分享：`GET /api/docs/public/{token}`（JSON）+ `GET /s/doc/{token}`（网页），免登录、免访问码

use std::io::Read;
use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use super::App;
use crate::docs_git;
use crate::error::LocalError;
use crate::members::{self, Caller, Perm, Role};

type R<T> = Result<T, LocalError>;

/// 公开只读分享路径前缀（`member_gate` 与 `local_guard` 放行）
pub const PUBLIC_PAGE_PREFIX: &str = "/s/doc/";
pub const PUBLIC_API_PREFIX: &str = "/api/docs/public/";

/// 导入文件大小上限（32 MiB，够常见 Word / PDF / PPT / 截图）
const IMPORT_MAX_BYTES: usize = 32 * 1024 * 1024;
/// 提取出来的文本最多返回给前端/AI 这么多字符，防止超长文档撑爆上下文
const IMPORT_TEXT_MAX: usize = 48_000;

/// 挂在 `/api` 下的文档接口
pub fn routes() -> Router<App> {
    Router::new()
        .route("/docs/tree", get(tree))
        .route("/docs/file", get(read_file).put(write_file))
        .route("/docs/mode", post(set_mode))
        .route("/docs/history", get(history))
        .route("/docs/diff", get(diff))
        .route("/docs/rollback", post(rollback))
        .route("/docs/share", post(create_share))
        .route("/docs/shares", get(list_shares))
        .route("/docs/share/{token}", delete(revoke_share))
        .route("/docs/context", post(set_context))
        .route("/docs/import", post(import_file).layer(DefaultBodyLimit::max(IMPORT_MAX_BYTES)))
        .route("/docs/public/{token}", get(public_json))
}

/// 挂在根路由上的公开分享页 `/s/doc/{token}`
pub fn public_routes() -> Router<App> {
    Router::new().route("/s/doc/{token}", get(public_page))
}

fn canon_dir(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// 检查路径是否属于当前团队已知项目（用于限制 Viewer 不能用 `/api/docs/*` 读取宿主机任意目录）
fn is_known_project(app: &App, canon: &Path) -> bool {
    let matches_dir = |raw: &str| {
        let t = raw.trim();
        !t.is_empty() && canon_dir(Path::new(t)) == canon
    };
    if app.members.projects().iter().any(|p| matches_dir(&p.project)) {
        return true;
    }
    if let Ok(Some(v)) = app.store.get::<Value>("projects") {
        if let Some(items) = v.get("items").and_then(Value::as_array) {
            if items.iter().filter_map(|x| x.get("workdir").and_then(Value::as_str)).any(&matches_dir) {
                return true;
            }
        }
    }
    if let Ok(rows) = app.store.instances() {
        if rows.iter().any(|r| !app.instances.is_private(&r.id) && matches_dir(&r.workdir)) {
            return true;
        }
    }
    if app.tasks.list(&crate::tasks::TaskFilter::default()).unwrap_or_default().iter().any(|t| matches_dir(&t.project)) {
        return true;
    }
    false
}

fn require_doc_project(app: &App, caller: &Caller, p: &str) -> R<PathBuf> {
    let t = p.trim();
    if t.is_empty() {
        return Err(LocalError::invalid("project", "required"));
    }
    let path = PathBuf::from(t);
    if !path.is_absolute() {
        return Err(LocalError::invalid("project", "absolute"));
    }
    if !path.is_dir() {
        return Err(LocalError::not_found().with("path", t));
    }
    let canon = canon_dir(&path);
    // 禁止通过文档接口访问看看自身数据目录（内含数据库、密钥与令牌）
    let home_canon = canon_dir(&app.paths.home);
    if canon == home_canon || canon.starts_with(&home_canon) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "project_docs"));
    }
    // 协作者（Viewer）只允许访问团队已知项目目录，不能遍历宿主机任意目录
    if caller.role() < Role::Member && !is_known_project(app, &canon) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "project_docs"));
    }
    Ok(canon)
}

// ---------------- 目录树与读写 ----------------

#[derive(Deserialize)]
struct TreeQuery {
    project: String,
}

async fn tree(State(app): State<App>, caller: Caller, Query(q): Query<TreeQuery>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &q.project)?;
    let proj_s = members::project_key(&q.project);
    let team = app.members.project(&proj_s);
    let can_edit = members::can(&app, &caller, Perm::EditDocs(&proj_s));
    let can_rollback = caller.role() >= Role::Member;
    let store = app.store.clone();
    let proj_bg = proj.clone();
    let (doc_mode, items) = tokio::task::spawn_blocking(move || -> R<_> {
        let mode = docs_git::is_doc_mode(&store, &proj_bg);
        let list = docs_git::list_doc_tree(&proj_bg)?;
        Ok((mode, list))
    })
    .await
    .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;

    Ok(Json(json!({
        "project": proj_s,
        "doc_mode": doc_mode,
        "viewer_can_edit": team.viewer_can_edit,
        "can_edit": can_edit,
        "can_rollback": can_rollback,
        "items": items,
    })))
}

#[derive(Deserialize)]
struct FileQuery {
    project: String,
    path: String,
}

async fn read_file(State(app): State<App>, caller: Caller, Query(q): Query<FileQuery>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &q.project)?;
    let store = app.store.clone();
    let rel = q.path.clone();
    let res = tokio::task::spawn_blocking(move || -> R<Value> {
        let (full, clean_rel) = docs_git::resolve_doc_file(&proj, &rel)?;
        let bytes = docs_git::read_doc_bytes(&full, &clean_rel)?;
        let content = String::from_utf8_lossy(&bytes).into_owned();
        let mtime_ms = std::fs::metadata(&full).map(|m| crate::textfile::mtime_ms(&m)).unwrap_or(0);
        let doc_mode = docs_git::is_doc_mode(&store, &proj);
        let mut last = docs_git::get_last_edit(&store, &proj, &clean_rel);
        if last.is_none() {
            if let Ok(hist) = docs_git::doc_history(&proj, &clean_rel, 1) {
                if let Some(h) = hist.into_iter().next() {
                    last = Some(docs_git::LastEditInfo {
                        commit: h.commit,
                        short: h.short,
                        member_id: h.member_id,
                        author_name: h.author_name,
                        engine: h.engine,
                        prompt: h.prompt,
                        timestamp_ms: h.timestamp_ms,
                        changed_blocks: h.changed_blocks,
                        changed_paragraphs: vec![],
                    });
                }
            }
        }
        let changed_paragraphs = last.as_ref().map(|l| l.changed_paragraphs.clone()).unwrap_or_default();
        Ok(json!({
            "path": clean_rel,
            "content": content,
            "mtime_ms": mtime_ms,
            "doc_mode": doc_mode,
            "last_edit": last,
            "changed_paragraphs": changed_paragraphs,
        }))
    })
    .await
    .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    Ok(Json(res))
}

#[derive(Deserialize)]
struct WriteFileReq {
    project: String,
    path: String,
    content: String,
}

async fn write_file(State(app): State<App>, caller: Caller, Json(req): Json<WriteFileReq>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &req.project)?;
    let proj_s = members::project_key(&req.project);
    members::require(&app, &caller, Perm::EditDocs(&proj_s))?;
    if req.content.len() as u64 > crate::textfile::EDIT_MAX {
        return Err(LocalError::invalid("content", "too_large"));
    }
    let store = app.store.clone();
    let res = tokio::task::spawn_blocking(move || docs_git::write_doc_file(&store, &proj, &req.path, &req.content, &caller))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    let changed_paragraphs = res.last_edit.as_ref().map(|l| l.changed_paragraphs.clone()).unwrap_or_default();
    Ok(Json(json!({
        "ok": true,
        "path": res.path,
        "mtime_ms": res.mtime_ms,
        "commit": res.commit,
        "last_edit": res.last_edit,
        "changed_paragraphs": changed_paragraphs,
    })))
}

#[derive(Deserialize)]
struct ModeReq {
    project: String,
    doc_mode: bool,
}

async fn set_mode(State(app): State<App>, caller: Caller, Json(req): Json<ModeReq>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &req.project)?;
    let proj_s = members::project_key(&req.project);
    members::require(&app, &caller, Perm::EditDocs(&proj_s))?;
    docs_git::set_doc_mode(&app.store, &proj, req.doc_mode)?;
    Ok(Json(json!({ "ok": true, "project": proj_s, "doc_mode": req.doc_mode })))
}

// ---------------- 版本历史、对比与回退 ----------------

#[derive(Deserialize)]
struct HistoryQuery {
    project: String,
    path: String,
    #[serde(default = "default_history_limit")]
    limit: usize,
}

fn default_history_limit() -> usize {
    30
}

async fn history(State(app): State<App>, caller: Caller, Query(q): Query<HistoryQuery>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &q.project)?;
    let items = tokio::task::spawn_blocking(move || docs_git::doc_history(&proj, &q.path, q.limit))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
struct DiffQuery {
    project: String,
    path: String,
    commit: String,
}

async fn diff(State(app): State<App>, caller: Caller, Query(q): Query<DiffQuery>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &q.project)?;
    let d = tokio::task::spawn_blocking(move || docs_git::doc_diff(&proj, &q.path, &q.commit))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    Ok(Json(serde_json::to_value(d).unwrap_or_default()))
}

#[derive(Deserialize)]
struct RollbackReq {
    project: String,
    path: String,
    commit: String,
}

async fn rollback(State(app): State<App>, caller: Caller, Json(req): Json<RollbackReq>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &req.project)?;
    let proj_s = members::project_key(&req.project);
    members::require(&app, &caller, Perm::EditDocs(&proj_s))?;
    // §4：管理员与成员（研发）可以回滚，协作者不能回滚
    if caller.role() < Role::Member {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "rollback_docs"));
    }
    let store = app.store.clone();
    let (entry, content, mtime_ms) = tokio::task::spawn_blocking(move || docs_git::doc_rollback(&store, &proj, &req.path, &req.commit, &caller))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    Ok(Json(json!({
        "ok": true,
        "entry": entry,
        "content": content,
        "mtime_ms": mtime_ms,
    })))
}

// ---------------- 实时只读分享 ----------------

#[derive(Deserialize)]
struct ShareCreateReq {
    project: String,
    path: String,
    #[serde(default)]
    title: Option<String>,
}

async fn create_share(State(app): State<App>, caller: Caller, Json(req): Json<ShareCreateReq>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &req.project)?;
    let proj_s = members::project_key(&req.project);
    members::require(&app, &caller, Perm::EditDocs(&proj_s))?;
    let share = docs_git::create_share(&app.store, &proj, &req.path, req.title.as_deref(), caller.id())?;
    let path = format!("{PUBLIC_PAGE_PREFIX}{}", share.token);
    Ok(Json(json!({ "share": share, "path": path })))
}

#[derive(Deserialize)]
struct SharesQuery {
    project: String,
    #[serde(default)]
    path: Option<String>,
}

async fn list_shares(State(app): State<App>, caller: Caller, Query(q): Query<SharesQuery>) -> R<Json<Value>> {
    let proj = require_doc_project(&app, &caller, &q.project)?;
    let items = docs_git::list_shares(&app.store, &proj, q.path.as_deref())?;
    Ok(Json(json!({ "items": items })))
}

async fn revoke_share(State(app): State<App>, caller: Caller, AxPath(token): AxPath<String>) -> R<StatusCode> {
    let share = docs_git::get_share(&app.store, &token)?.ok_or_else(LocalError::not_found)?;
    members::require(&app, &caller, Perm::EditDocs(&share.project))?;
    docs_git::revoke_share(&app.store, &token)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 公开只读 JSON（免登录）：每次直接读盘，改源文件立刻生效
async fn public_json(State(app): State<App>, AxPath(token): AxPath<String>) -> R<Json<Value>> {
    let store = app.store.clone();
    let doc = tokio::task::spawn_blocking(move || docs_git::read_shared_doc(&store, &token))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    Ok(Json(serde_json::to_value(doc).unwrap_or_default()))
}

/// 公开只读网页（免登录）：存在则交 SPA 渲染 Markdown + Mermaid；前端未构建时返回简洁只读 HTML 兜底
async fn public_page(State(app): State<App>, AxPath(token): AxPath<String>) -> Response {
    let store = app.store.clone();
    let doc = match tokio::task::spawn_blocking(move || docs_git::read_shared_doc(&store, &token)).await {
        Ok(Ok(d)) => d,
        _ => return (StatusCode::NOT_FOUND, "文档分享链接不存在或已撤销 / Share link not found or revoked").into_response(),
    };
    let spa = super::assets::ui(Uri::from_static("/")).await;
    if spa.status().is_success() {
        return spa;
    }
    let html = format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title><style>body{{font:15px/1.7 system-ui,-apple-system,sans-serif;max-width:840px;margin:32px auto;padding:0 20px;color:#1f2329}}\
         pre{{white-space:pre-wrap;word-break:break-word;background:#f6f8fa;padding:16px;border-radius:10px}}.meta{{color:#6b7280;font-size:13px;margin-bottom:16px}}</style>\
         </head><body><h1>{}</h1><div class=\"meta\">{} · 只读分享</div><pre>{}</pre></body></html>",
        esc_html(&doc.title),
        esc_html(&doc.title),
        esc_html(&doc.rel_path),
        esc_html(&doc.content),
    );
    let mut r = (StatusCode::OK, html).into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'"));
    r
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

// ---------------- 当前查看文档上下文 ----------------

#[derive(Deserialize)]
struct ContextReq {
    instance_id: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    project: Option<String>,
}

async fn set_context(State(app): State<App>, caller: Caller, Json(req): Json<ContextReq>) -> R<Json<Value>> {
    members::require(&app, &caller, Perm::WriteSession(&req.instance_id))?;
    let readonly = if let Some(proj) = req.project.as_deref().filter(|s| !s.trim().is_empty()) {
        !members::can(&app, &caller, Perm::EditDocs(&members::project_key(proj)))
    } else {
        false
    };
    app.chat.set_active_doc(&req.instance_id, req.path.clone(), readonly);
    Ok(Json(json!({ "ok": true, "path": req.path, "readonly": readonly })))
}

// ---------------- 拖入 Office / PDF / 截图导入 ----------------

#[derive(Deserialize)]
struct ImportJsonReq {
    project: String,
    /// 项目内已有文件路径（可选）
    #[serde(default)]
    path: Option<String>,
    /// 上传文件名
    #[serde(default)]
    name: Option<String>,
    /// base64 内容（和 `path` 二选一）
    #[serde(default)]
    data_base64: Option<String>,
    /// 若提供了会话 id，图片优先存到该会话附件目录，方便直接作为多模态图片发给 AI
    #[serde(default)]
    instance_id: Option<String>,
}

struct ImportInput {
    project: String,
    name: String,
    bytes: Vec<u8>,
    instance_id: Option<String>,
    existing_path: Option<PathBuf>,
}

async fn read_import_file_capped(full: &Path) -> R<Vec<u8>> {
    use tokio::io::AsyncReadExt as _;
    let f = tokio::fs::File::open(full).await.map_err(|_| LocalError::not_found())?;
    let meta = f.metadata().await.map_err(|_| LocalError::not_found())?;
    if !meta.is_file() {
        return Err(LocalError::invalid("path", "not_file"));
    }
    let max = IMPORT_MAX_BYTES as u64;
    if meta.len() > max {
        return Err(LocalError::invalid("path", "too_large"));
    }
    let mut bytes = Vec::with_capacity(meta.len().min(64 * 1024) as usize);
    f.take(max + 1).read_to_end(&mut bytes).await.map_err(|_| LocalError::not_found())?;
    if bytes.len() as u64 > max {
        return Err(LocalError::invalid("path", "too_large"));
    }
    Ok(bytes)
}

async fn import_file(State(app): State<App>, caller: Caller, headers: HeaderMap, body: Bytes) -> R<Json<Value>> {
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let (proj, input) = if ct.to_ascii_lowercase().starts_with("multipart/form-data") {
        let input = parse_multipart_import(ct, &body)?;
        let proj = require_doc_project(&app, &caller, &input.project)?;
        let proj_s = members::project_key(&input.project);
        members::require(&app, &caller, Perm::EditDocs(&proj_s))?;
        (proj, input)
    } else {
        let req: ImportJsonReq = serde_json::from_slice(&body).map_err(|_| LocalError::invalid("body", "json"))?;
        let proj = require_doc_project(&app, &caller, &req.project)?;
        let proj_s = members::project_key(&req.project);
        members::require(&app, &caller, Perm::EditDocs(&proj_s))?;
        let input = if let Some(p) = req.path.as_deref().filter(|s| !s.trim().is_empty()) {
            let src = PathBuf::from(p);
            let full = if src.is_absolute() {
                let canon_proj = proj.canonicalize().unwrap_or(proj.clone());
                let canon_src = src.canonicalize().map_err(|_| LocalError::not_found())?;
                if !canon_src.starts_with(&canon_proj) {
                    return Err(LocalError::invalid("path", "outside_project"));
                }
                canon_src
            } else {
                docs_git::resolve_doc_path(&proj, p)?.0
            };
            let bytes = read_import_file_capped(&full).await?;
            let name = req.name.unwrap_or_else(|| full.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into()));
            ImportInput { project: req.project, name, bytes, instance_id: req.instance_id, existing_path: Some(full) }
        } else {
            let b64 = req.data_base64.ok_or_else(|| LocalError::invalid("data_base64", "required"))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| LocalError::invalid("data_base64", "invalid"))?;
            let name = req.name.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "upload.bin".into());
            ImportInput { project: req.project, name, bytes, instance_id: req.instance_id, existing_path: None }
        };
        (proj, input)
    };

    let home = app.paths.home.clone();
    let attach_dir = match input.instance_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            if !crate::transfer::plain_segment(id) {
                return Err(LocalError::invalid("instance_id", "segment"));
            }
            members::require(&app, &caller, Perm::WriteSession(id))?;
            if app.store.instance(id)?.is_none() {
                return Err(LocalError::not_found());
            }
            Some(app.paths.attach_dir(id))
        }
        None => None,
    };
    let office_st = crate::office::status(&home);
    let office_x2t_ready = office_st["ready"].as_bool().unwrap_or(false);

    let res = tokio::task::spawn_blocking(move || process_import(&proj, &input.name, &input.bytes, attach_dir.as_deref(), input.existing_path.as_deref(), office_x2t_ready))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;

    // 如果是旧版 doc/ppt 且 x2t 还没下载，后台触发下载方便后续转换
    if matches!(res["kind"].as_str(), Some("office_legacy")) && !office_x2t_ready {
        let _ = crate::office::start(&home, app.account.platform());
    }
    Ok(Json(res))
}

fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("upload");
    let clean: String = base
        .chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .take(120)
        .collect();
    if clean.trim().is_empty() || clean == "." || clean == ".." {
        "upload".to_string()
    } else {
        clean
    }
}

fn process_import(project: &Path, raw_name: &str, bytes: &[u8], attach_dir: Option<&Path>, existing_path: Option<&Path>, office_x2t_ready: bool) -> R<Value> {
    let name = sanitize_filename(raw_name);
    let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp");

    let saved_path = if let Some(ex) = existing_path {
        ex.to_path_buf()
    } else {
        let stamp = crate::util::system_ms();
        let target_dir = if is_image {
            attach_dir.map(Path::to_path_buf).unwrap_or_else(|| project.join(".looklook-imports"))
        } else {
            project.join(".looklook-imports")
        };
        std::fs::create_dir_all(&target_dir)?;
        let p = target_dir.join(format!("{stamp}-{name}"));
        std::fs::write(&p, bytes)?;
        p
    };
    let rel_path = saved_path.strip_prefix(project).ok().map(|p| p.to_string_lossy().replace('\\', "/"));

    let (kind, extracted) = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => ("image", None),
        "docx" => ("word", extract_ooxml_text(bytes, &["word/document.xml"])),
        "pptx" => ("ppt", extract_pptx_text(bytes)),
        "xlsx" => ("excel", extract_ooxml_text(bytes, &["xl/sharedStrings.xml"])),
        "doc" | "ppt" | "xls" => ("office_legacy", None),
        "pdf" => ("pdf", extract_pdf_text(&saved_path)),
        "md" | "markdown" | "txt" | "csv" | "json" | "yaml" | "yml" => {
            let txt = crate::textfile::detect(bytes, true)
                .map(|d| d.encoding.decode_without_bom_handling(bytes).0.into_owned())
                .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned());
            ("text", Some(txt))
        }
        _ => ("file", None),
    };

    let mut truncated = false;
    let text = extracted.map(|t| {
        if t.chars().count() > IMPORT_TEXT_MAX {
            truncated = true;
            t.chars().take(IMPORT_TEXT_MAX).collect::<String>()
        } else {
            t
        }
    });

    let stem = Path::new(&name).file_stem().and_then(|s| s.to_str()).unwrap_or("imported");
    let suggested_md = format!("{stem}.md");
    let prompt_suggestion = if is_image {
        format!("请阅读这张图片 `{name}`，把其中的关键内容整理成清晰结构化的文档，保存到 `{suggested_md}`。")
    } else if let Some(ref txt) = text {
        if !txt.trim().is_empty() {
            format!(
                "我拖入了文件 `{name}`（已保存到 `{}`），以下是提取的内容，请整理成结构清晰的 Markdown 文档并保存到 `{suggested_md}`：\n\n```\n{}\n```",
                saved_path.display(),
                txt.trim()
            )
        } else {
            format!("我拖入了文件 `{name}`（路径：`{}`），请读取并整理成结构清晰的 Markdown 文档保存到 `{suggested_md}`。", saved_path.display())
        }
    } else {
        format!("我拖入了文件 `{name}`（路径：`{}`），请读取并整理成结构清晰的 Markdown 文档保存到 `{suggested_md}`。", saved_path.display())
    };

    Ok(json!({
        "kind": kind,
        "name": name,
        "saved_path": saved_path.display().to_string(),
        "rel_path": rel_path,
        "text": text,
        "truncated": truncated,
        "is_image": is_image,
        "office_x2t_ready": office_x2t_ready,
        "prompt_suggestion": prompt_suggestion,
    }))
}

/// 从 docx/xlsx 的 XML 条目中抽取纯文本（零额外依赖）
fn extract_ooxml_text(bytes: &[u8], entries: &[&str]) -> Option<String> {
    let mut ar = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let mut out = String::new();
    for entry_name in entries {
        if let Ok(f) = ar.by_name(entry_name) {
            let mut xml = String::new();
            if f.take(8 * 1024 * 1024).read_to_string(&mut xml).is_ok() {
                let txt = strip_xml_to_paragraphs(&xml);
                if !txt.is_empty() {
                    if !out.is_empty() {
                        out.push_str("\n\n");
                    }
                    out.push_str(&txt);
                }
            }
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

/// 从 pptx 的 `ppt/slides/slide*.xml` 按页序号抽取纯文本
fn extract_pptx_text(bytes: &[u8]) -> Option<String> {
    let mut ar = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let mut slides: Vec<(usize, String)> = Vec::new();
    for i in 0..ar.len() {
        let Ok(f) = ar.by_index(i) else { continue };
        let n = f.name().to_string();
        if let Some(rest) = n.strip_prefix("ppt/slides/slide").and_then(|s| s.strip_suffix(".xml")) {
            if let Ok(num) = rest.parse::<usize>() {
                slides.push((num, n));
            }
        }
    }
    slides.sort_by_key(|(num, _)| *num);
    let mut out = String::new();
    for (num, name) in slides {
        if let Ok(f) = ar.by_name(&name) {
            let mut xml = String::new();
            if f.take(4 * 1024 * 1024).read_to_string(&mut xml).is_ok() {
                let txt = strip_xml_to_paragraphs(&xml);
                if !txt.trim().is_empty() {
                    out.push_str(&format!("## Slide {num}\n\n{}\n\n", txt.trim()));
                }
            }
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

fn strip_xml_to_paragraphs(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() / 3);
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in xml.chars() {
        match ch {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' => {
                in_tag = false;
                let t = tag.trim();
                if t == "/w:p" || t == "/a:p" || t == "/si" || t.starts_with("w:br") || t.starts_with("a:br") {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                } else if t == "/w:tc" {
                    out.push('\t');
                }
            }
            _ if in_tag => {
                if tag.len() < 32 {
                    tag.push(ch);
                }
            }
            _ => out.push(ch),
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 若系统装有 `pdftotext`，顺手抽一份纯文本；没有也没关系，AI 会直接读落盘的 PDF 文件
fn extract_pdf_text(path: &Path) -> Option<String> {
    let bin = crate::shells::which("pdftotext")?;
    let out = std::process::Command::new(bin).arg(path).arg("-").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// 解析简单的 `multipart/form-data`（支持 `project`、`instance_id`、`file` 字段，免加 axum multipart 依赖）
fn parse_multipart_import(content_type: &str, body: &[u8]) -> R<ImportInput> {
    let boundary = content_type
        .split(';')
        .find_map(|part| {
            let p = part.trim();
            p.strip_prefix("boundary=").map(|b| b.trim_matches('"').to_string())
        })
        .filter(|b| !b.is_empty())
        .ok_or_else(|| LocalError::invalid("content_type", "boundary"))?;

    let delim = format!("--{boundary}").into_bytes();
    let mut project = String::new();
    let mut instance_id: Option<String> = None;
    let mut file_name = String::new();
    let mut file_bytes: Option<Vec<u8>> = None;

    let mut pos = 0usize;
    while let Some(found) = find_bytes(&body[pos..], &delim) {
        pos += found + delim.len();
        if body.get(pos..pos + 2) == Some(b"--") {
            break;
        }
        if body.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        } else if body.get(pos..pos + 1) == Some(b"\n") {
            pos += 1;
        }
        let Some(next) = find_bytes(&body[pos..], &delim) else { break };
        let mut part = &body[pos..pos + next];
        if part.ends_with(b"\r\n") {
            part = &part[..part.len() - 2];
        } else if part.ends_with(b"\n") {
            part = &part[..part.len() - 1];
        }
        let (hdr_end, sep_len) = match find_bytes(part, b"\r\n\r\n") {
            Some(i) => (i, 4),
            None => match find_bytes(part, b"\n\n") {
                Some(i) => (i, 2),
                None => continue,
            },
        };
        let hdrs = String::from_utf8_lossy(&part[..hdr_end]);
        let content = &part[hdr_end + sep_len..];
        let mut field_name = String::new();
        let mut fname = None;
        for line in hdrs.lines() {
            if let Some(rest) = line.strip_prefix("Content-Disposition:").or_else(|| line.strip_prefix("content-disposition:")) {
                for seg in rest.split(';') {
                    let s = seg.trim();
                    if let Some(v) = s.strip_prefix("name=") {
                        field_name = v.trim_matches('"').to_string();
                    } else if let Some(v) = s.strip_prefix("filename=") {
                        fname = Some(v.trim_matches('"').to_string());
                    }
                }
            }
        }
        match field_name.as_str() {
            "project" => project = String::from_utf8_lossy(content).trim().to_string(),
            "instance_id" => {
                let s = String::from_utf8_lossy(content).trim().to_string();
                if !s.is_empty() {
                    instance_id = Some(s);
                }
            }
            "file" => {
                file_name = fname.unwrap_or_else(|| "upload.bin".into());
                file_bytes = Some(content.to_vec());
            }
            _ => {}
        }
    }

    let bytes = file_bytes.ok_or_else(|| LocalError::invalid("file", "required"))?;
    if project.is_empty() {
        return Err(LocalError::invalid("project", "required"));
    }
    Ok(ImportInput { project, name: file_name, bytes, instance_id, existing_path: None })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::io::Write;
    use tower::ServiceExt;

    use crate::gateway::{access::Peer, Access, CLIENT_HEADER};

    fn test_app(home: &Path) -> App {
        let key = ed25519_dalek::SigningKey::from_bytes(&[19u8; 32]);
        crate::ssh_transfer::e2e::app(home, "http://127.0.0.1:9", "docdev", key)
    }

    async fn call(app: &App, method: &str, uri: &str, body: Option<String>, cookie: Option<&str>, peer: Peer) -> (StatusCode, String) {
        let mut b = Request::builder().method(method).uri(uri);
        if body.is_some() {
            b = b.header("content-type", "application/json");
        }
        if method != "GET" && method != "HEAD" {
            b = b.header(CLIENT_HEADER, "1");
        }
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        let mut req = b.body(Body::from(body.unwrap_or_default())).unwrap();
        req.extensions_mut().insert(Access::Local);
        req.extensions_mut().insert(peer);
        let resp = crate::gateway::router(app.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn cookie_for(app: &App, member_id: &str) -> String {
        let val = app.members.issue_cookie(member_id, &app.access().cookie_value());
        format!("{}={val}", members::COOKIE)
    }

    fn make_docx(text: &str) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        let xml = format!("<w:document><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>");
        w.write_all(xml.as_bytes()).unwrap();
        w.finish().unwrap().into_inner()
    }

    #[tokio::test]
    async fn docs_api_tree_edit_history_rollback_and_role_permissions() {
        if crate::shells::which("git").is_none() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let app = test_app(home.path());
        let proj = tempfile::tempdir().unwrap();
        let root = proj.path().canonicalize().unwrap();
        let root_s = root.display().to_string();
        std::fs::write(root.join("prd.md"), "# 方案\n\n第一版内容\n").unwrap();

        // 加一个协作者（Viewer）和一个成员（Member），并把项目登记进团队项目列表
        app.store.set("projects", &json!({ "items": [{ "workdir": root_s }] })).unwrap();
        let inv_v = app.members.create_invite(Role::Viewer, members::OWNER, members::INVITE_TTL_MS).unwrap();
        app.members.use_invite(&inv_v.token, "ou_viewer", "产品小王", "").unwrap();
        let inv_m = app.members.create_invite(Role::Member, members::OWNER, members::INVITE_TTL_MS).unwrap();
        app.members.use_invite(&inv_m.token, "ou_member", "研发小李", "").unwrap();

        let ck_viewer = cookie_for(&app, "ou_viewer");
        let ck_member = cookie_for(&app, "ou_member");

        // 1. 协作者可以读 tree 和 file
        let enc_proj = crate::feishu::auth::enc(&root_s);
        let (st, body) = call(&app, "GET", &format!("/api/docs/tree?project={enc_proj}"), None, Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["doc_mode"], true);
        assert_eq!(v["can_edit"], false);
        assert_eq!(v["can_rollback"], false);

        // 2. 协作者默认不能手改（403）
        let edit_body = json!({ "project": root_s, "path": "prd.md", "content": "# 方案\n\n小王改的\n" }).to_string();
        let (st, _) = call(&app, "PUT", "/api/docs/file", Some(edit_body.clone()), Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // 3. 成员可以手改并自动提交（作者 = 研发小李）
        let member_edit = json!({ "project": root_s, "path": "prd.md", "content": "# 方案\n\n第二版内容\n" }).to_string();
        let (st, body) = call(&app, "PUT", "/api/docs/file", Some(member_edit), Some(&ck_member), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["last_edit"]["author_name"], "研发小李");

        // 4. 旧数据里开着 viewer_can_edit 也不行：协作者只能问、不能动手
        let mut pt = app.members.project(&root_s);
        pt.viewer_can_edit = true;
        app.members.set_project(pt).unwrap();
        let (st, _) = call(&app, "PUT", "/api/docs/file", Some(edit_body), Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let member_edit3 = json!({ "project": root_s, "path": "prd.md", "content": "# 方案\n\n第三版内容\n" }).to_string();
        let (st, body) = call(&app, "PUT", "/api/docs/file", Some(member_edit3), Some(&ck_member), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{body}");

        let (st, hbody) = call(&app, "GET", &format!("/api/docs/history?project={enc_proj}&path=prd.md"), None, Some(&ck_member), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{hbody}");
        let hv: Value = serde_json::from_str(&hbody).unwrap();
        let items = hv["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let first_sha = items[1]["commit"].as_str().unwrap().to_string();

        // 协作者尝试回滚 -> 403
        let rb_body = json!({ "project": root_s, "path": "prd.md", "commit": first_sha }).to_string();
        let (st, _) = call(&app, "POST", "/api/docs/rollback", Some(rb_body.clone()), Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // 成员可以回滚 -> 200 且内容恢复为第二版
        let (st, rb_res) = call(&app, "POST", "/api/docs/rollback", Some(rb_body), Some(&ck_member), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{rb_res}");
        let rv: Value = serde_json::from_str(&rb_res).unwrap();
        assert!(rv["content"].as_str().unwrap().contains("第二版内容"));
    }

    #[tokio::test]
    async fn docs_api_public_share_bypasses_auth_and_updates_live() {
        let home = tempfile::tempdir().unwrap();
        let app = test_app(home.path());
        let proj = tempfile::tempdir().unwrap();
        let root = proj.path().canonicalize().unwrap();
        let root_s = root.display().to_string();
        std::fs::write(root.join("live.md"), "# 初始版\n").unwrap();

        // 多人模式下，未登录访问者连 /api/docs/tree 必须 401，但公开分享链接免登录可读
        let inv = app.members.create_invite(Role::Member, members::OWNER, members::INVITE_TTL_MS).unwrap();
        app.members.use_invite(&inv.token, "ou_m1", "成员甲", "").unwrap();
        let ck_m1 = cookie_for(&app, "ou_m1");

        let (st, _) = call(&app, "GET", &format!("/api/docs/tree?project={}", crate::feishu::auth::enc(&root_s)), None, None, Peer::Lan).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // 创建分享链接
        let req = json!({ "project": root_s, "path": "live.md", "title": "实时文档" }).to_string();
        let (st, body) = call(&app, "POST", "/api/docs/share", Some(req), Some(&ck_m1), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let sv: Value = serde_json::from_str(&body).unwrap();
        let token = sv["share"]["token"].as_str().unwrap().to_string();

        // 未登录直接读公开 JSON 与网页 -> 200
        let (st, pbody) = call(&app, "GET", &format!("/api/docs/public/{token}"), None, None, Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{pbody}");
        let pv: Value = serde_json::from_str(&pbody).unwrap();
        assert_eq!(pv["content"], "# 初始版\n");
        let (st, _) = call(&app, "GET", &format!("/s/doc/{token}"), None, None, Peer::Lan).await;
        assert_eq!(st, StatusCode::OK);

        // 改源文件，公开接口立刻读到新内容
        std::fs::write(root.join("live.md"), "# 刚改完的新版\n").unwrap();
        let (st, pbody2) = call(&app, "GET", &format!("/api/docs/public/{token}"), None, None, Peer::Lan).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&pbody2).unwrap()["content"], "# 刚改完的新版\n");

        // 撤销分享后变 404
        let (st, _) = call(&app, "DELETE", &format!("/api/docs/share/{token}"), None, Some(&ck_m1), Peer::Lan).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (st, _) = call(&app, "GET", &format!("/api/docs/public/{token}"), None, None, Peer::Lan).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn docs_api_import_docx_and_image() {
        let home = tempfile::tempdir().unwrap();
        let app = test_app(home.path());
        let proj = tempfile::tempdir().unwrap();
        let root = proj.path().canonicalize().unwrap();
        let root_s = root.display().to_string();

        // 1. JSON base64 导入 .docx
        let docx = make_docx("需求评审纪要：两周内交付文档视图");
        let body = json!({
            "project": root_s,
            "name": "评审.docx",
            "data_base64": base64::engine::general_purpose::STANDARD.encode(&docx),
        })
        .to_string();
        let (st, resp) = call(&app, "POST", "/api/docs/import", Some(body), None, Peer::Local).await;
        assert_eq!(st, StatusCode::OK, "{resp}");
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert_eq!(v["kind"], "word");
        assert!(v["text"].as_str().unwrap().contains("两周内交付文档视图"));
        assert_eq!(v["is_image"], false);

        // 2. multipart/form-data 导入截图
        let boundary = "----LooklookTestBoundary";
        let mut mp = Vec::new();
        mp.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"project\"\r\n\r\n{root_s}\r\n").as_bytes());
        mp.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes());
        mp.extend_from_slice(b"\x89PNG\r\n\x1a\nfake");
        mp.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let mut req = Request::builder()
            .method("POST")
            .uri("/api/docs/import")
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .header(CLIENT_HEADER, "1")
            .body(Body::from(mp))
            .unwrap();
        req.extensions_mut().insert(Access::Local);
        req.extensions_mut().insert(Peer::Local);
        let resp = crate::gateway::router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["kind"], "image");
        assert_eq!(v["is_image"], true);
        assert!(Path::new(v["saved_path"].as_str().unwrap()).is_file());
    }

    #[tokio::test]
    async fn docs_api_blocks_viewer_arbitrary_read_non_doc_and_import_traversal() {
        let home = tempfile::tempdir().unwrap();
        let app = test_app(home.path());
        let proj = tempfile::tempdir().unwrap();
        let root = proj.path().canonicalize().unwrap();
        let root_s = root.display().to_string();
        std::fs::write(root.join("prd.md"), "# ok\n").unwrap();
        std::fs::write(root.join(".env"), "SECRET=123\n").unwrap();
        std::fs::write(root.join("secret.key"), "PRIVATE KEY\n").unwrap();
        std::fs::write(root.join(".hidden.md"), "hidden\n").unwrap();

        let other = tempfile::tempdir().unwrap();
        let other_s = other.path().canonicalize().unwrap().display().to_string();
        std::fs::write(other.path().join("note.md"), "not a project\n").unwrap();

        app.store.set("projects", &json!({ "items": [{ "workdir": root_s }] })).unwrap();
        let inv_v = app.members.create_invite(Role::Viewer, members::OWNER, members::INVITE_TTL_MS).unwrap();
        app.members.use_invite(&inv_v.token, "ou_viewer", "协作者", "").unwrap();
        let inv_m = app.members.create_invite(Role::Member, members::OWNER, members::INVITE_TTL_MS).unwrap();
        app.members.use_invite(&inv_m.token, "ou_member", "成员", "").unwrap();
        let ck_viewer = cookie_for(&app, "ou_viewer");
        let ck_member = cookie_for(&app, "ou_member");

        // 1. Viewer 不能读未登记目录或 LookLook 数据目录
        let (st, _) = call(&app, "GET", &format!("/api/docs/file?project={}&path=note.md", crate::feishu::auth::enc(&other_s)), None, Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let home_s = home.path().canonicalize().unwrap().display().to_string();
        let (st, _) = call(&app, "GET", &format!("/api/docs/tree?project={}", crate::feishu::auth::enc(&home_s)), None, Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // 2. 即使在已登记项目内，也不能读非文档文件或隐藏文件
        let enc_proj = crate::feishu::auth::enc(&root_s);
        for bad in [".env", "secret.key", ".hidden.md"] {
            let (st, _) = call(&app, "GET", &format!("/api/docs/file?project={enc_proj}&path={bad}"), None, Some(&ck_viewer), Peer::Lan).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "should reject {bad}");
        }
        let (st, body) = call(&app, "GET", &format!("/api/docs/file?project={enc_proj}&path=prd.md"), None, Some(&ck_viewer), Peer::Lan).await;
        assert_eq!(st, StatusCode::OK, "{body}");

        // 3. POST /api/docs/import 拒绝非法 instance_id（路径穿越）
        let escape_dir = tempfile::tempdir().unwrap();
        let bad_inst = escape_dir.path().display().to_string();
        let req = json!({
            "project": root_s,
            "name": "shot.png",
            "data_base64": base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nfake"),
            "instance_id": bad_inst,
        })
        .to_string();
        let (st, _) = call(&app, "POST", "/api/docs/import", Some(req), Some(&ck_member), Peer::Lan).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(std::fs::read_dir(escape_dir.path()).unwrap().count(), 0);

        let req_rel = json!({
            "project": root_s,
            "name": "shot.png",
            "data_base64": base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nfake"),
            "instance_id": "../../escape",
        })
        .to_string();
        let (st, _) = call(&app, "POST", "/api/docs/import", Some(req_rel), Some(&ck_member), Peer::Lan).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
}

//! 管理台页面（构建产物编进可执行文件）、终端字体（随包资源目录）、终端辅助脚本与提示页。

use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

use super::App;

#[derive(RustEmbed)]
#[folder = "static/"]
struct Ui;

const TERM_JS: &str = include_str!("../term-inject.js");
const WEB_JS: &str = include_str!("../web-inject.js");

pub fn has_embedded(path: &str) -> bool {
    Ui::get(path).is_some()
}

pub async fn ui(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let bypass_patch = uri
        .query()
        .is_some_and(|q| q.split('&').any(|kv| kv == "no_patch=1" || kv == "no_patch=true"));

    if !path.is_empty() && path != "index.html" {
        // 优先从激活的小补丁热更新层读取（秒级热切换，无需重启）；未命中时回落到内置构建产物。
        if !bypass_patch {
            if let Some(bytes) = crate::hotpatch::serve_file(path) {
                let mime = mime_guess::from_path(path).first_or_octet_stream();
                let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
                return ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())], bytes).into_response();
            }
        }
        if let Some(f) = Ui::get(path) {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
            return ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())], f.data.into_owned()).into_response();
        }
    }
    // 带内容哈希的静态资源找不到：老页面（缓存的入口页、刚升级）要的旧文件。照实回 404，不回入口页——
    // 回入口页是 200 的 text/html，Service Worker 会当成拿到了，页面报“模块脚本 MIME 不对”，也不会去试别的来源。
    if path.starts_with("assets/") {
        return ([(header::CACHE_CONTROL, "no-store")], StatusCode::NOT_FOUND).into_response();
    }
    // 单页应用：优先返回热更新补丁的入口页（已注入 <meta name="ll-patch">），否则回到内置入口页。
    if !bypass_patch {
        if let Some(html) = crate::hotpatch::serve_index_html() {
            return ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], html).into_response();
        }
    }
    match Ui::get("index.html") {
        Some(f) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], f.data.into_owned()).into_response(),
        None => (StatusCode::NOT_FOUND, "管理台页面缺失：请先执行 npm run build").into_response(),
    }
}

/// 终端页（`/i/{id}/` 的首页）：看看自己的前端（term.html，src-term/），代替 ttyd 内嵌的页面，同样插入终端字体与辅助脚本。
/// 构建产物里没有时（没执行过 npm run build）返回 None，仍用 ttyd 的页面。
/// `extra`：额外插在前面的标签（termd 会话的启动参数，见 termd_ws::term_boot_tag）。
pub fn term_page(extra: Option<&str>) -> Option<Response> {
    let raw = crate::hotpatch::serve_term_html().or_else(|| Ui::get("term.html").map(|f| f.data.into_owned()))?;
    let tags = match extra {
        Some(e) => format!("{e}{}", super::proxy::TERM_TAGS),
        None => super::proxy::TERM_TAGS.to_string(),
    };
    let html = super::proxy::inject(&String::from_utf8_lossy(&raw), &tags);
    Some(([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response())
}

pub async fn web_js() -> Response {
    let body = crate::hotpatch::serve_inject_script("web-inject.js").unwrap_or_else(|| WEB_JS.to_string());
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

pub async fn term_js() -> Response {
    // 脚本里有只针对 Windows（psmux）的处理，按本机系统打开；所有配色一起带上，管理台换配色时已开着的终端马上跟着换。
    let host = if cfg!(windows) { "window.__llHostWindows=true;\n" } else { "" };
    let script = crate::hotpatch::serve_inject_script("term-inject.js").unwrap_or_else(|| TERM_JS.to_string());
    let js = format!("{host}window.__llThemes={};\n{script}", crate::instances::term_themes_js());
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], js).into_response()
}

pub async fn font(State(app): State<App>, Path(path): Path<String>) -> Response {
    let Some(dir) = &app.paths.fonts else { return StatusCode::NOT_FOUND.into_response() };
    // 只允许简单的相对路径，不能跳出字体目录。
    if path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(dir.join(&path)).await {
        Ok(bytes) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            let cache = if path == "fonts.css" { "no-cache" } else { "public, max-age=2592000" };
            ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())], bytes).into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn text(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "locked" => ("远程访问暂时用不了", "在这台电脑上打开看看，可以看到原因。电脑上一切照常，正在跑的任务也不受影响。"),
        "locked_expired" => (
            "会员已到期，远程访问暂停了",
            "在这台电脑上打开看看 → 会员与邀请，兑换续期码或邀请朋友注册，延长会员后马上就能从外面打开。电脑上一切照常，正在跑的任务也不受影响。",
        ),
        "locked_offline" => ("电脑太久没连上看看服务器，远程访问暂停了", "这台电脑恢复联网后会自动恢复。正在跑的任务不受影响。"),
        "not_running" => ("这个终端还没有启动", "请回到看看客户端，在终端列表里点“启动”。"),
        "upstream_down" => ("终端暂时没有响应", "请稍后刷新；如果一直这样，可以在看看客户端里重启这个终端。"),
        "plugin_missing" => ("这台电脑上没有装这个插件", "请在看看的“工具 → 插件”里安装（需要账号有这个插件的授权）。"),
        "plugin_failed" => ("插件没能启动", "请到看看的“工具 → 插件”里查看原因，或者重新安装、重启插件。"),
        _ => ("出了点问题", "请稍后再试。"),
    }
}

pub fn message_page(status: StatusCode, kind: &str) -> Response {
    let (title, body) = text(kind);
    page(status, title, &format!("<h1>{title}</h1><p>{body}</p>"))
}

fn page(status: StatusCode, title: &str, inner: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title}</title><style>\
         :root{{color-scheme:light dark;--bg:#f7f8fc;--fg:#12141c;--mu:#5e6678;--card:#fff;--line:#e2e5ee;--in:#f0f2f7;--br:#4f46e5;--er:#d9364f}}\
         @media (prefers-color-scheme:dark){{:root{{--bg:#0e1016;--fg:#eceef3;--mu:#98a0b0;--card:#171a22;--line:#2a2f3b;--in:#1f232d;--br:#818cf8;--er:#f06a7e}}}}\
         *{{box-sizing:border-box}}\
         body{{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--fg);\
         font:16px/1.6 -apple-system,BlinkMacSystemFont,\"Segoe UI\",\"PingFang SC\",\"Microsoft YaHei\",sans-serif}}\
         .c{{width:calc(100% - 32px);max-width:420px;margin:16px;padding:28px;border-radius:16px;background:var(--card);border:1px solid var(--line)}}\
         h1{{font-size:19px;margin:0 0 8px}}p{{margin:0 0 10px;color:var(--mu)}}.d{{margin-top:10px;font-size:13px}}.e{{color:var(--er)}}\
         code{{font-size:14px;padding:1px 6px;border-radius:6px;background:var(--in);color:var(--fg)}}\
         input{{display:block;width:100%;margin:6px 0 14px;font:600 20px/1 ui-monospace,Menlo,Consolas,monospace;letter-spacing:.08em;\
         padding:12px 14px;min-height:52px;border-radius:12px;border:1px solid var(--line);background:var(--in);color:var(--fg);text-transform:uppercase}}\
         input:focus{{outline:2px solid var(--br);outline-offset:1px}}\
         button{{width:100%;min-height:48px;border:0;border-radius:12px;background:var(--br);color:#fff;font-family:inherit;font-size:16px;font-weight:600;cursor:pointer}}\
         </style></head><body><div class=\"c\">{inner}</div></body></html>"
    );
    let mut r = (status, html).into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// 这个来源不允许直接打开管理台：告诉对方自己的 IP，方便在设置里允许。
pub fn denied_page(ip: &str) -> Response {
    let ip = esc(ip);
    page(
        StatusCode::FORBIDDEN,
        "不能从这台设备打开 / Not allowed",
        &format!(
            "<h1>不能从这台设备打开</h1>\
             <p>看看默认只允许装着它的那台电脑自己打开管理台。这台设备的 IP 是 <code>{ip}</code>。</p>\
             <p>如果这是你自己的设备：在装看看的电脑上打开“设置 → 访问控制”，开启“允许局域网访问”，或把这个 IP 加入白名单；\
             没有屏幕的机器（如 NAS）可以运行 <code>looklook access lan on</code>。</p>\
             <p>不在家时，请用你的专属地址打开。</p>\
             <p class=\"d\">This device ({ip}) is not allowed to open the Looklook console directly. \
             Allow LAN access or add this IP in Settings → Access on the computer running Looklook.</p>"
        ),
    )
}

/// 输入访问码（局域网 / 白名单 / 公网访问且需要访问码时）。
pub fn code_page(next: &str, error: Option<super::access::CodeError>) -> Response {
    use super::access::CodeError;
    // 访问码太短时输什么都进不去（direct_tls::submit_code_ext 一开头就拒绝），不给输入框，只说怎么办
    if error == Some(CodeError::Short) {
        return page(
            StatusCode::FORBIDDEN,
            "不能从公网打开 / Not available from the internet",
            "<h1>暂时不能从公网打开</h1>\
             <p class=\"e\">这台电脑的访问码不到 12 位，不能用于公网打开。</p>\
             <p>请在那台电脑上的“设置 → 访问控制”里点“换一个”，或运行 <code>looklook access code new</code>，然后刷新这个页面。</p>\
             <p class=\"d\">The access code on that computer is shorter than 12 characters. Generate a new one under \
             Settings → Access (or run <code>looklook access code new</code>), then reload this page.</p>",
        );
    }
    let (err, status, retry_after) = match error {
        Some(CodeError::Wait(secs)) => (
            format!("<p class=\"e\">输错次数太多，请 {secs} 秒后再试。</p>"),
            StatusCode::TOO_MANY_REQUESTS,
            Some(secs),
        ),
        Some(CodeError::WrongWait(secs)) => (
            format!("<p class=\"e\">访问码不对，请 {secs} 秒后再试。</p>"),
            StatusCode::UNAUTHORIZED,
            Some(secs),
        ),
        Some(CodeError::Wrong) => (
            "<p class=\"e\">访问码不对，请再看一下。</p>".to_string(),
            StatusCode::UNAUTHORIZED,
            None,
        ),
        Some(CodeError::Short) => unreachable!(),
        None => (String::new(), StatusCode::OK, None),
    };
    let mut r = page(
        status,
        "输入访问码 / Access code",
        &format!(
            "<h1>输入访问码</h1>\
             <p>这台电脑上的看看开启了访问码。访问码在那台电脑的“设置 → 访问控制”里，或运行 <code>looklook access</code> 查看。不区分大小写。</p>\
             {err}<form method=\"post\" action=\"{action}\"><input type=\"hidden\" name=\"next\" value=\"{next}\">\
             <input name=\"code\" autocomplete=\"off\" autocapitalize=\"characters\" spellcheck=\"false\" autofocus required aria-label=\"访问码\" placeholder=\"XXXX-XXXX-XXXX\">\
             <button type=\"submit\">进入</button></form>",
            action = super::access::FORM_PATH,
            next = esc(next),
        ),
    );
    if let Some(secs) = retry_after {
        if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
    }
    r
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_asset_is_404_not_index() {
        let r = ui("/assets/no-such-chunk-0000.js".parse().unwrap()).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }
}

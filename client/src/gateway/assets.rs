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

// RTC uses one HTML cache for all SPA navigations. Its /static/ namespace is
// deliberately forwarded without the classic shell cache. A Next request must
// never count as a hotpatch launch or get SPA HTML in place of a missing asset.
#[cfg(feature = "next-ui")]
#[derive(RustEmbed)]
#[folder = "next/dist/web/"]
struct NextUi;

// Only the successful asset handler can attach this marker. An access
// challenge or an error at the same URL must travel unchanged.
#[cfg(feature = "next-ui")]
#[derive(Clone)]
pub(crate) struct NextChannelAsset(String);

#[cfg(all(test, feature = "next-ui"))]
pub(crate) fn next_test_wasm() -> (String, Vec<u8>, Vec<u8>) {
    let key = NextUi::iter().find(|f| f.starts_with("nsh.") && f.ends_with(".wasm")).unwrap();
    let raw = NextUi::get(&key).unwrap().data.into_owned();
    let gzip = NextUi::get(&format!("{key}.gz")).unwrap().data.into_owned();
    (format!("/static/next/{key}"), raw, gzip)
}

#[cfg(feature = "next-ui")]
impl NextChannelAsset {
    pub(crate) fn gzip(&self) -> Option<axum::body::Body> {
        let file = NextUi::get(&format!("{}.gz", self.0))?;
        Some(axum::body::Body::from(file.data.into_owned()))
    }
}

#[cfg(not(feature = "next-ui"))]
pub use ui as http_ui;

// Weights in thousandths (RFC 9110 §12.4.2). Reject invalid parameters
// instead of treating them as implicit permission to send an encoded file.
#[cfg(feature = "next-ui")]
fn encoding_weight(param: &str) -> Option<u16> {
    let (name, q) = param.split_once('=')?;
    if !name.trim().eq_ignore_ascii_case("q") {
        return None;
    }
    let q = q.trim();
    let (whole, fraction) = q.split_once('.').unwrap_or((q, ""));
    if fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = fraction.parse::<u16>().unwrap_or(0);
    match whole {
        "1" if n == 0 => Some(1000),
        "0" => Some(n * 10u16.pow(3 - fraction.len() as u32)),
        _ => None,
    }
}

// Prefer Brotli for equal weights. Require explicit support for compression,
// including when the browser has only sent a wildcard.
#[cfg(feature = "next-ui")]
fn next_encodings(headers: &axum::http::HeaderMap) -> Vec<&'static str> {
    let mut choices = [("br", None), ("gzip", None), ("identity", None), ("*", None)];
    for value in headers.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()) {
        for item in value.split(',') {
            let (name, weight) = match item.split_once(';') {
                Some((name, param)) => (name.trim(), encoding_weight(param)),
                None => (item.trim(), Some(1000)),
            };
            if let Some((_, slot)) = choices.iter_mut().find(|(coding, _)| coding.eq_ignore_ascii_case(name)) {
                if slot.is_none() {
                    *slot = weight;
                }
            }
        }
    }
    let implicit = if choices[3].1 == Some(0) { 0 } else { 1 };
    choices[2].1.get_or_insert(implicit);
    let choices = &mut choices[..3];
    choices.sort_by_key(|(_, q)| std::cmp::Reverse(*q));
    choices
        .iter()
        .filter_map(|&(name, q)| (q? > 0 && (name == "identity" || !headers.contains_key(header::RANGE))).then_some(name))
        .collect()
}

// Keep internal ui(uri) callers on the unencoded representation. Only
// ordinary HTTP requests can negotiate precompressed Next assets.
#[cfg(feature = "next-ui")]
pub async fn http_ui(uri: Uri, method: axum::http::Method, headers: axum::http::HeaderMap) -> Response {
    if uri.path().starts_with("/static/next/") && matches!(method, axum::http::Method::GET | axum::http::Method::HEAD) {
        let channel_asset = method == axum::http::Method::GET && !headers.contains_key(header::RANGE);
        if let Some(mut res) = next_ui(&uri, &next_encodings(&headers)) {
            if !channel_asset {
                res.extensions_mut().remove::<NextChannelAsset>();
            }
            return res;
        }
    }
    ui(uri).await
}

#[cfg(feature = "next-ui")]
fn next_ui(uri: &Uri, accepted: &[&'static str]) -> Option<Response> {
    use axum::response::Redirect;
    let path = uri.path();
    if matches!(path, "/next" | "/next/" | "/static/next") {
        let mut dest = "/static/next/".to_owned();
        if let Some(query) = uri.query() {
            dest.push('?');
            dest.push_str(query);
        }
        return Some(Redirect::temporary(&dest).into_response());
    }
    let key = path.strip_prefix("/static/next/")?;
    let key = if key.is_empty() {
        "index.html"
    } else if key.starts_with("w/") {
        "workspace.html"
    } else {
        if key.split('/').any(|part| part.is_empty() || part.starts_with('.'))
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.@/-".contains(&b))
        {
            return Some(([(header::CACHE_CONTROL, "no-store")], StatusCode::NOT_FOUND).into_response());
        }
        key
    };
    let compressible = matches!(key.rsplit('.').next(), Some("js" | "mjs" | "wasm" | "bin" | "css"));
    let variant = accepted.iter().find_map(|&coding| {
        let file = match coding {
            "br" if compressible => NextUi::get(&format!("{key}.br")),
            "gzip" if compressible => NextUi::get(&format!("{key}.gz")),
            "identity" => NextUi::get(key),
            _ => None,
        }?;
        Some((coding, file))
    });
    let res = variant.map_or_else(
        || {
            let status = if accepted.contains(&"identity") || NextUi::get(key).is_none() {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::NOT_ACCEPTABLE
            };
            ([(header::CACHE_CONTROL, "no-store"), (header::VARY, "Accept-Encoding")], status).into_response()
        },
        |(coding, file)| {
            let mime = mime_guess::from_path(key).first_or_octet_stream();
            let digest = key
                .split('.')
                .any(|part| part.len() == 10 && part.bytes().all(|b| b.is_ascii_hexdigit()));
            let cache = if key.starts_with("chunks/") || digest {
                "private, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            let mut response = (
                [
                    (header::CONTENT_TYPE, mime.as_ref()),
                    (header::CACHE_CONTROL, cache),
                    (header::VARY, "Accept-Encoding"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
                    (header::REFERRER_POLICY, "no-referrer"),
                ],
                file.data.into_owned(),
            )
                .into_response();
            if coding != "identity" {
                response
                    .headers_mut()
                    .insert(header::CONTENT_ENCODING, HeaderValue::from_static(coding));
            } else if compressible {
                response.extensions_mut().insert(NextChannelAsset(key.to_owned()));
            }
            response
        },
    );
    Some(res)
}

pub async fn ui(uri: Uri) -> Response {
    #[cfg(feature = "next-ui")]
    if let Some(response) = next_ui(&uri, &["identity"]) {
        return response;
    }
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

    #[cfg(feature = "next-ui")]
    #[tokio::test]
    async fn next_routes_do_not_use_or_replace_classic() {
        async fn page(url: &str) -> String {
            let response = ui(url.parse().unwrap()).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            String::from_utf8(bytes.to_vec()).unwrap()
        }
        let alias = ui("/next/?at=%2Ftasks".parse().unwrap()).await;
        assert_eq!(alias.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(alias.headers()[header::LOCATION], "/static/next/?at=%2Ftasks");
        let next = page("/static/next/").await;
        assert!(next.contains("id=\"classic-link\""));
        assert!(next.contains("id=\"nsh-app\""));
        assert!(!page("/?no_patch=1").await.contains("nsh-app"));
        assert!(page("/static/next/w/s/abcdefgh").await.contains("/static/next/chunks/"));
        let missing = ui("/static/next/lost.wasm".parse().unwrap()).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(missing.headers()[header::CACHE_CONTROL], "no-store");
        for suffix in ["../Cargo.toml", "%2e%2e/.env", ".private", "a//b"] {
            let uri = format!("/static/next/{suffix}").parse().unwrap();
            assert_eq!(ui(uri).await.status(), StatusCode::NOT_FOUND);
        }
        let wasm = NextUi::iter().find(|f| f.starts_with("nsh.") && f.ends_with(".wasm")).unwrap();
        let res = ui(format!("/static/next/{wasm}").parse().unwrap()).await;
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/wasm");
        assert_eq!(res.headers()[header::X_FRAME_OPTIONS], "SAMEORIGIN");
        assert!(res.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
    }

    #[cfg(feature = "next-ui")]
    #[tokio::test]
    async fn next_encoding_negotiation_preserves_content_and_mime() {
        use axum::http::{HeaderMap, Method};
        use std::io::Read;
        let mut headers = HeaderMap::new();
        assert_eq!(next_encodings(&headers), ["identity"]);
        for (value, expected) in [
            ("identity", "identity"),
            ("gzip;q=0.0", "identity"),
            ("x-gzip", "identity"),
            ("gzip;q=1.2", "identity"),
            ("br, Gzip;q=0.8", "br"),
            ("gzip, BR", "br"),
            ("br;q=0, gzip", "gzip"),
            ("br;q=0.25, gzip;q=0.5", "gzip"),
            ("br;q=1.2, gzip;q=0.25", "gzip"),
            ("br;q=0.1234, gzip;q=0.000", "identity"),
            ("br;Q=1.000, gzip", "br"),
            ("br;q=0.8, identity", "identity"),
            ("*", "identity"),
            ("br;q=0.001", "br"),
            ("gzip", "gzip"),
        ] {
            headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(value));
            assert_eq!(next_encodings(&headers)[0], expected, "{value}");
        }
        let wasm = NextUi::iter().find(|f| f.starts_with("nsh.") && f.ends_with(".wasm")).unwrap();
        let uri: Uri = format!("/static/next/{wasm}").parse().unwrap();
        let plain_response = http_ui(uri.clone(), Method::GET, HeaderMap::new()).await;
        let marker = plain_response.extensions().get::<NextChannelAsset>().unwrap();
        let compressed = axum::body::to_bytes(marker.gzip().unwrap(), 32 * 1024 * 1024).await.unwrap();
        assert_eq!(compressed.as_ref(), NextUi::get(&format!("{wasm}.gz")).unwrap().data.as_ref());
        assert!(code_page("/static/next/", None).extensions().get::<NextChannelAsset>().is_none());
        let mut range = HeaderMap::new();
        range.insert(header::RANGE, HeaderValue::from_static("bytes=0-99"));
        assert!(http_ui(uri.clone(), Method::GET, range).await.extensions().get::<NextChannelAsset>().is_none());
        assert!(http_ui(uri.clone(), Method::HEAD, HeaderMap::new()).await.extensions().get::<NextChannelAsset>().is_none());
        let res = http_ui(uri.clone(), Method::GET, headers.clone()).await;
        assert!(res.extensions().get::<NextChannelAsset>().is_none());
        assert_eq!(res.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/wasm");
        let bytes = axum::body::to_bytes(res.into_body(), 32 * 1024 * 1024).await.unwrap();
        let mut plain = vec![];
        flate2::read::GzDecoder::new(bytes.as_ref()).read_to_end(&mut plain).unwrap();
        assert_eq!(plain.as_slice(), NextUi::get(&wasm).unwrap().data.as_ref());
        headers.append(header::ACCEPT_ENCODING, HeaderValue::from_static("br"));
        let brotli = http_ui(uri.clone(), Method::HEAD, headers.clone()).await;
        assert_eq!(brotli.headers()[header::CONTENT_ENCODING], "br");
        let brotli = http_ui(uri.clone(), Method::GET, headers.clone()).await;
        assert_eq!(brotli.headers()[header::CONTENT_ENCODING], "br");
        assert_eq!(brotli.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(brotli.headers()[header::CONTENT_TYPE], "application/wasm");
        let bytes = axum::body::to_bytes(brotli.into_body(), 32 * 1024 * 1024).await.unwrap();
        assert!(bytes.as_ref() == NextUi::get(&format!("{wasm}.br")).unwrap().data.as_ref());
        let chunk = NextUi::iter()
            .find(|key| key.starts_with("chunks/") && key.ends_with(".js.gz"))
            .unwrap();
        let chunk: Uri = format!("/static/next/{}", chunk.trim_end_matches(".gz")).parse().unwrap();
        let fallback = http_ui(chunk, Method::GET, headers.clone()).await;
        assert_eq!(fallback.headers()[header::CONTENT_ENCODING], "gzip");
        let html = http_ui("/static/next/".parse().unwrap(), Method::GET, headers.clone()).await;
        assert!(!html.headers().contains_key(header::CONTENT_ENCODING));
        let mut deny = HeaderMap::new();
        deny.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("identity;q=0, *;q=0"));
        assert_eq!(http_ui(uri.clone(), Method::GET, deny).await.status(), StatusCode::NOT_ACCEPTABLE);
        headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-"));
        let range = http_ui(uri, Method::GET, headers).await;
        assert!(!range.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(range.headers()[header::VARY], "Accept-Encoding");
    }

    #[tokio::test]
    async fn missing_asset_is_404_not_index() {
        let r = ui("/assets/no-such-chunk-0000.js".parse().unwrap()).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }
}

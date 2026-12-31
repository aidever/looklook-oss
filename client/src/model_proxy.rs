//! Opt-in, device-local routes. A CLI gets a loopback endpoint and an opaque token
//! instead of the upstream key. A route never changes provider in flight.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::LocalError;

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub outbound: String,
}

impl Config {
    pub fn off(&self) -> bool {
        !self.enabled && self.outbound.is_empty()
    }

    pub fn clean(mut self) -> Result<Self, LocalError> {
        self.outbound = self.outbound.trim().to_owned();
        if !self.outbound.is_empty() {
            let bad = || LocalError::invalid("proxy", "invalid");
            // Never store network proxy credentials in the public profile.
            if self.outbound.len() > 512
                || self.outbound.contains(['@', '?', '#', '\\'])
                || self
                    .outbound
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(bad());
            }
            let url = reqwest::Url::parse(&self.outbound).map_err(|_| bad())?;
            if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
                || url.host_str().is_none()
                || url.port_or_known_default().unwrap_or(0) == 0
                || !matches!(url.path(), "" | "/")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(bad());
            }
            reqwest::Proxy::all(&self.outbound).map_err(|_| bad())?;
        }
        Ok(self)
    }

    pub fn client(&self) -> Result<reqwest::Client, LocalError> {
        let bad = |_| LocalError::invalid("proxy", "invalid");
        let mut b = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy();
        if self.enabled && !self.outbound.is_empty() {
            b = b.proxy(reqwest::Proxy::all(&self.outbound).map_err(bad)?);
        }
        b.build().map_err(bad)
    }
}

#[derive(Deserialize, Serialize)]
pub struct Reachability {
    pub revision: String,
    pub at: i64,
    pub reached: bool,
}

pub fn probe_key(engine: &str, id: &str) -> String {
    format!("model_route_probe.{engine}.{id}")
}

pub async fn probe(config: &Config, base: &str) -> Result<bool, LocalError> {
    crate::model::check_base_url(base)?;
    Ok(config.client()?.head(base).timeout(Duration::from_secs(12)).send().await.is_ok())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Protocol {
    ClaudeBearer,
    ClaudeKey,
    Codex,
}

struct Route {
    upstream: String,
    auth: Protocol,
    token: String,
    key: String,
    client: reqwest::Client,
}

fn allowed(protocol: Protocol, method: &Method, path: &str) -> bool {
    match protocol {
        Protocol::Codex => {
            method == Method::GET && path == "/models"
                || method == Method::POST
                    && matches!(
                        path,
                        "/responses" | "/responses/compact" | "/responses/input_tokens"
                    )
        }
        _ => {
            method == Method::GET && path == "/v1/models"
                || method == Method::POST
                    && matches!(path, "/v1/messages" | "/v1/messages/count_tokens")
        }
    }
}

async fn relay(State(route): State<Arc<Route>>, req: Request) -> Response {
    let token = req
        .headers()
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .or_else(|| req.headers().get("x-api-key").and_then(|h| h.to_str().ok()));
    if token != Some(route.token.as_str()) || req.headers().contains_key("origin") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !allowed(route.auth, req.method(), req.uri().path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let uri = format!("{}{}", route.upstream, req.uri().path_and_query().unwrap());
    let mut call = route.client.request(req.method().clone(), uri);
    // Only wire-protocol fields cross the boundary. Never forward caller auth,
    // cookies, network proxy credentials, session identity or hop-by-hop headers.
    for name in [
        "content-type",
        "accept",
        "anthropic-version",
        "anthropic-beta",
        "openai-beta",
        "x-codex-turn-state",
        "x-codex-turn-metadata",
        "content-encoding",
    ] {
        if let Some(v) = req.headers().get(name) {
            call = call.header(name, v);
        }
    }
    call = match route.auth {
        Protocol::ClaudeKey => call.header("x-api-key", &route.key),
        _ => call.bearer_auth(&route.key),
    };
    if req.method() == Method::POST {
        call = call.body(reqwest::Body::wrap_stream(
            req.into_body().into_data_stream(),
        ));
    }
    let Ok(upstream) = call.send().await else {
        return (
            StatusCode::BAD_GATEWAY,
            "Model proxy could not reach the selected provider",
        )
            .into_response();
    };
    if upstream.status().is_redirection() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let mut response = Response::builder().status(upstream.status());
    for (k, v) in upstream.headers() {
        let name = k.as_str();
        if matches!(
            name,
            "content-type"
                | "content-encoding"
                | "retry-after"
                | "request-id"
                | "x-request-id"
                | "x-codex-turn-state"
        ) || name.starts_with("anthropic-ratelimit-")
            || name.starts_with("x-ratelimit-")
        {
            response = response.header(k, v);
        }
    }
    response
        .body(Body::from_stream(upstream.bytes_stream()))
        .unwrap()
}

pub struct Endpoint {
    pub url: String,
    pub token: String,
    stop: CancellationToken,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Config {
    pub fn listen(
        &self,
        upstream: &str,
        key: &str,
        auth: Protocol,
    ) -> Result<Endpoint, LocalError> {
        crate::model::check_base_url(upstream)?;
        if !self.enabled || key.trim().is_empty() {
            return Err(LocalError::invalid("proxy", "invalid"));
        }
        let token = crate::util::random_secret();
        let route = Route {
            upstream: upstream.trim_end_matches('/').into(),
            auth,
            token: token.clone(),
            key: key.trim().into(),
            client: self.client()?,
        };
        let std_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        std_listener.set_nonblocking(true)?;
        let url = format!("http://{}", std_listener.local_addr()?);
        let stop = CancellationToken::new();
        let shutdown = stop.clone();
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| LocalError::new("CHAT_UNAVAILABLE"))?;
        let listener = tokio::net::TcpListener::from_std(std_listener)?;
        handle.spawn(async move {
            let app = Router::new().fallback(relay).with_state(Arc::new(route));
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await;
        });
        Ok(Endpoint { url, token, stop })
    }
}

struct Saved {
    route: Endpoint,
    config: Config,
    protocol: Protocol,
    base: String,
    secret: PathBuf,
    key: String,
}

impl Drop for Saved {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.secret);
    }
}

// Key by device profile *and* chat instance. In particular a shared Codex
// app-server must not select a provider by mutating process-global credentials.
type Routes = HashMap<(PathBuf, String), Saved>;
static ROUTES: LazyLock<Mutex<Routes>> = LazyLock::new(Default::default);

pub fn revoke(key_path: &Path) {
    ROUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(path, _), _| path != key_path);
}

pub fn release(home: &Path, scope: &str) {
    ROUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(path, id), _| !(id == scope && !scope.is_empty() && path.starts_with(home)));
}

pub fn resolve(
    cfg: &Config,
    protocol: Protocol,
    base: &str,
    key_path: PathBuf,
    scope: &str,
) -> (String, PathBuf) {
    if !cfg.enabled {
        return (base.to_owned(), key_path);
    }
    // Never fall back to a direct connection, even on listener or filesystem failure.
    let closed = || {
        (
            "http://127.0.0.1:0".to_owned(),
            key_path.with_extension("unavailable"),
        )
    };
    let mut routes = ROUTES.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(key) = std::fs::read_to_string(&key_path) else {
        return closed();
    };
    let slot = (key_path.clone(), scope.to_owned());
    if let Some(saved) = routes.get(&slot) {
        if saved.base == base
            && saved.protocol == protocol
            && &saved.config == cfg
            && saved.key == key
            && saved.secret.is_file()
        {
            return (saved.route.url.clone(), saved.secret.clone());
        }
    }
    let Ok(route) = cfg.listen(base, &key, protocol) else {
        return closed();
    };
    let secret = key_path.with_file_name(format!(
        "looklook-route-{}.token",
        crate::util::random_id(20)
    ));
    if crate::util::write_private(&secret, route.token.as_bytes()).is_err() {
        return closed();
    }
    let result = (route.url.clone(), secret.clone());
    routes.insert(
        slot,
        Saved {
            route,
            config: cfg.clone(),
            protocol,
            base: base.to_owned(),
            secret,
            key,
        },
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    fn config(outbound: &str) -> Config {
        Config {
            enabled: true,
            outbound: outbound.into(),
        }
    }

    #[test]
    fn validates_network_settings_and_rejects_public_credentials() {
        for url in [
            "",
            "https://proxy.test:8443",
            "http://127.0.0.1:8080",
            "socks5://127.0.0.1:1080",
            "socks5h://proxy.test:1080",
        ] {
            config(url).clean().unwrap();
        }
        for url in [
            "http://user:secret@proxy.test",
            "http://a/path",
            "socks5://a:0",
            "http://a?key=no",
            "file:///etc/hosts",
        ] {
            assert!(config(url).clean().is_err());
        }
    }

    #[tokio::test]
    async fn probe_sends_only_an_unauthenticated_head() {
        async fn capture(req: Request) -> StatusCode {
            assert_eq!(req.method(), Method::HEAD);
            assert!(!req.headers().contains_key("authorization"));
            assert!(!req.headers().contains_key("x-api-key"));
            StatusCode::UNAUTHORIZED
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(capture)).await.unwrap();
        });
        assert!(probe(&Config::default(), &base).await.unwrap());
        server.abort();
        let _ = server.await;
        assert!(!probe(&Config::default(), &base).await.unwrap());
    }

    #[tokio::test]
    async fn authenticated_streams_isolate_profiles_and_drop_foreign_headers() {
        async fn echo(req: Request) -> Response {
            let h: &HeaderMap = req.headers();
            let expected = match req.uri().path() {
                "/one/responses" => {
                    h.get("authorization").is_some_and(|v| v == "Bearer one")
                        && !h.contains_key("x-api-key")
                }
                "/two/v1/messages" => {
                    h.get("x-api-key").is_some_and(|v| v == "two")
                        && !h.contains_key("authorization")
                }
                "/redirect/responses" => {
                    return axum::response::Redirect::temporary("/one/responses").into_response()
                }
                _ => false,
            };
            if !expected || h.contains_key("cookie") || h.contains_key("x-custom-secret") {
                return StatusCode::FORBIDDEN.into_response();
            }
            Response::builder()
                .header("content-type", "text/event-stream")
                .header("set-cookie", "secret")
                .body(req.into_body())
                .unwrap()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(echo))
                .await
                .unwrap();
        });
        let cfg = config("");
        let a = cfg
            .listen(&format!("http://{addr}/one"), "one", Protocol::Codex)
            .unwrap();
        let b = cfg
            .listen(&format!("http://{addr}/two"), "two", Protocol::ClaudeKey)
            .unwrap();
        let client = cfg.client().unwrap();
        let send = |route: &Endpoint, path: &str, token: &str, body: &'static str| {
            client
                .post(format!("{}{path}", route.url))
                .bearer_auth(token)
                .header("x-api-key", "do-not-forward")
                .header("cookie", "forbidden")
                .header("x-custom-secret", "private")
                .body(body)
                .send()
        };
        let (one, two) = tokio::join!(
            send(&a, "/responses", &a.token, "data: one\n\n"),
            send(&b, "/v1/messages?beta=true", &b.token, "data: two\n\n")
        );
        for (response, body) in [
            (one.unwrap(), "data: one\n\n"),
            (two.unwrap(), "data: two\n\n"),
        ] {
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-type"], "text/event-stream");
            assert!(!response.headers().contains_key("set-cookie"));
            assert_eq!(response.text().await.unwrap(), body);
        }
        assert_eq!(
            send(&a, "/responses", &b.token, "").await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(&a, "/admin", &a.token, "").await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let redirect = cfg
            .listen(&format!("http://{addr}/redirect"), "one", Protocol::Codex)
            .unwrap();
        assert_eq!(
            send(&redirect, "/responses", &redirect.token, "")
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_GATEWAY
        );
        let blocked = config("http://127.0.0.1:1")
            .listen(&format!("http://{addr}/one"), "one", Protocol::Codex)
            .unwrap();
        assert_eq!(
            send(&blocked, "/responses", &blocked.token, "")
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_GATEWAY
        );
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn direct_launch_never_creates_a_route_and_revocation_removes_token() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("test.key");
        std::fs::write(&key, "upstream-test-only").unwrap();
        let base = "https://relay.example.test";
        let resolve_local =
            |cfg: Config| resolve(&cfg, Protocol::ClaudeBearer, base, key.clone(), "a");
        assert_eq!(
            resolve_local(Config::default()),
            (base.to_owned(), key.clone())
        );
        let (local, token) = resolve_local(config(""));
        assert!(local.starts_with("http://127.0.0.1:"));
        assert_ne!(
            std::fs::read_to_string(&token).unwrap(),
            "upstream-test-only"
        );
        assert_eq!(resolve_local(config("")), (local, token.clone()));
        let (second, path) = resolve(&config(""), Protocol::ClaudeBearer, base, key.clone(), "b");
        assert_ne!(second, resolve_local(config("")).0);
        assert_ne!(
            std::fs::read(&path).unwrap(),
            std::fs::read(&token).unwrap()
        );
        release(dir.path(), "b");
        assert!(!path.exists() && token.exists());
        revoke(&key);
        assert!(!token.exists());
        assert_eq!(std::fs::read_to_string(key).unwrap(), "upstream-test-only");
    }
}

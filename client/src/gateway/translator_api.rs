//! Claude 翻译官 HTTP API（挂载在 `/api/translator/*`）。

use axum::extract::{Extension, Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::LocalError;
use crate::gateway::App;
use crate::members::Caller;
use crate::translator::{BlockTranslateRequestItem, TranslatorConfig};

type R<T> = Result<T, LocalError>;

fn require_owner(caller: &Caller) -> R<()> {
    if !caller.member.is_owner() {
        return Err(LocalError::not_found());
    }
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/translator/config", get(get_config).put(put_config))
        .route("/translator/test", post(test_config))
        .route("/translator/oauth/start", post(oauth_start))
        .route("/translator/oauth/status", get(oauth_status))
        .route("/translator/oauth/callback", post(oauth_callback))
        .route("/translator/oauth/logout", post(oauth_logout))
        .route("/translator/blocks", post(translate_blocks))
        .route("/translator/session/{session_id}", get(get_session_state))
        .route("/translator/session/{session_id}/lang", put(set_session_lang))
}

async fn get_config(State(app): State<App>, Extension(caller): Extension<Caller>) -> R<Json<Value>> {
    require_owner(&caller)?;
    Ok(Json(serde_json::to_value(app.translator.config_view()).unwrap_or_default()))
}

#[derive(Deserialize)]
struct PutConfigReq {
    config: TranslatorConfig,
    /// `Some("")` 清空 API Key；`None` 保持现有 Key 不变；`Some(k)` 更新为新 Key
    #[serde(default)]
    api_key: Option<String>,
}

async fn put_config(
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<PutConfigReq>,
) -> R<Json<Value>> {
    require_owner(&caller)?;
    app.translator
        .save_config(req.config, req.api_key.as_deref())
        .map_err(|e| LocalError::invalid("config", &e.to_string()))?;
    Ok(Json(serde_json::to_value(app.translator.config_view()).unwrap_or_default()))
}

#[derive(Deserialize)]
struct TestConfigReq {
    #[serde(default)]
    config: Option<TranslatorConfig>,
    #[serde(default)]
    api_key: Option<String>,
}

async fn test_config(
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<TestConfigReq>,
) -> R<Json<Value>> {
    require_owner(&caller)?;
    match app.translator.test_connection(req.config, req.api_key.as_deref()).await {
        Ok((latency_ms, sample_output, target_lang)) => Ok(Json(json!({
            "ok": true,
            "latency_ms": latency_ms,
            "sample_output": sample_output,
            "target_lang": target_lang,
        }))),
        Err(e) => Ok(Json(json!({
            "ok": false,
            "error": e.to_string(),
        }))),
    }
}

async fn oauth_start(State(app): State<App>, Extension(caller): Extension<Caller>) -> R<Json<Value>> {
    require_owner(&caller)?;
    let view = app
        .translator
        .oauth
        .start_login()
        .await
        .map_err(|e| LocalError::new("TRANSLATOR_FAILED").with("detail", e.to_string()))?;
    Ok(Json(serde_json::to_value(view).unwrap_or_default()))
}

async fn oauth_status(State(app): State<App>, Extension(caller): Extension<Caller>) -> R<Json<Value>> {
    require_owner(&caller)?;
    Ok(Json(serde_json::to_value(app.translator.oauth.status()).unwrap_or_default()))
}

#[derive(Deserialize)]
struct OAuthCallbackReq {
    callback_url: String,
}

async fn oauth_callback(
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<OAuthCallbackReq>,
) -> R<Json<Value>> {
    require_owner(&caller)?;
    let view = app
        .translator
        .oauth
        .submit_callback_url(&req.callback_url)
        .await
        .map_err(|e| LocalError::new("TRANSLATOR_FAILED").with("detail", e.to_string()))?;
    Ok(Json(serde_json::to_value(view).unwrap_or_default()))
}

async fn oauth_logout(State(app): State<App>, Extension(caller): Extension<Caller>) -> R<Json<Value>> {
    require_owner(&caller)?;
    app.translator
        .oauth
        .logout()
        .await
        .map_err(|e| LocalError::new("INTERNAL").with("detail", e.to_string()))?;
    Ok(Json(serde_json::to_value(app.translator.oauth.status()).unwrap_or_default()))
}

#[derive(Deserialize)]
struct TranslateBlocksReq {
    session_id: String,
    items: Vec<BlockTranslateRequestItem>,
    #[serde(default)]
    dst_lang: Option<String>,
}

const MAX_BLOCK_ITEM_BYTES: usize = 32 * 1024;
const MAX_BLOCK_BATCH_BYTES: usize = 256 * 1024;

async fn translate_blocks(
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<TranslateBlocksReq>,
) -> R<Json<Value>> {
    crate::members::require(&app, &caller, crate::members::Perm::ReadSession(&req.session_id))?;
    if req.items.len() > 64 {
        return Err(LocalError::invalid("items", "too_many"));
    }
    let mut total_bytes: usize = 0;
    for it in &req.items {
        if it.text.len() > MAX_BLOCK_ITEM_BYTES {
            return Err(LocalError::invalid("items", "item_too_long"));
        }
        total_bytes = total_bytes.saturating_add(it.text.len());
        if total_bytes > MAX_BLOCK_BATCH_BYTES {
            return Err(LocalError::invalid("items", "batch_too_large"));
        }
    }
    let results = app
        .translator
        .translate_blocks(&req.session_id, req.items, req.dst_lang.as_deref())
        .await;
    Ok(Json(json!({ "results": results })))
}

#[derive(Deserialize, Default)]
struct SessionQuery {
    #[serde(default)]
    compact: bool,
    origin: Option<String>,
}

async fn get_session_state(
    axum::extract::Query(q): axum::extract::Query<SessionQuery>,
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Path(session_id): Path<String>,
) -> R<Json<Value>> {
    crate::members::require(&app, &caller, crate::members::Perm::ReadSession(&session_id))?;
    Ok(Json(
        if let Some(uuid) = q.origin {
            json!({ "inputs": app.translator.session_inputs(&session_id, Some(&uuid)).map_err(LocalError::from)? })
        } else {
            serde_json::to_value(app.translator.session_state(&session_id, q.compact)).unwrap_or_default()
        },
    ))
}

#[derive(Deserialize)]
struct SetSessionLangReq {
    lang: String,
}

async fn set_session_lang(
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Path(session_id): Path<String>,
    Json(req): Json<SetSessionLangReq>,
) -> R<Json<Value>> {
    crate::members::require(&app, &caller, crate::members::Perm::WriteSession(&session_id))?;
    let lang = app.translator.set_session_lang(&session_id, &req.lang);
    Ok(Json(json!({ "ok": true, "lang": lang })))
}

//! Claude 翻译官（Translator）核心模块：
//! - 输入侧：将用户输入译为自动选择或手动指定的语言，
//!   逐字节保护代码块/路径/URL/CLI 参数，失败默认 fail-closed 拦截以防静默泄露中文。
//! - 输出侧：自动翻译 Claude 的总结/回复/计划/提问卡片/待办/子代理/工具说明/思考(展开时)/摘要等块，
//!   结果写入本地 SQLite sidecar 缓存（绝不修改 Claude 原生 `.jsonl`），并做单飞去重。

pub mod client;
pub mod mask;
pub mod oauth;
pub mod presets;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::egress_ip::EgressMonitor;
use crate::store::Store;
use crate::translator::client::{build_translation_instructions, call_responses_translate, ResolvedEndpoint};
use crate::translator::mask::{
    mask_protected_spans, restore_protected_spans, split_slash_command,
    SlashSplit,
};
use crate::translator::oauth::{ChatGptOAuth, OAuthStatusView};
use crate::translator::presets::{
    find_preset, normalize_lang_code, resolve_egress_language, EgressLanguageResolution,
    LanguageOption, TranslatorPreset, CATALOG, TRANSLATOR_PRESETS,
};

const CONFIG_KV_KEY: &str = "translator.config";
const LAST_COUNTRY_KV_KEY: &str = "translator.last_country";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TranslateBlocksConfig {
    pub assistant_text: bool,
    pub plan: bool,
    pub questions: bool,
    pub todos: bool,
    pub subagent: bool,
    pub tool_descriptions: bool,
    pub summary_and_notices: bool,
    pub thinking_on_expand: bool,
}

impl Default for TranslateBlocksConfig {
    fn default() -> Self {
        Self {
            assistant_text: true,
            plan: true,
            questions: true,
            todos: true,
            subagent: true,
            tool_descriptions: true,
            summary_and_notices: true,
            thinking_on_expand: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TranslatorConfig {
    pub enabled: bool,
    /// `chatgpt_oauth` | `api_key`
    pub auth_mode: String,
    /// Preset ID from `TRANSLATOR_PRESETS`
    pub provider_preset: String,
    pub base_url: String,
    pub model: String,
    /// `auto` (follow egress IP country) | `manual`
    pub target_lang_mode: String,
    pub manual_target_lang: String,
    /// User's native reading language (default `zh-CN`)
    pub user_lang: String,
    /// `translated` | `bilingual` | `original`
    pub display_mode: String,
    /// `block` (default, fail-closed) | `fallback_original`
    pub fail_policy: String,
    pub blocks: TranslateBlocksConfig,
}

impl Default for TranslatorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            auth_mode: "chatgpt_oauth".into(),
            provider_preset: "chatgpt_oauth".into(),
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-5.4-mini".into(),
            target_lang_mode: "auto".into(),
            manual_target_lang: "en".into(),
            user_lang: "zh-CN".into(),
            display_mode: "translated".into(),
            fail_policy: "block".into(),
            blocks: TranslateBlocksConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TranslatorConfigView {
    pub config: TranslatorConfig,
    pub has_api_key: bool,
    pub egress: EgressLanguageResolution,
    pub v6_leak: bool,
    pub effective_target_lang: String,
    pub oauth: OAuthStatusView,
    pub ready: bool,
    pub presets: &'static [TranslatorPreset],
    pub responses_url: String,
    pub regions: &'static presets::Regions,
    pub languages: &'static [LanguageOption],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedBlockTranslation {
    pub text: String,
    pub src_lang: String,
    pub dst_lang: String,
    pub src_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedInputTranslation {
    #[serde(default)]
    pub msg_uuid: Option<String>,
    pub sent_hash: String,
    pub orig_text: String,
    pub sent_text: String,
    pub src_lang: String,
    pub dst_lang: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionTranslationState {
    pub enabled: bool,
    pub pinned_lang: Option<String>,
    pub current_egress_lang: String,
    pub current_country: Option<String>,
    pub drift_suggested_lang: Option<String>,
    pub region_warning: bool,
    pub v6_leak: bool,
    pub display_mode: String,
    pub user_lang: String,
    pub blocks_config: TranslateBlocksConfig,
    pub blocks: HashMap<String, HashMap<String, CachedBlockTranslation>>,
    pub inputs: HashMap<String, CachedInputTranslation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutboundTranslation {
    pub sent_text: String,
    pub orig_text: String,
    pub translated: bool,
    pub src_lang: String,
    pub dst_lang: String,
    pub sent_hash: String,
    #[serde(skip)]
    pub source_quotes: Vec<(usize, usize)>,
}

impl OutboundTranslation {
    pub(crate) fn needs_origin(&self) -> bool {
        self.translated || !self.source_quotes.is_empty()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BlockTranslateRequestItem {
    pub key: String,
    pub field: String,
    pub text: String,
    #[serde(default)]
    pub domain: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockTranslateResultItem {
    pub key: String,
    pub field: String,
    pub text: Option<String>,
    pub src_lang: String,
    pub dst_lang: String,
    pub src_hash: String,
    pub cached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct Translator {
    store: Arc<Store>,
    home: PathBuf,
    egress: Arc<EgressMonitor>,
    http: reqwest::Client,
    pub oauth: Arc<ChatGptOAuth>,
    /// Per-session pinned target language (mirrored to SQLite kv so restarts preserve pinning)
    pinned: Mutex<HashMap<String, String>>,
    /// Single-flight deduplication for concurrent block translations
    inflight: Arc<Mutex<HashMap<String, broadcast::Sender<std::result::Result<String, String>>>>>,
    /// Interactive lane semaphore (user outbound / /btw — never starved by background output blocks)
    interactive_sem: Arc<tokio::sync::Semaphore>,
    /// Background lane semaphore (output block batch translation)
    background_sem: Arc<tokio::sync::Semaphore>,
}

struct InflightGuard {
    inflight: Arc<Mutex<HashMap<String, broadcast::Sender<std::result::Result<String, String>>>>>,
    key: String,
    completed: bool,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if !self.completed {
            if let Some(tx) = self
                .inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.key)
            {
                let _ = tx.send(Err("translation cancelled".into()));
            }
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let oct = v4.octets();
            let is_cgnat = oct[0] == 100 && (oct[1] & 0xc0) == 64; // 100.64.0.0/10
            v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || is_cgnat
                || (v4.is_private() && !v4.is_loopback())
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return !v4.is_loopback() && is_forbidden_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00 == 0xfc00) // fc00::/7 unique local
                || (v6.segments()[0] & 0xffc0 == 0xfe80) // fe80::/10 link-local
        }
    }
}

fn validate_base_url(url_str: &str) -> Result<()> {
    let trimmed = url_str.trim();
    if trimmed.is_empty() {
        anyhow::bail!("base_url is required");
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| anyhow::anyhow!("invalid base_url"))?;
    let scheme = parsed.scheme();
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if host.is_empty() {
        anyhow::bail!("base_url missing host");
    }
    // Block cloud metadata endpoints explicitly
    if host == "169.254.169.254" || host == "metadata.google.internal" || host.ends_with(".internal") {
        anyhow::bail!("base_url host not allowed");
    }
    // Block private / link-local / unspecified IP literals (loopback allowed for local proxies)
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if !ip.is_loopback() && is_forbidden_ip(ip) {
            anyhow::bail!("base_url private/internal IP not allowed");
        }
    }
    match scheme {
        "https" => Ok(()),
        "http" if is_loopback_host(&host) => Ok(()),
        _ => anyhow::bail!("base_url must use https:// (or http://localhost for local proxy)"),
    }
}

impl Translator {
    pub fn new(store: Arc<Store>, home: PathBuf, egress: Arc<EgressMonitor>) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let oauth = ChatGptOAuth::new(home.clone());
        let me = Arc::new(Self {
            store,
            home,
            egress,
            http,
            oauth,
            pinned: Mutex::new(HashMap::new()),
            inflight: Arc::new(Mutex::new(HashMap::new())),
            interactive_sem: Arc::new(tokio::sync::Semaphore::new(2)),
            background_sem: Arc::new(tokio::sync::Semaphore::new(4)),
        });
        // 后台异步定期清理过期缓存，不阻塞启动锁且长期运行也不会无限膨胀
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&me);
            handle.spawn(async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                loop {
                    let Some(tr) = weak.upgrade() else { break };
                    let _ = tokio::task::spawn_blocking(move || tr.prune_old_cache()).await;
                    tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
                }
            });
        }
        me
    }

    /// 防止 translation_cache / translation_inputs 无限增长：清理 60 天前旧记录并限制总行数上限
    fn prune_old_cache(&self) {
        let cutoff = crate::util::system_ms().saturating_sub(60_i64 * 24 * 3600 * 1000);
        let _ = self.store.with_conn(|conn| {
            conn.execute("DELETE FROM translation_cache WHERE created_at < ?1", rusqlite::params![cutoff])?;
            conn.execute("DELETE FROM translation_origins WHERE created_at < ?1", [cutoff])?;
            conn.execute("DELETE FROM translation_origins WHERE rowid IN (
                SELECT rowid FROM translation_origins ORDER BY created_at DESC LIMIT -1 OFFSET 20000
            )", [])?;
            conn.execute("DELETE FROM translation_inputs WHERE created_at < ?1", rusqlite::params![cutoff])?;
            conn.execute(
                "DELETE FROM translation_cache WHERE rowid IN (
                    SELECT rowid FROM translation_cache ORDER BY created_at DESC LIMIT -1 OFFSET 50000
                 )",
                [],
            )?;
            conn.execute(
                "DELETE FROM translation_inputs WHERE rowid IN (
                    SELECT rowid FROM translation_inputs ORDER BY created_at DESC LIMIT -1 OFFSET 20000
                 )",
                [],
            )?;
            Ok(())
        });
    }

    pub fn api_key_path(&self) -> PathBuf {
        self.home.join("model").join("translator-api.key")
    }

    pub fn load_api_key(&self) -> Option<String> {
        std::fs::read_to_string(self.api_key_path())
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn save_api_key(&self, key: &str) -> Result<()> {
        let path = self.api_key_path();
        if key.trim().is_empty() {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::util::write_private(&path, key.trim().as_bytes())?;
        Ok(())
    }

    pub fn load_config(&self) -> TranslatorConfig {
        self.store
            .get::<TranslatorConfig>(CONFIG_KV_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save_config(&self, mut cfg: TranslatorConfig, new_api_key: Option<&str>) -> Result<TranslatorConfig> {
        cfg.manual_target_lang = normalize_lang_code(&cfg.manual_target_lang);
        cfg.user_lang = normalize_lang_code(&cfg.user_lang);
        if !matches!(cfg.target_lang_mode.as_str(), "auto" | "manual") {
            anyhow::bail!("invalid target_lang_mode: {}", cfg.target_lang_mode);
        }
        if !matches!(cfg.display_mode.as_str(), "translated" | "bilingual" | "original") {
            anyhow::bail!("invalid display_mode: {}", cfg.display_mode);
        }
        if !matches!(cfg.fail_policy.as_str(), "block" | "fallback_original") {
            anyhow::bail!("invalid fail_policy: {}", cfg.fail_policy);
        }
        if !matches!(cfg.auth_mode.as_str(), "chatgpt_oauth" | "api_key") {
            anyhow::bail!("invalid auth_mode: {}", cfg.auth_mode);
        }
        if cfg.auth_mode == "api_key" {
            let effective_url = if cfg.base_url.trim().is_empty() {
                find_preset(&cfg.provider_preset)
                    .map(|p| p.base_url)
                    .unwrap_or("")
            } else {
                cfg.base_url.as_str()
            };
            if cfg.enabled || !effective_url.trim().is_empty() {
                validate_base_url(effective_url)?;
            }
        }
        if let Some(key) = new_api_key {
            self.save_api_key(key)?;
        }
        self.store.set(CONFIG_KV_KEY, &cfg)?;
        Ok(cfg)
    }

    pub fn is_enabled(&self) -> bool {
        self.load_config().enabled
    }

    /// 解析当前出口 IP 对应语言，仅在国家码变化时持久化以减少 SQLite 写放大
    pub fn resolve_egress(&self) -> (EgressLanguageResolution, bool) {
        let (live_country, _drifted, v6_leak) = self.egress.snapshot_country();
        let cached_country: Option<String> = self.store.get(LAST_COUNTRY_KV_KEY).ok().flatten();
        if let Some(ref cc) = live_country {
            if cached_country.as_deref() != Some(cc.as_str()) {
                let _ = self.store.set(LAST_COUNTRY_KV_KEY, cc);
            }
        }
        let res = resolve_egress_language(live_country.as_deref(), cached_country.as_deref());
        (res, v6_leak)
    }

    fn get_pinned_lang(&self, session_id: &str) -> Option<String> {
        if let Some(v) = self.pinned.lock().unwrap_or_else(|e| e.into_inner()).get(session_id).cloned() {
            return Some(v);
        }
        let key = format!("translator:pinned:{session_id}");
        if let Ok(Some(v)) = self.store.get::<String>(&key) {
            let norm = normalize_lang_code(&v);
            self.pinned
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session_id.to_string(), norm.clone());
            return Some(norm);
        }
        None
    }

    pub fn effective_target_lang(&self, cfg: &TranslatorConfig, session_id: Option<&str>) -> String {
        if cfg.target_lang_mode == "manual" {
            return normalize_lang_code(&cfg.manual_target_lang);
        }
        if let Some(sid) = session_id {
            if let Some(pinned) = self.get_pinned_lang(sid) {
                return pinned;
            }
        }
        let (res, _) = self.resolve_egress();
        res.lang
    }

    /// 锁定会话目标语言（首次发出消息时调用，原子写入内存与 SQLite kv，重启后不丢）
    pub fn pin_session_lang(&self, session_id: &str, cfg: &TranslatorConfig) -> String {
        if cfg.target_lang_mode == "manual" {
            return normalize_lang_code(&cfg.manual_target_lang);
        }
        if let Some(existing) = self.get_pinned_lang(session_id) {
            return existing;
        }
        let (res, _) = self.resolve_egress();
        let chosen = {
            let mut map = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(session_id.to_string())
                .or_insert_with(|| res.lang.clone())
                .clone()
        };
        let _ = self.store.set_if_absent(&format!("translator:pinned:{session_id}"), &chosen);
        chosen
    }

    pub fn set_session_lang(&self, session_id: &str, lang: &str) -> String {
        let norm = normalize_lang_code(lang);
        {
            let mut map = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(session_id.to_string(), norm.clone());
        }
        let _ = self.store.set(&format!("translator:pinned:{session_id}"), &norm);
        norm
    }

    pub fn config_view(&self) -> TranslatorConfigView {
        let mut config = self.load_config();
        let ep = self.resolve_endpoint(&config, None);
        config.base_url = if config.auth_mode == "chatgpt_oauth" {
            oauth::RESOURCE.into()
        } else {
            ep.base_url
        };
        config.model = ep.model;
        let has_api_key = self.load_api_key().is_some();
        let (egress, v6_leak) = self.resolve_egress();
        let effective_target_lang = if config.target_lang_mode == "manual" {
            normalize_lang_code(&config.manual_target_lang)
        } else {
            egress.lang.clone()
        };
        let oauth = self.oauth.status();
        let ready = if config.auth_mode == "chatgpt_oauth" {
            oauth.has_token
        } else {
            has_api_key && !config.base_url.trim().is_empty() && !config.model.trim().is_empty()
        };
        TranslatorConfigView {
            responses_url: client::responses_url(&config.base_url).unwrap_or_default(),
            config,
            has_api_key,
            egress,
            v6_leak,
            effective_target_lang,
            oauth,
            ready,
            presets: TRANSLATOR_PRESETS,
            languages: &CATALOG.languages,
            regions: &CATALOG.regions,
        }
    }

    pub fn session_state(&self, session_id: &str, compact: bool) -> SessionTranslationState {
        let cfg = self.load_config();
        let (egress, v6_leak) = self.resolve_egress();
        let pinned_lang = (cfg.target_lang_mode == "auto").then(|| self.get_pinned_lang(session_id)).flatten();
        let drift_suggested_lang = if cfg.target_lang_mode == "auto" {
            match pinned_lang.as_deref() {
                Some(p) if !egress.ip_pending && p != egress.lang => Some(egress.lang.clone()),
                _ => None,
            }
        } else {
            None
        };
        let blocks = if compact { HashMap::new() } else { self.load_session_blocks(session_id).unwrap_or_default() };
        let inputs = if compact { HashMap::new() } else { self.session_inputs(session_id, None).unwrap_or_default() };
        SessionTranslationState {
            enabled: cfg.enabled,
            pinned_lang,
            current_egress_lang: if cfg.target_lang_mode == "manual" {
                normalize_lang_code(&cfg.manual_target_lang)
            } else {
                egress.lang
            },
            current_country: egress.country_code,
            drift_suggested_lang,
            region_warning: egress.region_warning,
            v6_leak,
            display_mode: cfg.display_mode,
            user_lang: cfg.user_lang,
            blocks_config: cfg.blocks,
            blocks,
            inputs,
        }
    }

    fn resolve_endpoint(&self, cfg: &TranslatorConfig, override_api_key: Option<&str>) -> ResolvedEndpoint {
        let preset = find_preset(&cfg.provider_preset);
        let supports_reasoning = preset.map(|p| p.supports_reasoning_minimal).unwrap_or(false);
        let base_url = if cfg.base_url.trim().is_empty() {
            preset.map(|p| p.base_url.to_string()).unwrap_or_default()
        } else {
            cfg.base_url.clone()
        };
        let model = if cfg.model.trim().is_empty() {
            preset.map(|p| p.default_model.to_string()).unwrap_or_default()
        } else {
            cfg.model.clone()
        };
        let api_key = override_api_key
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| self.load_api_key());
        ResolvedEndpoint {
            auth_mode: cfg.auth_mode.clone(),
            base_url,
            model,
            api_key,
            supports_reasoning_minimal: supports_reasoning,
        }
    }

    /// 测试翻译连接（发起真实小文本探活并返回延迟和样本译文）
    pub async fn test_connection(
        &self,
        draft_cfg: Option<TranslatorConfig>,
        draft_api_key: Option<&str>,
    ) -> Result<(u64, String, String)> {
        let saved_cfg = self.load_config();
        let cfg = draft_cfg.unwrap_or_else(|| saved_cfg.clone());
        let mut ep = self.resolve_endpoint(&cfg, draft_api_key);
        if ep.auth_mode == "api_key" {
            validate_base_url(&ep.base_url)?;
            // 防止未保存的任意 base_url 借用已存 API Key 进行凭证外泄
            let saved_ep = self.resolve_endpoint(&saved_cfg, None);
            let explicit_key = draft_api_key.map(|s| !s.trim().is_empty()).unwrap_or(false);
            if !explicit_key && ep.base_url.trim_end_matches('/') != saved_ep.base_url.trim_end_matches('/') {
                ep.api_key = None;
            }
        }
        let target = self.effective_target_lang(&cfg, None);
        let sample = "你好，请帮我检查 `src/main.rs` 里的错误处理逻辑。";
        let masked = mask_protected_spans(sample);
        let inst = build_translation_instructions(Some(&cfg.user_lang), &target, "connection test");
        let resp = call_responses_translate(&self.http, &self.oauth, &ep, &inst, &masked.masked).await?;
        let restored = restore_protected_spans(resp.text.trim(), &masked)?;
        Ok((resp.latency_ms, restored, target))
    }

    /// Tool output must not inherit user-message fallback or slash-command shortcuts.
    pub(crate) async fn translate_tool_field(&self, cfg: &TranslatorConfig, lang: &str, text: &str) -> Result<String> {
        let ep = self.resolve_endpoint(cfg, None);
        self.translate_masked_text(&ep, Some(&cfg.user_lang), lang, text, "redacted tool context", false, &[]).await
    }

    /// Prepare prose only. Attach the origin to the message after the SDK write succeeds.
    pub async fn translate_outbound(
        &self,
        session_id: &str,
        text: &str,
        bypass: bool,
        domain_hint: &str,
    ) -> Result<OutboundTranslation> {
        self.translate_quoted_input(session_id, text, bypass, domain_hint, &[]).await
    }

    pub async fn translate_quoted_input(
        &self,
        session_id: &str,
        text: &str,
        bypass: bool,
        domain_hint: &str,
        quotes: &[(usize, usize)],
    ) -> Result<OutboundTranslation> {
        let cfg = self.load_config();
        let unchanged = |dst_lang| OutboundTranslation {
            source_quotes: if cfg.enabled { quotes.to_vec() } else { vec![] },
            sent_text: text.to_owned(),
            orig_text: text.to_owned(),
            translated: false,
            src_lang: cfg.user_lang.clone(),
            dst_lang,
            sent_hash: sha256_hex(text),
        };
        if !cfg.enabled || bypass || text.trim().is_empty() {
            return Ok(unchanged(self.effective_target_lang(&cfg, Some(session_id))));
        }
        let (prefix, body) = match split_slash_command(text) {
            SlashSplit::Skip => return Ok(unchanged(self.effective_target_lang(&cfg, Some(session_id)))),
            SlashSplit::Full(s) => ("", s),
            SlashSplit::PrefixAndArgs { prefix, args } => (prefix, args),
        };
        let dst_lang = self.pin_session_lang(session_id, &cfg);
        let ep = self.resolve_endpoint(&cfg, None);
        let body = if body.contains("[Attached file: ") {
            std::borrow::Cow::Owned(crate::transfer::alias_attachments(&self.home, session_id, body))
        } else {
            std::borrow::Cow::Borrowed(body)
        };
        let result = self.translate_masked_text(
            &ep, Some(&cfg.user_lang), &dst_lang, &body, domain_hint, true, quotes,
        ).await;
        match result {
            Ok(translated) if prefix.is_empty() && translated.trim_start().starts_with(['/', '!']) && !text.trim_start().starts_with(['/', '!']) => {
                anyhow::bail!("Translation cannot introduce a command")
            }
            Ok(translated) if format!("{prefix}{translated}") == text => Ok(unchanged(dst_lang)),
            Ok(translated) => {
                let sent_text = format!("{prefix}{translated}");
                Ok(OutboundTranslation {
                    source_quotes: quotes.to_vec(),
                    sent_hash: sha256_hex(&sent_text),
                    sent_text,
                    orig_text: text.to_owned(),
                    translated: true,
                    src_lang: cfg.user_lang,
                    dst_lang,
                })
            }
            Err(e) if cfg.fail_policy == "fallback_original" => {
                tracing::warn!(error = %e, "翻译官失败，按配置降级发送原文");
                Ok(unchanged(dst_lang))
            }
            Err(e) => Err(e),
        }
    }

    /// 批量翻译输出块（带 SQLite sidecar 缓存 + 单飞并发去重）
    pub async fn translate_blocks(
        self: &Arc<Self>,
        session_id: &str,
        items: Vec<BlockTranslateRequestItem>,
        dst_lang_override: Option<&str>,
    ) -> Vec<BlockTranslateResultItem> {
        let cfg = self.load_config();
        let dst_lang = dst_lang_override
            .map(normalize_lang_code)
            .unwrap_or_else(|| cfg.user_lang.clone());
        let src_lang = self.effective_target_lang(&cfg, Some(session_id));
        let ep = self.resolve_endpoint(&cfg, None);

        let mut handles = Vec::with_capacity(items.len());
        for item in items {
            let me = Arc::clone(self);
            let sid = session_id.to_string();
            let dst = dst_lang.clone();
            let src = src_lang.clone();
            let ep_clone = ep.clone();
            handles.push(tokio::spawn(async move {
                me.translate_single_block(&sid, item, &src, &dst, &ep_clone).await
            }));
        }

        let mut results = Vec::with_capacity(handles.len());
        for h in handles {
            if let Ok(r) = h.await {
                results.push(r);
            }
        }
        results
    }

    async fn translate_single_block(
        &self,
        session_id: &str,
        item: BlockTranslateRequestItem,
        src_lang: &str,
        dst_lang: &str,
        ep: &ResolvedEndpoint,
    ) -> BlockTranslateResultItem {
        // 将模型名纳入 src_hash，切换更强翻译模型时自动失效旧译文缓存
        let src_hash = sha256_hex(&format!("{}\0{}", ep.model, item.text));
        if item.text.trim().is_empty() {
            return BlockTranslateResultItem {
                key: item.key,
                field: item.field,
                text: Some(item.text),
                src_lang: src_lang.into(),
                dst_lang: dst_lang.into(),
                src_hash,
                cached: true,
                error: None,
            };
        }

        // 1. SQLite cache hit
        if let Ok(Some(cached)) = self.get_cached_block(session_id, &item.key, &item.field, dst_lang, &src_hash) {
            return BlockTranslateResultItem {
                key: item.key,
                field: item.field,
                text: Some(cached.text),
                src_lang: cached.src_lang,
                dst_lang: cached.dst_lang,
                src_hash,
                cached: true,
                error: None,
            };
        }

        // 2. Single-flight deduplication key
        let flight_key = format!("{session_id}:{}:{}:{dst_lang}:{src_hash}", item.key, item.field);
        let maybe_rx = {
            let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = map.get(&flight_key) {
                Some(tx.subscribe())
            } else {
                let (tx, _) = broadcast::channel(4);
                map.insert(flight_key.clone(), tx);
                None
            }
        };

        if let Some(mut rx) = maybe_rx {
            return match rx.recv().await {
                Ok(Ok(text)) => BlockTranslateResultItem {
                    key: item.key,
                    field: item.field,
                    text: Some(text),
                    src_lang: src_lang.into(),
                    dst_lang: dst_lang.into(),
                    src_hash,
                    cached: true,
                    error: None,
                },
                Ok(Err(e)) => BlockTranslateResultItem {
                    key: item.key,
                    field: item.field,
                    text: None,
                    src_lang: src_lang.into(),
                    dst_lang: dst_lang.into(),
                    src_hash,
                    cached: false,
                    error: Some(e),
                },
                Err(_) => BlockTranslateResultItem {
                    key: item.key,
                    field: item.field,
                    text: None,
                    src_lang: src_lang.into(),
                    dst_lang: dst_lang.into(),
                    src_hash,
                    cached: false,
                    error: Some("translation flight cancelled".into()),
                },
            };
        }

        // Leader executes translation (protected by Drop guard against panic/cancellation)
        let mut inflight_guard = InflightGuard {
            inflight: Arc::clone(&self.inflight),
            key: flight_key.clone(),
            completed: false,
        };
        let domain = item.domain.as_deref().unwrap_or("Claude assistant output");
        let outcome = self
            .translate_masked_text(ep, None, dst_lang, &item.text, domain, false, &[])
            .await;

        let broadcast_val = match &outcome {
            Ok(t) => {
                if !item.key.starts_with("preview:") && !item.key.starts_with("pending:") {
                    let _ = self.save_cached_block(session_id, &item.key, &item.field, dst_lang, &src_hash, src_lang, t);
                }
                Ok(t.clone())
            }
            Err(e) => Err(e.to_string()),
        };

        inflight_guard.completed = true;
        if let Some(tx) = self.inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(&flight_key) {
            let _ = tx.send(broadcast_val);
        }

        match outcome {
            Ok(text) => BlockTranslateResultItem {
                key: item.key,
                field: item.field,
                text: Some(text),
                src_lang: src_lang.into(),
                dst_lang: dst_lang.into(),
                src_hash,
                cached: false,
                error: None,
            },
            Err(e) => BlockTranslateResultItem {
                key: item.key,
                field: item.field,
                text: None,
                src_lang: src_lang.into(),
                dst_lang: dst_lang.into(),
                src_hash,
                cached: false,
                error: Some(e.to_string()),
            },
        }
    }

    async fn translate_masked_text(
        &self,
        ep: &ResolvedEndpoint,
        src_lang: Option<&str>,
        dst_lang: &str,
        text: &str,
        domain_hint: &str,
        interactive: bool,
        quotes: &[(usize, usize)],
    ) -> Result<String> {
        let masked = mask::mask_with_quotes(text, quotes)?;
        if !mask::needs_translation(&masked, dst_lang, src_lang) {
            return Ok(text.to_string());
        }
        let sem = if interactive { &self.interactive_sem } else { &self.background_sem };
        let _permit = sem
            .acquire()
            .await
            .map_err(|_| anyhow::anyhow!("translator semaphore closed"))?;
        // 母语可能与实际输入不符，交给服务识别源语言。冲突时提示也用实际前缀。
        let instructions = build_translation_instructions(None, dst_lang, domain_hint)
            .replace("<<LL_PH_", &masked.prefix);
        let input = &masked.masked;
        mask::translate_checked(&masked, |retry| {
            let mut prompt = instructions.clone();
            if retry {
                prompt.push_str("\nPrevious output corrupted placeholders. Copy each placeholder exactly once, preserving spelling, numbers and delimiters.");
            }
            async move {
                Ok(call_responses_translate(&self.http, &self.oauth, ep, &prompt, input).await?.text)
            }
        }).await
    }

    /// 供 `/btw` 响应即时翻译（无持久化必要）
    pub async fn translate_ephemeral(&self, session_id: &str, text: &str, domain: &str) -> Result<String> {
        let cfg = self.load_config();
        if !cfg.enabled || text.trim().is_empty() {
            return Ok(text.to_string());
        }
        let ep = self.resolve_endpoint(&cfg, None);
        let _ = session_id;
        self.translate_masked_text(&ep, None, &cfg.user_lang, text, domain, true, &[]).await
    }

    // --- SQLite Sidecar Cache ---

    // Read-only display projection. Never fall back to a content-only user
    // lookup or expose the rest of a session's cache to a public reader.
    pub(crate) fn cached_display(&self, id: &str, key: &str, role: &str, text: &str, lang: &str) -> Option<String> {
        if id.is_empty() || key.is_empty() || text.trim().is_empty() { return None; }
        match role {
            "user" => self.store.with(|db| {
                db.query_row("SELECT orig_text FROM translation_origins WHERE session_id=?1 AND msg_uuid=?2
                    AND sent_text=?3 AND src_lang=?4", [id, key.split(':').next().unwrap_or(""), text, lang], |r| r.get(0))
            }).ok(),
            "assistant" => {
                let cfg = self.load_config();
                let model = if cfg.model.trim().is_empty() {
                    find_preset(&cfg.provider_preset)?.default_model.to_owned()
                } else { cfg.model };
                let hash = sha256_hex(&format!("{model}\0{}", text.trim()));
                self.get_cached_block(id, key, "text", lang, &hash).ok().flatten().map(|r| r.text)
            }
            _ => None,
        }
    }

    fn get_cached_block(
        &self,
        session_id: &str,
        item_key: &str,
        field: &str,
        dst_lang: &str,
        src_hash: &str,
    ) -> Result<Option<CachedBlockTranslation>> {
        self.store.with_conn(|conn| {
            use rusqlite::OptionalExtension;
            let row = conn
                .query_row(
                    "SELECT translated, src_lang, dst_lang, src_hash FROM translation_cache \
                     WHERE session_id = ?1 AND item_key = ?2 AND field = ?3 AND dst_lang = ?4 AND src_hash = ?5",
                    rusqlite::params![session_id, item_key, field, dst_lang, src_hash],
                    |r| {
                        Ok(CachedBlockTranslation {
                            text: r.get(0)?,
                            src_lang: r.get(1)?,
                            dst_lang: r.get(2)?,
                            src_hash: r.get(3)?,
                        })
                    },
                )
                .optional()?;
            Ok(row)
        })
    }

    fn save_cached_block(
        &self,
        session_id: &str,
        item_key: &str,
        field: &str,
        dst_lang: &str,
        src_hash: &str,
        src_lang: &str,
        translated: &str,
    ) -> Result<()> {
        let now = crate::util::system_ms();
        self.store.with_conn(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO translation_cache \
                 (session_id, item_key, field, dst_lang, src_hash, src_lang, translated, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![session_id, item_key, field, dst_lang, src_hash, src_lang, translated, now],
            )?;
            Ok(())
        })
    }

    /// Only persist accepted Claude messages. Tool results and preflights are not user turns.
    pub(crate) fn record_origin(&self, id: &str, sid: &str, uuid: &str, tr: &OutboundTranslation) {
        if !tr.needs_origin() || uuid.is_empty() { return; }
        let result = self.store.with_conn(|db| db.execute(
            "INSERT OR IGNORE INTO translation_origins
             (session_id, claude_sid, msg_uuid, orig_text, sent_text, src_lang, dst_lang, created_at, source_quotes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![id, sid, uuid, tr.orig_text, tr.sent_text, tr.src_lang, tr.dst_lang, crate::util::system_ms(), serde_json::json!(tr.source_quotes).to_string()],
        ));
        if let Err(e) = result {
            tracing::warn!(%e, "could not store original for delivered Claude message");
        }
    }

    // Reconstruct protection from the accepted message, never from untrusted
    // offsets in an edit request. A missing legacy record has no source marks.
    pub(crate) fn edit_quotes(&self, id: &str, key: &str, text: &str) -> Result<Vec<(usize, usize)>> {
        use rusqlite::OptionalExtension;
        let uuid = key.split(':').next().unwrap_or_default();
        let row = self.store.with(|db| db.query_row(
            "SELECT orig_text, source_quotes FROM translation_origins WHERE session_id=?1 AND msg_uuid=?2",
            [id, uuid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        ).optional())?;
        let Some((original, ranges)) = row else { return Ok(vec![]) };
        let ranges: Vec<(usize, usize)> = serde_json::from_str(&ranges)?;
        Ok(mask::retained_quotes(&original, &ranges, text))
    }

    pub(crate) fn bind_origins(&self, id: &str, sid: &str) {
        let _ = self.store.with_conn(|db| db.execute(
            "UPDATE translation_origins SET claude_sid=?2 WHERE session_id=?1 AND claude_sid=''", [id, sid],
        ));
    }

    fn load_session_blocks(
        &self,
        session_id: &str,
    ) -> Result<HashMap<String, HashMap<String, CachedBlockTranslation>>> {
        let cfg = self.load_config();
        self.store.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT item_key, field, translated, src_lang, dst_lang, src_hash \
                 FROM translation_cache WHERE session_id = ?1 AND dst_lang = ?2 AND item_key NOT LIKE 'pending:%'",
            )?;
            let mut out: HashMap<String, HashMap<String, CachedBlockTranslation>> = HashMap::new();
            let rows = stmt.query_map(rusqlite::params![session_id, cfg.user_lang], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    CachedBlockTranslation {
                        text: r.get(2)?,
                        src_lang: r.get(3)?,
                        dst_lang: r.get(4)?,
                        src_hash: r.get(5)?,
                    },
                ))
            })?;
            for row in rows.flatten() {
                out.entry(row.0).or_default().insert(row.1, row.2);
            }
            Ok(out)
        })
    }

    pub(crate) fn session_inputs(&self, session_id: &str, uuid: Option<&str>) -> Result<HashMap<String, CachedInputTranslation>> {
        self.store.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT sent_hash, orig_text, sent_text, src_lang, dst_lang, NULL
                 FROM translation_inputs WHERE session_id = ?1 AND ?2 IS NULL
                 UNION ALL
                 SELECT '', orig_text, sent_text, src_lang, dst_lang, msg_uuid
                 FROM translation_origins WHERE session_id = ?1 AND (?2 IS NULL OR msg_uuid = ?2)",
            )?;
            let mut out = HashMap::new();
            let rows = stmt.query_map(rusqlite::params![session_id, uuid], |r| {
                let sent_text: String = r.get(2)?;
                let msg_uuid: Option<String> = r.get(5)?;
                Ok(CachedInputTranslation {
                    sent_hash: if msg_uuid.is_some() { sha256_hex(&sent_text) } else { r.get(0)? },
                    msg_uuid,
                    orig_text: r.get(1)?,
                    sent_text,
                    src_lang: r.get(3)?,
                    dst_lang: r.get(4)?,
                })
            })?;
            for row in rows.flatten() {
                out.insert(row.msg_uuid.clone().unwrap_or_else(|| row.sent_hash.clone()), row);
            }
            Ok(out)
        })
    }
}

pub fn sha256_hex(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_ssrf_and_scheme_validation() {
        assert!(validate_base_url("https://api.openai.com/v1").is_ok());
        assert!(validate_base_url("http://127.0.0.1:11434/v1").is_ok());
        assert!(validate_base_url("http://localhost:8080/v1").is_ok());
        assert!(validate_base_url("http://[::1]:8080/v1").is_ok());

        // Non-HTTPS public host rejected
        assert!(validate_base_url("http://api.openai.com/v1").is_err());
        // Unsupported scheme rejected
        assert!(validate_base_url("file:///etc/passwd").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
        // Private / RFC1918 / link-local / cloud metadata IPs rejected
        assert!(validate_base_url("https://169.254.169.254/latest").is_err());
        assert!(validate_base_url("https://10.0.0.1/v1").is_err());
        assert!(validate_base_url("https://192.168.1.1/v1").is_err());
        assert!(validate_base_url("https://172.16.0.1/v1").is_err());
        assert!(validate_base_url("https://[fc00::1]/v1").is_err());
        assert!(validate_base_url("https://[fe80::1]/v1").is_err());
        assert!(validate_base_url("https://[::ffff:169.254.169.254]/latest").is_err());
        assert!(validate_base_url("https://[::ffff:10.0.0.1]/v1").is_err());
        assert!(validate_base_url("https://100.64.0.1/v1").is_err());
        assert!(validate_base_url("https://metadata.google.internal/computeMetadata").is_err());
        assert!(validate_base_url("").is_err());
    }

    #[test]
    fn edits_recover_only_unchanged_marked_quotes_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Translator::new(Arc::new(Store::open(&dir.path().join("test.db")).unwrap()),
            dir.path().to_path_buf(), EgressMonitor::new());
        let tr = open();
        let content = "> Retry.\n> Again.\n说明\n\n> 手写\n\n> Next.";
        tr.record_origin("a", "thread", "msg", &OutboundTranslation {
            orig_text: content.into(), sent_text: content.into(), translated: false,
            source_quotes: vec![(0, 2), (6, 1)], src_lang: "zh-CN".into(),
            dst_lang: "en".into(), sent_hash: sha256_hex(content),
        });
        drop(tr);
        let tr = open();
        let edited = "新说明😀\n\n> Retry.\n> Again.\n修改\n\n> 手写\n\n> Changed.";
        let kept = tr.edit_quotes("a", "msg:0", edited).unwrap();
        assert_eq!(kept, vec![(2, 2)]);
        let masked = mask::mask_with_quotes(edited, &kept).unwrap();
        assert!(!masked.masked.contains("Retry."));
        assert!(masked.masked.contains("手写") && masked.masked.contains("Changed."));
        assert_eq!(tr.edit_quotes("a", "msg", "> Next.\n\n> Next.").unwrap(), vec![(0, 1)]);
        assert!(tr.edit_quotes("a", "msg", "> Retry.").unwrap().is_empty());
        assert!(tr.edit_quotes("b", "msg", edited).unwrap().is_empty());
        assert!(tr.edit_quotes("a", "old", edited).unwrap().is_empty());
    }

    #[test]
    fn stale_pending_translations_are_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let tr = Translator::new(Arc::new(Store::memory().unwrap()), dir.path().into(), EgressMonitor::new());
        for key in ["pending:1", "reply"] {
            tr.save_cached_block("s", key, "text", "zh-CN", "old", "en", "保留").unwrap();
        }
        let blocks = tr.load_session_blocks("s").unwrap();
        assert!(blocks.contains_key("reply"));
        assert!(!blocks.contains_key("pending:1"));
    }

    #[test]
    fn origins_survive_restart_and_identical_translations() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Translator::new(Arc::new(Store::open(&dir.path().join("origins.db")).unwrap()),
            dir.path().to_path_buf(), EgressMonitor::new());
        let tr = open();
        for (uuid, original) in [("u1", "好的"), ("u2", "行"), ("u1", "覆盖")] {
            tr.record_origin("a", "", uuid, &OutboundTranslation {
                source_quotes: vec![], orig_text: original.into(), sent_text: "OK".into(), src_lang: "zh-CN".into(),
                dst_lang: "en".into(), sent_hash: sha256_hex("OK"), translated: true,
            });
        }
        tr.bind_origins("a", "native");
        drop(tr);
        let tr = open();
        assert_eq!(tr.cached_display("a", "u1:0", "user", "OK", "zh-CN").as_deref(), Some("好的"));
        assert!(tr.cached_display("b", "u1", "user", "OK", "zh-CN").is_none());
        assert!(tr.cached_display("a", "u1", "user", "different", "zh-CN").is_none());
        assert_eq!(tr.session_inputs("a", Some("u2")).unwrap().len(), 1);
        let inputs = tr.session_inputs("a", None).unwrap();
        assert_eq!(inputs["u1"].orig_text, "好的");
        assert_eq!(inputs["u2"].orig_text, "行");
        assert!(tr.session_inputs("b", None).unwrap().is_empty());
        assert_eq!(crate::history::original_prompt(&tr.store, "native", "u1").unwrap(), "好的");
    }

    #[test]
    fn store_sidecar_cache_and_set_if_absent() {
        let dir = std::env::temp_dir().join(format!("ll-tr-test-{}", crate::util::system_ms()));
        let _ = std::fs::create_dir_all(&dir);
        let store = Store::open(&dir.join("test.db")).unwrap();

        // Atomic set_if_absent only writes once
        assert!(store.set_if_absent("translator:pinned:s1", &"en").unwrap());
        assert!(!store.set_if_absent("translator:pinned:s1", &"ja").unwrap());
        let pinned: Option<String> = store.get("translator:pinned:s1").unwrap();
        assert_eq!(pinned.as_deref(), Some("en"));

        // translation_cache + translation_inputs round-trip
        store
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO translation_cache (session_id, item_key, field, src_hash, src_lang, dst_lang, translated, created_at) \
                     VALUES ('s1', 'k1', 'text', 'h1', 'en', 'zh-CN', '你好', 1000)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO translation_inputs (session_id, sent_hash, orig_text, sent_text, src_lang, dst_lang, created_at) \
                     VALUES ('s1', 'sh1', '修复它', 'Fix it', 'zh-CN', 'en', 1000)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let (cache_n, input_n): (i64, i64) = store
            .with_conn(|conn| {
                let c: i64 = conn.query_row("SELECT COUNT(*) FROM translation_cache", [], |r| r.get(0))?;
                let i: i64 = conn.query_row("SELECT COUNT(*) FROM translation_inputs", [], |r| r.get(0))?;
                Ok((c, i))
            })
            .unwrap();
        assert_eq!(cache_n, 1);
        assert_eq!(input_n, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

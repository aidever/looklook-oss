//! Codex 配置：本机默认（Codex 自己的登录和 `~/.codex/config.toml`，一直在、不能删）、独立官方账号和多个第三方接口，
//! 选一个当默认。新建会话时记下用哪个（kv `instance_codex_profile.{实例ID}`），之后切换默认不影响已有的会话。
//! 和 Claude Code 的账号切换（claude_profiles.rs）是同一套规则。
//!
//! - **第三方接口**：OpenAI Responses 兼容的地址、模型名、用户自己的 Key。Key 只写在本机文件
//!   `<数据目录>/model/codex-<ID>.key`（只有当前用户可读），不出现在任何进程的命令行参数里。
//!   用 `-c` 临时定义服务商 `looklook-<ID>`，不改用户的 `~/.codex/config.toml`，也不会把 ChatGPT 登录凭据发给第三方。
//! - **终端里直接起的 Codex**：这个配置的服务商定义 + `model_provider` + `model`，Key 由 shell 读进 `LOOKLOOK_MODEL_API_KEY`。
//! - **对话模式**（本机默认和第三方共用 app-server，其他官方账号各自独立）：app-server 启动时把所有第三方配置都定义上，
//!   每个的 Key 在自己的环境变量 `LOOKLOOK_CODEX_KEY_<ID>` 里；每个会话 `thread/start`、`thread/resume`、`thread/fork`
//!   时传 `modelProvider`、`model`（app-server 协议支持按会话选，2026-10 用 0.164 实测）。
//!   终端里接到 app-server 上的 TUI 也要定义同一个服务商并选上（TUI 自己先解析配置，不认识的服务商会报错）。
//! - **升级**：以前“模型服务商”里给 Codex 选的接口（kv `model_provider.codex` + `model/codex.key`）变成一个配置，设为默认。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::LocalError;
use crate::model::LaunchEnv;
use crate::model_tuning::CodexTuning;
use crate::store::Store;

pub const OFFICIAL: &str = "official";
/// app-server、TUI 里第三方配置的服务商名：`looklook-<配置 ID>`（用量统计据此认出走的哪家）
pub const PROVIDER_PREFIX: &str = "looklook-";
const LIST_KEY: &str = "codex_profiles";
const DEFAULT_KEY: &str = "codex_profiles.default";
/// 本机默认的模型设置（它不在列表里存着）
const BUILTIN_NAME_KEY: &str = "codex_profiles.builtin_name";
const BUILTIN_TUNING_KEY: &str = "codex_profiles.builtin_tuning";
const AUTO_SWITCH_KEY: &str = "codex_profiles.auto_switch";

pub fn auto_switch(_store: &Store) -> bool {
    false // Legacy settings cannot authorize switching subscriptions.
}

pub fn set_auto_switch(store: &Store, on: bool) -> Result<(), LocalError> {
    if on { return Err(LocalError::invalid("auto_switch", "unsupported")); }
    store.set(AUTO_SWITCH_KEY, &false)?;
    Ok(())
}

const MAX_PROFILES: usize = 20;
const NAME_MAX: usize = 40;
/// 终端里直接起的 Codex 读 Key 的环境变量（只有一个配置）
const TERM_KEY_ENV: &str = "LOOKLOOK_MODEL_API_KEY";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "crate::model_proxy::Config::off")]
    pub proxy: crate::model_proxy::Config,
    /// 第三方接口沿用客户端的官方模型目录和模型名。旧配置继续用服务商目录。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_models: bool,
    pub id: String,
    /// 用户起的名字；本机默认为空（界面上显示“本机默认”）
    pub name: String,
    /// 常见服务商的快速配置（model_presets.rs）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// 平台推荐列表里的服务商
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// 本机默认为 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 模型对应：Codex 自己的模型名（界面上显示、选的）→ 发给服务商的模型名。
    /// Codex 本身没有这个机制，是看看在发出去的地方（`thread/start`、`turn/start`、终端的 `-c model=`）换的，见 [`Profile::remote`]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,
    /// 模型设置：上下文窗口、自动压缩、推理强度等（model_tuning.rs）
    #[serde(default, skip_serializing_if = "CodexTuning::is_empty")]
    pub tuning: CodexTuning,
    #[serde(default)]
    pub created_at: String,
}

impl Profile {
    pub fn isolated(&self) -> bool {
        self.id != OFFICIAL && !self.is_api()
    }

    pub fn home(&self, data: &Path) -> PathBuf {
        if self.isolated() {
            data.join("codex-accounts").join(&self.id)
        } else {
            crate::agents::codex_home()
        }
    }

    pub fn account_env(&self, data: &Path) -> LaunchEnv {
        LaunchEnv::new().lit("CODEX_HOME", self.home(data).display().to_string())
            .unset("OPENAI_API_KEY").unset("CODEX_API_KEY")
            .config("cli_auth_credentials_store=file")
    }

    pub fn is_api(&self) -> bool {
        self.base_url.is_some()
    }

    /// 发给服务商的模型名：界面上选的是对应过的 Codex 模型名时换成服务商的
    pub fn remote(&self, m: &str) -> String {
        self.models.get(m).cloned().unwrap_or_else(|| m.to_string())
    }

    /// 实际发出去的默认模型
    fn remote_default(&self) -> Option<String> {
        self.model.as_deref().map(|m| self.remote(m)).filter(|m| crate::model::codex_model_ok(m))
    }

    /// app-server、TUI 里的服务商名
    pub fn provider_name(&self) -> String {
        format!("{PROVIDER_PREFIX}{}", self.id)
    }

    fn key_env(&self) -> String {
        format!("LOOKLOOK_CODEX_KEY_{}", self.id.to_ascii_uppercase())
    }

    pub fn route(&self, home: &Path, scope: &str) -> (String, PathBuf) {
        crate::model_proxy::resolve(&self.proxy, crate::model_proxy::Protocol::Codex, self.base_url.as_deref().unwrap_or_default(), key_path(home, &self.id), scope)
    }

    /// 定义这个服务商的 `-c`（`env_key` 由调用方给）
    fn define(&self, env: LaunchEnv, key_env: &str, home: &Path, scope: &str) -> LaunchEnv {
        let n = self.provider_name();
        let (url, path) = self.route(home, scope);
        let env = env.file(key_env, path);
        let env = env
            .config(format!("model_providers.{n}.name={n}"))
            .config(format!("model_providers.{n}.base_url={url}"))
            .config(format!("model_providers.{n}.env_key={key_env}"))
            .config(format!("model_providers.{n}.wire_api=responses"));
        self.tuning.provider_configs(env, &n)
    }

    /// 选上这个服务商和模型的 `-c`，加上模型设置
    fn select(&self, env: LaunchEnv) -> LaunchEnv {
        let env = env.config(format!("model_provider={}", self.provider_name()));
        let env = match self.remote_default() {
            Some(m) => env.config(format!("model={m}")),
            None => env,
        };
        self.tuning.configs(env)
    }

    fn apply_model_mode(&mut self, native: Option<bool>) {
        self.native_models = native.unwrap_or(self.native_models);
        if self.native_models {
            self.model = None;
            self.models.clear();
        }
    }
}

fn builtin() -> Profile {
    Profile { id: OFFICIAL.into(), name: String::new(), preset: None, provider_id: None, base_url: None, model: None, proxy: Default::default(), native_models: false, models: BTreeMap::new(), tuning: CodexTuning::default(), created_at: String::new() }
}

fn builtin_of(store: &Store) -> Profile {
    Profile {
        name: store.get::<String>(BUILTIN_NAME_KEY).ok().flatten().unwrap_or_default(),
        tuning: store.get::<CodexTuning>(BUILTIN_TUNING_KEY).ok().flatten().unwrap_or_default(),
        ..builtin()
    }
}

fn stored(store: &Store) -> Vec<Profile> {
    store.get::<Vec<Profile>>(LIST_KEY).ok().flatten().unwrap_or_default()
}

/// 本机默认在最前面
pub fn list(store: &Store) -> Vec<Profile> {
    std::iter::once(builtin_of(store)).chain(stored(store)).collect()
}

pub fn get(store: &Store, id: &str) -> Option<Profile> {
    list(store).into_iter().find(|p| p.id == id)
}

pub fn default_id(store: &Store) -> String {
    store.get::<String>(DEFAULT_KEY).ok().flatten().filter(|id| get(store, id).is_some()).unwrap_or_else(|| OFFICIAL.into())
}

pub fn set_default(store: &Store, id: &str) -> Result<(), LocalError> {
    get(store, id).ok_or_else(LocalError::not_found)?;
    store.set(DEFAULT_KEY, &id.to_string())?;
    Ok(())
}

pub fn key_path(home: &Path, id: &str) -> PathBuf {
    home.join("model").join(format!("codex-{id}.key"))
}

pub fn key_set(home: &Path, id: &str) -> bool {
    std::fs::read_to_string(key_path(home, id)).is_ok_and(|s| !s.trim().is_empty())
}

/// 见 `claude_profiles::provider_key`
pub fn provider_key(p: &Profile) -> String {
    match &p.base_url {
        Some(u) => format!("api|{}", u.trim_end_matches('/')),
        None => "openai".into(),
    }
}

/// 见 `claude_profiles::signature`：设置、Key 文件、本机默认登录的账号（`auth.json` 的 `tokens.account_id`，刷新令牌不变）
pub fn signature(home: &Path, p: &Profile) -> String {
    let key = std::fs::metadata(key_path(home, &p.id)).ok().map(|m| format!("{:?}/{}", m.modified().ok(), m.len())).unwrap_or_default();
    let account = if p.is_api() {
        String::new()
    } else {
        let auth = p.home(home).join("auth.json");
        std::fs::read(auth).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).map(|v| {
            // 用 API Key 登录的：Key 换了也算（只存摘要）
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            v["OPENAI_API_KEY"].as_str().unwrap_or("").hash(&mut h);
            format!("{}/{:x}", v["tokens"]["account_id"].as_str().unwrap_or(""), h.finish())
        }).unwrap_or_default()
    };
    // 改名不算
    let mut p = p.clone();
    p.name.clear();
    format!("{}|{key}|{account}", serde_json::to_string(&p).unwrap_or_default())
}

/// 新建或修改时填的
#[derive(Debug, Default, Deserialize)]
pub struct Input {
    pub proxy: Option<crate::model_proxy::Config>,
    pub native_models: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    /// 空字符串表示不指定
    #[serde(default)]
    pub model: Option<String>,
    /// 模型对应（Codex 的模型名 → 服务商的），值为空的去掉
    #[serde(default)]
    pub models: Option<BTreeMap<String, String>>,
    /// 不填沿用已保存的 Key
    #[serde(default)]
    pub api_key: Option<String>,
}

fn clean_name(s: Option<&str>) -> Result<String, LocalError> {
    let name: String = s.unwrap_or("").trim().chars().filter(|c| !c.is_control()).take(NAME_MAX).collect();
    if name.is_empty() {
        return Err(LocalError::invalid("name", "required"));
    }
    Ok(name)
}

fn clean_model(m: Option<&str>) -> Result<Option<String>, LocalError> {
    let m = crate::model::clean_model(m)?;
    if m.as_deref().is_some_and(|m| !crate::model::codex_model_ok(m)) {
        return Err(LocalError::invalid("model", "invalid"));
    }
    Ok(m)
}

/// 最多对应几个
const MAP_MAX: usize = 40;

fn clean_map(m: BTreeMap<String, String>) -> Result<BTreeMap<String, String>, LocalError> {
    let mut out = BTreeMap::new();
    for (k, v) in m {
        let (Some(k), Some(v)) = (clean_model(Some(&k))?, clean_model(Some(&v))?) else { continue };
        if k != v {
            out.insert(k, v);
        }
    }
    if out.len() > MAP_MAX {
        return Err(LocalError::invalid("models", "too_many"));
    }
    Ok(out)
}

fn clean_url(u: &str) -> Result<String, LocalError> {
    let url = u.trim().trim_end_matches('/').to_string();
    crate::model::check_base_url(&url)?;
    Ok(url)
}

fn save_key(home: &Path, id: &str, key: Option<&str>) -> Result<(), LocalError> {
    match key.map(str::trim) {
        Some(k) if !k.is_empty() => {
            if k.len() > 4096 || k.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(LocalError::invalid("api_key", "invalid"));
            }
            let path = key_path(home, id);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            crate::util::write_private(&path, k.as_bytes())?;
            Ok(())
        }
        _ if key_set(home, id) => Ok(()),
        _ => Err(LocalError::new("MODEL_KEY_REQUIRED")),
    }
}

/// 新建第三方接口。`base_url` 由调用方确定（平台推荐的以平台下发的为准，快速配置的以预设为准）。
pub fn add(store: &Store, home: &Path, input: Input) -> Result<Profile, LocalError> {
    create(store, home, Some(input))
}

pub fn add_official(store: &Store, home: &Path) -> Result<Profile, LocalError> {
    create(store, home, None)
}

fn create(store: &Store, home: &Path, input: Option<Input>) -> Result<Profile, LocalError> {
    let mut all = stored(store);
    if all.len() >= MAX_PROFILES {
        return Err(LocalError::invalid("profiles", "too_many"));
    }
    let id = loop {
        // 小写字母和数字：要拼进服务商名和环境变量名
        let id = crate::util::random_id(8).to_ascii_lowercase();
        if all.iter().all(|p| p.id != id) && id != OFFICIAL && id.chars().all(|c| c.is_ascii_alphanumeric()) {
            break id;
        }
    };
    let Some(input) = input else {
        let p = Profile { id, created_at: crate::util::now_rfc3339(), ..builtin() };
        let mut dir = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        std::fs::create_dir_all(home.join("codex-accounts"))?;
        dir.create(p.home(home))?;
        all.push(p.clone());
        store.set(LIST_KEY, &all)?;
        return Ok(p);
    };
    let mut p = Profile {
        proxy: Default::default(), native_models: false,
        id,
        name: clean_name(input.name.as_deref())?,
        preset: input.preset.filter(|s| crate::model_presets::get(s).is_some()),
        provider_id: input.provider_id.filter(|s| !s.is_empty()),
        base_url: Some(clean_url(input.base_url.as_deref().unwrap_or(""))?),
        model: clean_model(input.model.as_deref())?,
        models: clean_map(input.models.unwrap_or_default())?,
        tuning: CodexTuning::default(),
        created_at: crate::util::now_rfc3339(),
    };
    if let Some(proxy) = input.proxy { p.proxy = proxy.clean()?; }
    p.apply_model_mode(input.native_models);
    save_key(home, &p.id, input.api_key.as_deref())?;
    all.push(p.clone());
    store.set(LIST_KEY, &all)?;
    Ok(p)
}

/// 修改：名字、地址（连同来源）、模型、Key。本机默认不能改。
pub fn update(store: &Store, home: &Path, id: &str, input: Input) -> Result<Profile, LocalError> {
    if id == OFFICIAL {
        if let Some(name) = input.name.as_deref() {
            store.set(BUILTIN_NAME_KEY, &clean_name(Some(name)).unwrap_or_default())?;
        }
        return Ok(builtin_of(store));
    }
    let mut all = stored(store);
    let p = all.iter_mut().find(|p| p.id == id).ok_or_else(LocalError::not_found)?;
    if let Some(name) = input.name.as_deref() {
        p.name = clean_name(Some(name))?;
    }
    if p.isolated() {
        let out = p.clone();
        store.set(LIST_KEY, &all)?;
        return Ok(out);
    }
    if let Some(url) = input.base_url.as_deref() {
        p.base_url = Some(clean_url(url)?);
        p.provider_id = input.provider_id.filter(|s| !s.is_empty());
        p.preset = input.preset.filter(|s| crate::model_presets::get(s).is_some());
    }
    if input.model.is_some() {
        p.model = clean_model(input.model.as_deref())?;
    }
    if let Some(m) = input.models {
        p.models = clean_map(m)?;
    }
    if let Some(proxy) = input.proxy { p.proxy = proxy.clean()?; }
    p.apply_model_mode(input.native_models);
    save_key(home, id, input.api_key.as_deref())?;
    let out = p.clone();
    store.set(LIST_KEY, &all)?;
    if !out.proxy.enabled { crate::model_proxy::revoke(&key_path(home, id)); }
    Ok(out)
}

/// 测试用的配置（见 `claude_profiles::draft`）：已保存的改上表单里填的，没保存的按表单新建一个（不存）；返回配置和 Key
pub fn draft(store: &Store, home: &Path, id: Option<&str>, input: Input) -> Result<(Profile, String), LocalError> {
    let mut p = match id {
        Some(id) => get(store, id).filter(Profile::is_api).ok_or_else(LocalError::not_found)?,
        None => builtin(),
    };
    if let Some(url) = input.base_url.as_deref() {
        p.base_url = Some(clean_url(url)?);
    }
    if input.model.is_some() {
        p.model = clean_model(input.model.as_deref())?;
    }
    if let Some(m) = input.models {
        p.models = clean_map(m)?;
    }
    if let Some(proxy) = input.proxy { p.proxy = proxy.clean()?; }
    p.apply_model_mode(input.native_models);
    let key = match input.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => k.to_string(),
        None => id.and_then(|id| std::fs::read_to_string(key_path(home, id)).ok()).map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).ok_or_else(|| LocalError::new("MODEL_KEY_REQUIRED"))?,
    };
    if p.base_url.is_none() {
        return Err(LocalError::invalid("base_url", "required"));
    }
    Ok((p, key))
}

/// 改模型设置（本机默认也能设）。新建、重新启动的会话生效；对话模式下第三方接口的超时要等 app-server 重启
pub fn set_tuning(store: &Store, id: &str, tuning: CodexTuning) -> Result<Profile, LocalError> {
    let tuning = tuning.clean()?;
    if id == OFFICIAL {
        store.set(BUILTIN_TUNING_KEY, &tuning)?;
        return Ok(builtin_of(store));
    }
    let mut all = stored(store);
    let p = all.iter_mut().find(|p| p.id == id).ok_or_else(LocalError::not_found)?;
    p.tuning = tuning;
    let out = p.clone();
    store.set(LIST_KEY, &all)?;
    Ok(out)
}

pub fn remove(store: &Store, home: &Path, id: &str) -> Result<(), LocalError> {
    if id == OFFICIAL {
        return Err(LocalError::invalid("id", "builtin"));
    }
    let mut all = stored(store);
    if let Some(p) = all.iter().find(|p| p.id == id && p.isolated()) {
        // 保留会话历史和工作树，只清理本机登录文件。
        match std::fs::remove_file(p.home(home).join("auth.json")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let before = all.len();
    all.retain(|p| p.id != id);
    if all.len() == before {
        return Err(LocalError::not_found());
    }
    store.set(LIST_KEY, &all)?;
    crate::model_proxy::revoke(&key_path(home, id));
    if store.get::<String>(DEFAULT_KEY).ok().flatten().as_deref() == Some(id) {
        store.remove(DEFAULT_KEY)?;
    }
    match std::fs::remove_file(key_path(home, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub(crate) fn pin_key(instance: &str) -> String {
    format!("instance_codex_profile.{instance}")
}

/// 新建会话时记下用哪个；不指定用当时的默认
pub fn pin(store: &Store, instance: &str, profile: Option<&str>) -> Result<(), LocalError> {
    let id = match profile {
        Some(id) => get(store, id).ok_or_else(|| LocalError::invalid("codex_profile", "not_found"))?.id,
        None => default_id(store),
    };
    store.set(&pin_key(instance), &id)?;
    Ok(())
}

pub fn unpin(store: &Store, instance: &str) {
    let _ = store.remove(&pin_key(instance));
}

pub fn pinned(store: &Store, instance: &str) -> Option<String> {
    store.get::<String>(&pin_key(instance)).ok().flatten()
}

/// 这个会话用的配置：记下的（被删了就用默认），没记下的（容器里的、升级前的）用默认
pub fn for_instance(store: &Store, instance: &str) -> Profile {
    pinned(store, instance).and_then(|id| get(store, &id)).or_else(|| get(store, &default_id(store))).unwrap_or_else(|| builtin_of(store))
}

/// 第三方接口而且 Key 在：能用
pub fn usable(home: &Path, p: &Profile) -> bool {
    p.base_url.as_deref().is_some_and(|u| crate::model::check_base_url(u).is_ok()) && key_set(home, &p.id)
}

/// 终端里直接起的 Codex 用这个配置时的启动环境。本机默认只加模型设置（没设时 None）；第三方接口 Key 不在时 None（按官方方式启动）
pub fn launch_env(home: &Path, p: &Profile) -> Option<LaunchEnv> {
    launch_env_for(home, p, "")
}

pub fn launch_env_for(home: &Path, p: &Profile, scope: &str) -> Option<LaunchEnv> {
    if p.isolated() {
        return Some(p.tuning.configs(p.account_env(home)));
    }
    if !p.is_api() {
        return (!p.tuning.is_empty()).then(|| p.tuning.configs(LaunchEnv::new()));
    }
    if !usable(home, p) {
        return None;
    }
    Some(p.select(p.define(LaunchEnv::new(), TERM_KEY_ENV, home, scope)))
}

/// app-server 的启动环境：所有能用的第三方配置都定义上，各自的 Key 在各自的环境变量里。不选默认服务商：
/// 没指定服务商的会话（本机默认）照常用用户自己的配置。没有第三方配置时 None。
pub fn server_env(store: &Store, home: &Path) -> Option<LaunchEnv> {
    // Proxied routes need per-session credentials. Inject those in thread params.
    let api: Vec<Profile> = stored(store).into_iter().filter(|p| !p.proxy.enabled && usable(home, p)).collect();
    if api.is_empty() {
        return None;
    }
    Some(api.iter().fold(LaunchEnv::new(), |env, p| {
        let k = p.key_env();
        p.define(env, &k, home, "")
    }))
}

/// 其他会话正在运行时不能重启 app-server。只为启动后新增的服务商补上定义，
/// 让 Codex 从本机文件取 Key，避免把 Key 放进 thread 参数和记录里。
pub fn supply_missing_provider(home: &Path, p: &Profile, server_signature: &str, params: &mut Value, scope: &str) {
    let Some(name) = params["modelProvider"].as_str().map(String::from) else { return };
    let (base, path) = p.route(home, scope);
    if server_signature.split(" -c ").any(|part| part == format!("model_providers.{name}.base_url={base}")) {
        return;
    }
    #[cfg(not(windows))]
    let auth = json!({ "command": "/bin/cat", "args": [path] });
    #[cfg(windows)]
    let auth = json!({ "command": "powershell.exe", "args": ["-NoProfile", "-NonInteractive", "-Command",
        format!("Get-Content -Raw -LiteralPath '{}'", path.display().to_string().replace('\'', "''"))] });
    let mut provider = json!({ "name": name, "base_url": base, "wire_api": "responses", "auth": auth });
    if let Some(seconds) = p.tuning.idle_timeout_secs {
        provider["stream_idle_timeout_ms"] = json!(seconds * 1000);
    }
    params["config"]["model_providers"][name] = provider;
}

/// `thread/start`、`thread/resume`、`thread/fork` 要加的参数：第三方接口的服务商和模型，模型设置放在 `config` 里
/// （本机默认只有模型设置，其余用用户自己的配置）
pub fn thread_params(home: &Path, p: &Profile) -> Value {
    let mut v = json!({});
    let ok = usable(home, p);
    if ok {
        v["modelProvider"] = json!(p.provider_name());
        if let Some(m) = p.remote_default() {
            v["model"] = json!(m);
        }
    }
    // Key 不在的第三方接口按官方方式起，它的设置也不加（模型可能对不上）
    if ok || !p.is_api() {
        if let Some(c) = p.tuning.thread_config() {
            v["config"] = c;
        }
    }
    v
}

/// 升级：以前“模型服务商”里给 Codex 选的接口变成一个配置，设为默认；Key 文件挪过去
pub fn migrate(store: &Store, home: &Path) {
    const OLD: &str = "model_provider.codex";
    let Ok(Some(old)) = store.get::<crate::model::Choice>(OLD) else { return };
    let old_key = home.join("model").join("codex.key");
    let key = std::fs::read_to_string(&old_key).ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    if let Some(key) = key {
        let input = Input { proxy: None, native_models: None, name: Some(old.name.clone()), preset: None, provider_id: old.provider_id.clone(), models: None, base_url: Some(old.base_url.clone()), model: old.model.clone(), api_key: Some(key) };
        match add(store, home, input) {
            Ok(p) => {
                let _ = set_default(store, &p.id);
            }
            Err(e) => {
                tracing::warn!(error = ?e, "以前的 Codex 服务商迁移失败");
                return;
            }
        }
    }
    let _ = store.remove(OLD);
    let _ = std::fs::remove_file(old_key);
}

// ---------------- 本机默认账号的登录状态与退出 ----------------

fn email_from_jwt(jwt: &str) -> Option<String> {
    use base64::Engine;
    let payload = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload))
        .ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v["email"].as_str().filter(|s| s.contains('@')).map(String::from)
}

fn parse_login_status(stdout: &str, stderr: &str, success: bool, auth_json: Option<&Value>) -> Value {
    let text = format!("{stdout}\n{stderr}");
    let lower = text.to_ascii_lowercase();
    let logged_in = if lower.contains("not logged in") {
        false
    } else if lower.contains("logged in") {
        true
    } else {
        success && auth_json.is_some_and(|v| v["tokens"]["access_token"].as_str().is_some_and(|s| !s.is_empty()) || v["OPENAI_API_KEY"].as_str().is_some_and(|s| !s.is_empty()))
    };
    let auth_method = if !logged_in {
        None
    } else if lower.contains("api key") {
        Some("api_key")
    } else if lower.contains("chatgpt") {
        Some("chatgpt")
    } else if auth_json.and_then(|v| v["OPENAI_API_KEY"].as_str()).is_some_and(|s| !s.is_empty()) {
        Some("api_key")
    } else {
        Some("chatgpt")
    };
    let email = if logged_in {
        auth_json.and_then(|v| v["tokens"]["id_token"].as_str()).and_then(email_from_jwt)
    } else {
        None
    };
    json!({
        "logged_in": logged_in,
        "auth_method": auth_method,
        "email": email,
    })
}

pub fn local_email(home: &Path, p: &Profile) -> Option<String> {
    let bytes = std::fs::read(p.home(home).join("auth.json")).ok()?;
    let auth: Value = serde_json::from_slice(&bytes).ok()?;
    email_from_jwt(auth["tokens"]["id_token"].as_str()?)
}

/// 新增账号未自定义名称时，在会话选择器显示登录邮箱或短编号。
pub fn display_name(home: &Path, p: &Profile) -> String {
    if !p.isolated() || !p.name.is_empty() {
        return p.name.clone();
    }
    local_email(home, p).unwrap_or_else(|| format!("Codex {}", p.id.chars().take(4).collect::<String>()))
}

/// 从本地 `auth.json` 直接解析登录状态，避免频繁拉起 `codex login status` 子进程。
fn status_from_auth_json(auth_json: &Value) -> Option<Value> {
    let has_oauth = auth_json["tokens"]["access_token"].as_str().is_some_and(|s| !s.is_empty());
    let has_api_key = auth_json["OPENAI_API_KEY"].as_str().is_some_and(|s| !s.is_empty());
    if !has_oauth && !has_api_key {
        return None;
    }
    let auth_method = if has_oauth { "chatgpt" } else { "api_key" };
    let email = if has_oauth {
        auth_json["tokens"]["id_token"].as_str().and_then(email_from_jwt)
    } else {
        None
    };
    Some(json!({
        "logged_in": true,
        "auth_method": auth_method,
        "email": email,
    }))
}

/// 检查所选 Codex 账号的登录状态
pub async fn status(shell: &str, home: &Path, p: &Profile) -> Value {
    let dir = p.home(home);
    let Some(cli) = crate::tools::detect(shell).await.codex else {
        return json!({ "error": "not_installed" });
    };
    let auth_json: Option<Value> = std::fs::read(dir.join("auth.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(v) = auth_json.as_ref().and_then(status_from_auth_json) {
        return v;
    }
    // 独立官方账号固定使用 file 凭据库（cli_auth_credentials_store=file），没有 auth.json 即未登录，无需再起子进程
    if p.isolated() {
        return json!({
            "logged_in": false,
            "auth_method": null,
            "email": null,
        });
    }
    let env = vec![];
    match crate::agents::cli_output(shell, &cli, &["login", "status"], &env, Duration::from_secs(15)).await {
        Ok(out) => parse_login_status(&String::from_utf8_lossy(&out.stdout), &String::from_utf8_lossy(&out.stderr), out.status.success(), auth_json.as_ref()),
        Err(e) => {
            tracing::debug!(error = %e, "codex login status 失败");
            json!({ "error": "failed" })
        }
    }
}

/// 退出所选 Codex 账号登录（调用 `codex logout`）
pub async fn logout(shell: &str, home: &Path, p: &Profile) -> Result<(), LocalError> {
    let dir = p.home(home);
    let env = if p.isolated() { vec![("CODEX_HOME", Some(dir.as_os_str())), ("CODEX_API_KEY", None), ("OPENAI_API_KEY", None)] } else { vec![] };
    let cli = crate::tools::detect(shell).await.codex.ok_or_else(|| LocalError::new("AGENT_NOT_FOUND").with("agent", "codex"))?;
    let out = crate::agents::cli_output(shell, &cli, &["logout"], &env, Duration::from_secs(30))
        .await
        .map_err(|e| LocalError::new("CLI_FAILED").with("detail", e))?;
    if !out.status.success() {
        let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if msg.is_empty() {
            msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        return Err(LocalError::new("CLI_FAILED").with("detail", msg.chars().take(300).collect::<String>()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shells::Family;

    fn tmp_store(tag: &str) -> (PathBuf, Store) {
        let dir = std::env::temp_dir().join(format!("ll-codex-prof-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir.join("t.db")).unwrap();
        (dir, store)
    }

    fn api(store: &Store, dir: &Path, name: &str, model: Option<&str>) -> Profile {
        add(store, dir, Input { name: Some(name.into()), base_url: Some(format!("https://{name}.example.com/v1/")), model: model.map(String::from), api_key: Some("sk-1".into()), ..Default::default() }).unwrap()
    }

    #[test]
    fn native_models_keep_provider_and_clear_overrides() {
        let (dir, store) = tmp_store("native");
        let p = api(&store, &dir, "relay", Some("custom-model"));
        assert!(!get(&store, &p.id).unwrap().native_models);
        let input = Input { native_models: Some(true), models: Some(BTreeMap::from([("gpt-test".into(), "custom-model".into())])), ..Default::default() };
        update(&store, &dir, &p.id, input).unwrap();
        let p = get(&store, &p.id).unwrap();
        assert!(p.native_models);
        assert_eq!(p.remote("gpt-test"), "gpt-test");
        assert_eq!(thread_params(&dir, &p), json!({ "modelProvider": p.provider_name() }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_default_and_pin() {
        let (dir, store) = tmp_store("pin");
        assert_eq!(default_id(&store), OFFICIAL);
        assert!(add(&store, &dir, Input { name: Some("x".into()), base_url: Some("https://x.example.com".into()), ..Default::default() }).is_err(), "要 Key");
        assert!(add(&store, &dir, Input { name: Some("x".into()), base_url: Some("https://x.example.com".into()), model: Some("1.5".into()), api_key: Some("k".into()), ..Default::default() }).is_err(), "模型名要有字母");
        let a = api(&store, &dir, "a", Some("glm-5.3"));
        assert_eq!(a.base_url.as_deref(), Some("https://a.example.com/v1"));
        pin(&store, "i1", None).unwrap();
        set_default(&store, &a.id).unwrap();
        pin(&store, "i2", None).unwrap();
        assert_eq!(for_instance(&store, "i1").id, OFFICIAL);
        assert_eq!(for_instance(&store, "i2").id, a.id);
        assert_eq!(for_instance(&store, "nope").id, a.id);
        let a = update(&store, &dir, &a.id, Input { model: Some(String::new()), ..Default::default() }).unwrap();
        assert_eq!(a.model, None);
        remove(&store, &dir, &a.id).unwrap();
        assert_eq!(default_id(&store), OFFICIAL);
        assert_eq!(for_instance(&store, "i2").id, OFFICIAL);
        assert!(remove(&store, &dir, OFFICIAL).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_and_server_env() {
        let (dir, store) = tmp_store("env");
        assert!(server_env(&store, &dir).is_none());
        assert!(launch_env(&dir, &builtin()).is_none());
        assert_eq!(thread_params(&dir, &builtin()), json!({}));
        let a = api(&store, &dir, "a", Some("glm-5.3"));
        let b = api(&store, &dir, "b", None);
        let n = a.provider_name();
        let cmd = launch_env(&dir, &a).unwrap().wrap("codex", Family::Posix);
        assert!(cmd.starts_with("LOOKLOOK_MODEL_API_KEY=\"$(cat "), "{cmd}");
        assert!(cmd.ends_with(&format!(" codex -c model_providers.{n}.name={n} -c model_providers.{n}.base_url=https://a.example.com/v1 -c model_providers.{n}.env_key=LOOKLOOK_MODEL_API_KEY -c model_providers.{n}.wire_api=responses -c model_provider={n} -c model=glm-5.3")), "{cmd}");
        let server = server_env(&store, &dir).unwrap().wrap("codex app-server", Family::Posix);
        for p in [&a, &b] {
            assert!(server.contains(&format!("{}=\"$(cat ", p.key_env())), "{server}");
            assert!(server.contains(&format!("-c model_providers.{}.env_key={}", p.provider_name(), p.key_env())), "{server}");
        }
        assert!(!server.contains("-c model_provider="), "app-server 不选默认服务商");
        assert_eq!(thread_params(&dir, &a), json!({ "modelProvider": n, "model": "glm-5.3" }));
        std::fs::remove_file(key_path(&dir, &b.id)).unwrap();
        assert!(launch_env(&dir, &b).is_none(), "Key 不在时按官方方式启动");
        assert!(!server_env(&store, &dir).unwrap().wrap("x", Family::Posix).contains(&b.provider_name()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 模型对应：界面上是 Codex 的名字，发出去（thread/start、终端的 -c model=）是服务商的
    #[test]
    fn model_map() {
        let (dir, store) = tmp_store("map");
        let a = api(&store, &dir, "a", Some("gpt-6.1-sol"));
        let map = BTreeMap::from([("gpt-6.1-sol".to_string(), "kimi-k3".to_string()), ("gpt-mini".to_string(), " ".to_string()), ("same".to_string(), "same".to_string())]);
        let a = update(&store, &dir, &a.id, Input { models: Some(map), ..Default::default() }).unwrap();
        assert_eq!(a.models, BTreeMap::from([("gpt-6.1-sol".to_string(), "kimi-k3".to_string())]), "空的、对应到自己的去掉");
        assert_eq!(a.remote("gpt-6.1-sol"), "kimi-k3");
        assert_eq!(a.remote("glm-5"), "glm-5");
        assert_eq!(thread_params(&dir, &a)["model"], "kimi-k3");
        assert!(launch_env(&dir, &a).unwrap().wrap("codex", Family::Posix).ends_with(" -c model=kimi-k3"));
        let bad = BTreeMap::from([("x".to_string(), "a b".to_string())]);
        assert!(update(&store, &dir, &a.id, Input { models: Some(bad), ..Default::default() }).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_rename_and_reset() {
        let (dir, store) = tmp_store("builtin-name");
        let rename = |name: &str| update(&store, &dir, OFFICIAL, Input { name: Some(name.into()), ..Default::default() }).unwrap();
        rename(" Work ");
        assert_eq!(get(&store, OFFICIAL).unwrap().name, "Work");
        let tuning = CodexTuning { context_window: Some(400_000), ..Default::default() };
        assert_eq!(set_tuning(&store, OFFICIAL, tuning.clone()).unwrap().name, "Work");
        assert_eq!(rename("  ").tuning, tuning);
        assert_eq!(get(&store, OFFICIAL).unwrap().name, "");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tuning() {
        let (dir, store) = tmp_store("tune");
        let t = CodexTuning { context_window: Some(400_000), effort: Some("high".into()), idle_timeout_secs: Some(600), ..Default::default() };
        set_tuning(&store, OFFICIAL, t.clone()).unwrap();
        let me = for_instance(&store, "x");
        assert_eq!(me.tuning, t);
        assert_eq!(launch_env(&dir, &me).unwrap().wrap("codex", Family::Posix), " codex -c model_context_window=400000 -c model_reasoning_effort=high");
        assert_eq!(thread_params(&dir, &me), json!({ "config": { "model_context_window": 400000, "model_reasoning_effort": "high" } }));
        let a = api(&store, &dir, "a", Some("glm-5.3"));
        let a = set_tuning(&store, &a.id, t).unwrap();
        let n = a.provider_name();
        let cmd = launch_env(&dir, &a).unwrap().wrap("codex", Family::Posix);
        assert!(cmd.ends_with(&format!("wire_api=responses -c model_providers.{n}.stream_idle_timeout_ms=600000 -c model_provider={n} -c model=glm-5.3 -c model_context_window=400000 -c model_reasoning_effort=high")), "{cmd}");
        assert!(server_env(&store, &dir).unwrap().wrap("x", Family::Posix).contains("stream_idle_timeout_ms=600000"));
        assert_eq!(thread_params(&dir, &a)["config"]["model_reasoning_effort"], "high");
        assert!(set_tuning(&store, &a.id, CodexTuning { verbosity: Some("loud".into()), ..Default::default() }).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_old_choice() {
        let (dir, store) = tmp_store("mig");
        let c = crate::model::Choice { provider_id: None, name: "Old".into(), base_url: "https://old.example.com/v1".into(), model: Some("kimi-k3".into()), selected_at: String::new() };
        store.set("model_provider.codex", &c).unwrap();
        std::fs::create_dir_all(dir.join("model")).unwrap();
        std::fs::write(dir.join("model/codex.key"), "sk-old\n").unwrap();
        migrate(&store, &dir);
        let p = get(&store, &default_id(&store)).unwrap();
        assert_eq!((p.name.as_str(), p.model.as_deref()), ("Old", Some("kimi-k3")));
        assert_eq!(std::fs::read_to_string(key_path(&dir, &p.id)).unwrap(), "sk-old");
        assert!(store.get::<crate::model::Choice>("model_provider.codex").unwrap().is_none());
        assert!(!dir.join("model/codex.key").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolated_codex_accounts_keep_separate_homes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let store = Store::memory().unwrap();
        let a = add_official(&store, home).unwrap();
        let b = add_official(&store, home).unwrap();
        assert_ne!(a.home(home), b.home(home));
        assert!(server_env(&store, home).is_none());
        for p in [&a, &b] {
            let vars = launch_env(home, p).unwrap().resolved();
            assert!(vars.contains(&("CODEX_HOME".into(), p.home(home).display().to_string())));
            std::fs::write(p.home(home).join("auth.json"), "{}").unwrap();
        }
        let renamed = update(&store, home, &a.id, Input { name: Some("Work".into()), ..Default::default() }).unwrap();
        assert_eq!(renamed.home(home), a.home(home));
        assert_eq!(renamed.name, "Work");
        set_default(&store, &a.id).unwrap();
        store.insert_instance(&crate::store::InstanceRow {
            id: "inst-1".into(),
            name: "s1".into(),
            workdir: home.display().to_string(),
            launch: "codex".into(),
            command: String::new(),
            shell: String::new(),
            auto_start: false,
            want_running: false,
            archived_at: None,
            port: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }).unwrap();
        pin(&store, "inst-1", Some(&a.id)).unwrap();
        remove(&store, home, &a.id).unwrap();
        assert_eq!(default_id(&store), OFFICIAL);
        assert_eq!(for_instance(&store, "inst-1").id, OFFICIAL);
        assert!(!a.home(home).join("auth.json").exists());
        assert!(b.home(home).join("auth.json").exists());
    }

    #[test]
    fn status_from_local_auth_json_skips_subprocess() {
        use base64::Engine;
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"email":"u@example.com"}"#);
        let oauth = json!({ "tokens": { "access_token": "tok-1", "id_token": format!("a.{payload}.c") } });
        assert_eq!(
            status_from_auth_json(&oauth),
            Some(json!({ "logged_in": true, "auth_method": "chatgpt", "email": "u@example.com" }))
        );
        assert_eq!(
            status_from_auth_json(&json!({ "OPENAI_API_KEY": "sk-test" })),
            Some(json!({ "logged_in": true, "auth_method": "api_key", "email": null }))
        );
        assert_eq!(status_from_auth_json(&json!({})), None);
    }

    #[test]
    fn parse_codex_login_status() {
        let logged = parse_login_status("Logged in using ChatGPT\n", "", true, None);
        assert_eq!(logged["logged_in"], true);
        assert_eq!(logged["auth_method"], "chatgpt");

        let api = parse_login_status("Logged in using an API key\n", "", true, None);
        assert_eq!(api["logged_in"], true);
        assert_eq!(api["auth_method"], "api_key");

        let out = parse_login_status("", "Not logged in\n", false, None);
        assert_eq!(out["logged_in"], false);
        assert!(out["auth_method"].is_null());
    }
}

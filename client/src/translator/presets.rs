//! 出口 IP 国家 → 目标语言映射表与常见 OpenAI Responses 兼容供应商快捷预设。

use serde::{Deserialize, Serialize};

/// 出口国家映射解析结果
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EgressLanguageResolution {
    /// 解析出的目标语言 BCP-47 短码（如 `en`, `ja`, `ko`, `de`, `fr`）
    pub lang: String,
    /// 检测到的国家/地区码（如 `US`, `JP`, `CN`），未知时为 `None`
    pub country_code: Option<String>,
    /// 兼容旧客户端，语言选择不再产生地区警告
    pub region_warning: bool,
    /// IP 尚未探活完成或探活失败，暂用上次缓存或默认 `en`
    pub ip_pending: bool,
    /// 是否命中多语言国家默认规则（SG/CH/BE/IN/MY/LU）
    pub multilingual_default: bool,
}

// Generated offline by scripts/translator-languages.cjs from CLDR and ISO data.
#[derive(Debug, Serialize, Deserialize)]
pub struct LanguageOption {
    pub code: String,
    pub native_name: String,
    pub zh_name: String,
    pub en_name: String,
    pub regions: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Region {
    pub alpha3: String,
    pub zh: String,
    pub en: String,
    pub primary: String,
}

pub type Regions = std::collections::BTreeMap<String, Region>;

#[derive(Deserialize)]
pub struct Catalog {
    pub languages: Vec<LanguageOption>,
    pub regions: Regions,
}

pub static CATALOG: std::sync::LazyLock<Catalog> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("languages.json")).expect("invalid translation catalog")
});

pub fn language_english_name(code: &str) -> &'static str {
    let norm = code.trim();
    for opt in &CATALOG.languages {
        if opt.code.eq_ignore_ascii_case(norm) {
            return &opt.en_name;
        }
    }
    "English"
}

pub fn normalize_lang_code(code: &str) -> String {
    let normalized = code.trim().replace('_', "-").to_ascii_lowercase();
    let norm = normalized.as_str();
    if norm.starts_with("zh-") {
        return if matches!(norm.split('-').nth(1), Some("tw" | "hk" | "mo" | "hant")) {
            "zh-TW".into()
        } else { "zh-CN".into() };
    }
    if norm == "zh" { return "zh-CN".into(); }
    for opt in &CATALOG.languages {
        if opt.code.eq_ignore_ascii_case(norm) {
            return opt.code.to_string();
        }
    }
    // 兼容带区域子标签的 BCP-47（如 ja-JP -> ja、de-DE -> de、en-GB -> en）
    if let Some(primary) = norm.split(['-', '_']).next() {
        if !primary.is_empty() && primary.len() < norm.len() {
            for opt in &CATALOG.languages {
                if opt.code.eq_ignore_ascii_case(primary) {
                    return opt.code.to_string();
                }
            }
        }
    }
    "en".to_string()
}

/// 确定性出口国家 → 主语言映射
pub fn resolve_egress_language(
    live_country: Option<&str>,
    cached_country: Option<&str>,
) -> EgressLanguageResolution {
    let (country, ip_pending) = match live_country.map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()) {
        Some(c) => (Some(c), false),
        None => match cached_country.map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()) {
            Some(c) => (Some(c), true),
            None => (None, true),
        },
    };

    let Some(cc) = country else {
        return EgressLanguageResolution {
            lang: "en".into(),
            country_code: None,
            region_warning: false,
            ip_pending: true,
            multilingual_default: false,
        };
    };

    let lang = CATALOG.regions.get(&cc).map(|r|r.primary.as_str()).unwrap_or("en");
    let multilingual_default = matches!(cc.as_str(), "SG" | "CH" | "BE" | "IN" | "MY" | "LU" | "PH");
    EgressLanguageResolution {
        lang: lang.into(),
        country_code: Some(cc),
        region_warning: false,
        ip_pending,
        multilingual_default,
    }
}

/// OpenAI Responses API 兼容供应商快捷预设
#[derive(Debug, Clone, Copy, Serialize)]
pub struct TranslatorPreset {
    pub id: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    /// `chatgpt_oauth` | `api_key`
    pub auth_mode: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub suggested_models: &'static [&'static str],
    pub supports_reasoning_minimal: bool,
    pub doc_url: &'static str,
}

pub const TRANSLATOR_PRESETS: &[TranslatorPreset] = &[
    TranslatorPreset {
        id: "chatgpt_oauth",
        name_zh: "ChatGPT 订阅 (OAuth)",
        name_en: "ChatGPT Subscription (OAuth)",
        auth_mode: "chatgpt_oauth",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-5.4-mini",
        suggested_models: &[],
        supports_reasoning_minimal: true,
        doc_url: "https://chatgpt.com/",
    },
    TranslatorPreset {
        id: "openai",
        name_zh: "OpenAI 官方 (Responses API)",
        name_en: "OpenAI Official (Responses API)",
        auth_mode: "api_key",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4.1-mini",
        suggested_models: &["gpt-4.1-mini", "gpt-4.1-nano", "gpt-5.4-mini", "gpt-4o-mini"],
        supports_reasoning_minimal: true,
        doc_url: "https://platform.openai.com/api-keys",
    },
    TranslatorPreset {
        id: "openrouter",
        name_zh: "OpenRouter",
        name_en: "OpenRouter",
        auth_mode: "api_key",
        base_url: "https://openrouter.ai/api/v1",
        default_model: "openai/gpt-4.1-mini",
        suggested_models: &["openai/gpt-4.1-mini", "openai/gpt-4.1-nano", "google/gemini-2.5-flash"],
        supports_reasoning_minimal: false,
        doc_url: "https://openrouter.ai/keys",
    },
    TranslatorPreset {
        id: "bailian",
        name_zh: "阿里云百炼",
        name_en: "Alibaba Bailian (DashScope)",
        auth_mode: "api_key",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        default_model: "qwen3.8-flash",
        suggested_models: &["qwen3.8-flash", "qwen-turbo-latest", "qwen3.8-max"],
        supports_reasoning_minimal: false,
        doc_url: "https://bailian.console.aliyun.com/",
    },
    TranslatorPreset {
        id: "ark",
        name_zh: "火山方舟（豆包）",
        name_en: "Volcengine Ark (Doubao)",
        auth_mode: "api_key",
        base_url: "https://ark.cn-beijing.volces.com/api/v3",
        default_model: "doubao-seed-2-1-turbo-260628",
        suggested_models: &["doubao-seed-2-1-turbo-260628", "doubao-seed-2-1-pro-260628"],
        supports_reasoning_minimal: false,
        doc_url: "https://console.volcengine.com/ark",
    },
    TranslatorPreset {
        id: "zhipu",
        name_zh: "智谱 GLM",
        name_en: "Zhipu GLM",
        auth_mode: "api_key",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        default_model: "glm-5.3-flash",
        suggested_models: &["glm-5.3-flash", "glm-5.3"],
        supports_reasoning_minimal: false,
        doc_url: "https://open.bigmodel.cn/",
    },
    TranslatorPreset {
        id: "zhipu-coding",
        name_zh: "智谱 GLM Coding Plan",
        name_en: "Zhipu GLM Coding Plan",
        auth_mode: "api_key",
        base_url: "https://open.bigmodel.cn/api/coding/paas/v4",
        default_model: "glm-5.3-flash",
        suggested_models: &["glm-5.3-flash", "glm-5.3"],
        supports_reasoning_minimal: false,
        doc_url: "https://open.bigmodel.cn/",
    },
    TranslatorPreset {
        id: "kimi",
        name_zh: "Kimi (Moonshot)",
        name_en: "Kimi (Moonshot)",
        auth_mode: "api_key",
        base_url: "https://api.moonshot.cn/v1",
        default_model: "kimi-k2.6",
        suggested_models: &["kimi-k2.6", "kimi-k3.1-pro"],
        supports_reasoning_minimal: false,
        doc_url: "https://platform.moonshot.cn/",
    },
    TranslatorPreset {
        id: "xai",
        name_zh: "xAI (Grok)",
        name_en: "xAI (Grok)",
        auth_mode: "api_key",
        base_url: "https://api.x.ai/v1",
        default_model: "grok-3-mini-fast",
        suggested_models: &["grok-3-mini-fast", "grok-3-mini"],
        supports_reasoning_minimal: false,
        doc_url: "https://console.x.ai/",
    },
    TranslatorPreset {
        id: "custom",
        name_zh: "自定义 OpenAI Responses API",
        name_en: "Custom OpenAI Responses API",
        auth_mode: "api_key",
        base_url: "",
        default_model: "",
        suggested_models: &[],
        supports_reasoning_minimal: false,
        doc_url: "",
    },
];

pub fn find_preset(id: &str) -> Option<&'static TranslatorPreset> {
    TRANSLATOR_PRESETS.iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_country_tiers_accurately() {
        let jp = resolve_egress_language(Some("jp"), None);
        assert_eq!(jp.lang, "ja");
        assert!(!jp.region_warning);
        assert!(!jp.ip_pending);

        let cn = resolve_egress_language(Some("CN"), None);
        assert_eq!(cn.lang, "zh-CN");
        assert!(!cn.region_warning);

        let hk = resolve_egress_language(Some("HK"), None);
        assert_eq!(hk.lang, "zh-TW");
        assert!(!hk.region_warning);

        for cc in ["TW","HK","MO"] {
            assert_eq!(resolve_egress_language(None,Some(cc)).lang,"zh-TW");
        }
        assert!(CATALOG.regions.len() >= 249);
        for lang in &CATALOG.languages {
            assert_eq!(normalize_lang_code(&lang.code),lang.code);
            assert_eq!(language_english_name(&lang.code),lang.en_name);
        }
        for region in CATALOG.regions.values() {
            assert_eq!(normalize_lang_code(&region.primary),region.primary);
        }
        let sg = resolve_egress_language(Some("SG"), None);
        assert_eq!(sg.lang, "en");
        assert!(sg.multilingual_default);

        let pending = resolve_egress_language(None, Some("DE"));
        assert_eq!(pending.lang, "de");
        assert!(pending.ip_pending);

        let unknown = resolve_egress_language(None, None);
        assert_eq!(unknown.lang, "en");
        assert!(unknown.ip_pending);
    }

    #[test]
    fn normalizes_lang_codes() {
        assert_eq!(normalize_lang_code("EN-US"), "en");
        assert_eq!(normalize_lang_code("zh_cn"), "zh-CN");
        assert_eq!(normalize_lang_code("zh-tw"), "zh-TW");
        assert_eq!(normalize_lang_code("ja-JP"), "ja");
        assert_eq!(normalize_lang_code("  "), "en");
        assert_eq!(normalize_lang_code("unknown-xyz"), "en");
    }
}

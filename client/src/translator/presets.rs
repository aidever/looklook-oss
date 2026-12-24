//! 出口 IP 国家 → 目标语言映射表与常见 OpenAI Responses 兼容供应商快捷预设。

use serde::{Deserialize, Serialize};

/// 出口国家映射解析结果
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EgressLanguageResolution {
    /// 解析出的目标语言 BCP-47 短码（如 `en`, `ja`, `ko`, `de`, `fr`）
    pub lang: String,
    /// 检测到的国家/地区码（如 `US`, `JP`, `CN`），未知时为 `None`
    pub country_code: Option<String>,
    /// 命中 CN/HK/MO/TW 等中文/受限地区：已自动回退为 `en`，提醒用户检查代理节点
    pub region_warning: bool,
    /// IP 尚未探活完成或探活失败，暂用上次缓存或默认 `en`
    pub ip_pending: bool,
    /// 是否命中多语言国家默认规则（SG/CH/BE/IN/MY/LU）
    pub multilingual_default: bool,
}

/// 语言元信息
#[derive(Debug, Clone, Copy, Serialize)]
pub struct LanguageOption {
    pub code: &'static str,
    pub native_name: &'static str,
    pub zh_name: &'static str,
    pub en_name: &'static str,
}

pub const SUPPORTED_LANGUAGES: &[LanguageOption] = &[
    LanguageOption { code: "en", native_name: "English", zh_name: "英语", en_name: "English" },
    LanguageOption { code: "ja", native_name: "日本語", zh_name: "日语", en_name: "Japanese" },
    LanguageOption { code: "ko", native_name: "한국어", zh_name: "韩语", en_name: "Korean" },
    LanguageOption { code: "de", native_name: "Deutsch", zh_name: "德语", en_name: "German" },
    LanguageOption { code: "fr", native_name: "Français", zh_name: "法语", en_name: "French" },
    LanguageOption { code: "es", native_name: "Español", zh_name: "西班牙语", en_name: "Spanish" },
    LanguageOption { code: "it", native_name: "Italiano", zh_name: "意大利语", en_name: "Italian" },
    LanguageOption { code: "pt", native_name: "Português", zh_name: "葡萄牙语", en_name: "Portuguese" },
    LanguageOption { code: "nl", native_name: "Nederlands", zh_name: "荷兰语", en_name: "Dutch" },
    LanguageOption { code: "sv", native_name: "Svenska", zh_name: "瑞典语", en_name: "Swedish" },
    LanguageOption { code: "nb", native_name: "Norsk", zh_name: "挪威语", en_name: "Norwegian" },
    LanguageOption { code: "da", native_name: "Dansk", zh_name: "丹麦语", en_name: "Danish" },
    LanguageOption { code: "fi", native_name: "Suomi", zh_name: "芬兰语", en_name: "Finnish" },
    LanguageOption { code: "pl", native_name: "Polski", zh_name: "波兰语", en_name: "Polish" },
    LanguageOption { code: "ru", native_name: "Русский", zh_name: "俄语", en_name: "Russian" },
    LanguageOption { code: "tr", native_name: "Türkçe", zh_name: "土耳其语", en_name: "Turkish" },
    LanguageOption { code: "th", native_name: "ไทย", zh_name: "泰语", en_name: "Thai" },
    LanguageOption { code: "vi", native_name: "Tiếng Việt", zh_name: "越南语", en_name: "Vietnamese" },
    LanguageOption { code: "id", native_name: "Bahasa Indonesia", zh_name: "印尼语", en_name: "Indonesian" },
    LanguageOption { code: "zh-CN", native_name: "简体中文", zh_name: "简体中文", en_name: "Simplified Chinese" },
    LanguageOption { code: "zh-TW", native_name: "繁體中文", zh_name: "繁体中文", en_name: "Traditional Chinese" },
];

pub fn language_english_name(code: &str) -> &'static str {
    let norm = code.trim();
    for opt in SUPPORTED_LANGUAGES {
        if opt.code.eq_ignore_ascii_case(norm) {
            return opt.en_name;
        }
    }
    "English"
}

pub fn normalize_lang_code(code: &str) -> String {
    let norm = code.trim();
    if norm.eq_ignore_ascii_case("zh") || norm.eq_ignore_ascii_case("zh-hans") || norm.eq_ignore_ascii_case("zh_cn") {
        return "zh-CN".to_string();
    }
    if norm.eq_ignore_ascii_case("zh-hant") || norm.eq_ignore_ascii_case("zh_tw") || norm.eq_ignore_ascii_case("zh-hk") {
        return "zh-TW".to_string();
    }
    for opt in SUPPORTED_LANGUAGES {
        if opt.code.eq_ignore_ascii_case(norm) {
            return opt.code.to_string();
        }
    }
    // 兼容带区域子标签的 BCP-47（如 ja-JP -> ja、de-DE -> de、en-GB -> en）
    if let Some(primary) = norm.split(['-', '_']).next() {
        if !primary.is_empty() && primary.len() < norm.len() {
            for opt in SUPPORTED_LANGUAGES {
                if opt.code.eq_ignore_ascii_case(primary) {
                    return opt.code.to_string();
                }
            }
        }
    }
    "en".to_string()
}

/// 确定性出口国家 → 主语言映射（Tier 1-4）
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

    // Tier 3: 中文/受限地区绝不翻回中文，统一安全回退至英语并提示检查代理节点
    if matches!(cc.as_str(), "CN" | "HK" | "MO" | "TW") {
        return EgressLanguageResolution {
            lang: "en".into(),
            country_code: Some(cc),
            region_warning: true,
            ip_pending,
            multilingual_default: false,
        };
    }

    // Tier 2: 多语言枢纽地区默认英语
    if matches!(cc.as_str(), "SG" | "CH" | "BE" | "IN" | "MY" | "LU" | "PH") {
        return EgressLanguageResolution {
            lang: "en".into(),
            country_code: Some(cc),
            region_warning: false,
            ip_pending,
            multilingual_default: true,
        };
    }

    // Tier 1: 单一主语言国家
    let lang = match cc.as_str() {
        "US" | "GB" | "AU" | "NZ" | "IE" | "CA" | "ZA" => "en",
        "JP" => "ja",
        "KR" => "ko",
        "DE" | "AT" => "de",
        "FR" => "fr",
        "ES" | "MX" | "AR" | "CO" | "CL" | "PE" => "es",
        "IT" => "it",
        "PT" | "BR" => "pt",
        "NL" => "nl",
        "SE" => "sv",
        "NO" => "nb",
        "DK" => "da",
        "FI" => "fi",
        "PL" => "pl",
        "RU" => "ru",
        "TR" => "tr",
        "TH" => "th",
        "VN" => "vi",
        "ID" => "id",
        _ => "en",
    };

    EgressLanguageResolution {
        lang: lang.into(),
        country_code: Some(cc),
        region_warning: false,
        ip_pending,
        multilingual_default: false,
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
        base_url: "https://chatgpt.com/backend-api/codex",
        default_model: "gpt-5.4-mini",
        suggested_models: &["gpt-5.4-mini", "gpt-5.3-codex", "gpt-5.2-codex", "gpt-5.1-codex-mini"],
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
        assert_eq!(cn.lang, "en");
        assert!(cn.region_warning);

        let hk = resolve_egress_language(Some("HK"), None);
        assert_eq!(hk.lang, "en");
        assert!(hk.region_warning);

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

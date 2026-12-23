use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiProtocol {
    OpenAi,
    OpenAiResponses,
    Anthropic,
    Gemini,
}

impl AiProtocol {
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAi | Self::OpenAiResponses => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI 兼容",
            Self::OpenAiResponses => "OpenAI Responses",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Google Gemini",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Currency {
    Cny,
    Usd,
}

impl Currency {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Cny => "¥",
            Self::Usd => "$",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ModelPricing {
    /// Price per 1M input tokens (in provider currency)
    pub input_per_million: f64,
    /// Price per 1M cache-read tokens (in provider currency)
    pub cache_read_per_million: f64,
    /// Price per 1M output tokens (in provider currency)
    pub output_per_million: f64,
}

impl Default for ModelPricing {
    fn default() -> Self {
        Self {
            input_per_million: 2.0,
            cache_read_per_million: 0.2,
            output_per_million: 8.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    #[default]
    Auto,
    Off,
    Low,
    Medium,
    High,
    XHigh,
}

impl ReasoningEffort {
    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::Off,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Off => "关闭",
            Self::Low => "低",
            Self::Medium => "中",
            Self::High => "高",
            Self::XHigh => "极高",
        }
    }

    pub fn from_config_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" | "minimal" => Self::Off,
            "low" => Self::Low,
            "medium" | "med" => Self::Medium,
            "high" => Self::High,
            "xhigh" | "very_high" | "max" => Self::XHigh,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub protocol: AiProtocol,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub available_models: Vec<String>,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
    pub currency: Currency,
    pub pricing: ModelPricing,
    /// User-defined local budget (`0` or `None` means unlimited).
    pub budget_limit: Option<f64>,
    /// Whether this provider exposes a known balance query endpoint (e.g., DeepSeek/OpenRouter).
    pub supports_remote_balance: bool,
}

pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub protocol: AiProtocol,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub models: &'static [&'static str],
    pub currency: Currency,
    pub pricing: ModelPricing,
    pub supports_remote_balance: bool,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "deepseek",
        name: "DeepSeek",
        protocol: AiProtocol::OpenAi,
        base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        models: &["deepseek-chat", "deepseek-reasoner"],
        currency: Currency::Cny,
        pricing: ModelPricing {
            input_per_million: 2.0,
            cache_read_per_million: 0.2,
            output_per_million: 3.0,
        },
        supports_remote_balance: true,
    },
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        protocol: AiProtocol::OpenAi,
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4.1-mini",
        models: &["gpt-4.1-mini", "gpt-4.1", "gpt-4o-mini", "gpt-4o", "o4-mini"],
        currency: Currency::Usd,
        pricing: ModelPricing {
            input_per_million: 0.4,
            cache_read_per_million: 0.1,
            output_per_million: 1.6,
        },
        supports_remote_balance: false,
    },
    ProviderPreset {
        id: "anthropic",
        name: "Anthropic Claude",
        protocol: AiProtocol::Anthropic,
        base_url: "https://api.anthropic.com/v1",
        default_model: "claude-sonnet-4-20250514",
        models: &[
            "claude-sonnet-4-20250514",
            "claude-3-7-sonnet-latest",
            "claude-3-5-haiku-latest",
        ],
        currency: Currency::Usd,
        pricing: ModelPricing {
            input_per_million: 3.0,
            cache_read_per_million: 0.3,
            output_per_million: 15.0,
        },
        supports_remote_balance: false,
    },
    ProviderPreset {
        id: "gemini",
        name: "Google Gemini",
        protocol: AiProtocol::Gemini,
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        default_model: "gemini-2.5-flash",
        models: &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-2.0-flash"],
        currency: Currency::Usd,
        pricing: ModelPricing {
            input_per_million: 0.3,
            cache_read_per_million: 0.075,
            output_per_million: 2.5,
        },
        supports_remote_balance: false,
    },
    ProviderPreset {
        id: "siliconflow",
        name: "硅基流动",
        protocol: AiProtocol::OpenAi,
        base_url: "https://api.siliconflow.cn/v1",
        default_model: "Qwen/Qwen2.5-72B-Instruct",
        models: &[
            "Qwen/Qwen2.5-72B-Instruct",
            "deepseek-ai/DeepSeek-V3",
            "deepseek-ai/DeepSeek-R1",
        ],
        currency: Currency::Cny,
        pricing: ModelPricing {
            input_per_million: 4.13,
            cache_read_per_million: 1.0,
            output_per_million: 4.13,
        },
        supports_remote_balance: true,
    },
    ProviderPreset {
        id: "openrouter",
        name: "OpenRouter",
        protocol: AiProtocol::OpenAi,
        base_url: "https://openrouter.ai/api/v1",
        default_model: "anthropic/claude-sonnet-4",
        models: &[
            "anthropic/claude-sonnet-4",
            "openai/gpt-4.1-mini",
            "google/gemini-2.5-flash",
            "deepseek/deepseek-chat-v3-0324",
        ],
        currency: Currency::Usd,
        pricing: ModelPricing {
            input_per_million: 3.0,
            cache_read_per_million: 0.3,
            output_per_million: 15.0,
        },
        supports_remote_balance: true,
    },
];

impl ProviderConfig {
    pub fn from_preset(preset: &ProviderPreset) -> Self {
        Self {
            id: preset.id.to_string(),
            name: preset.name.to_string(),
            protocol: preset.protocol,
            base_url: preset.base_url.to_string(),
            model: preset.default_model.to_string(),
            available_models: preset.models.iter().map(|s| s.to_string()).collect(),
            reasoning_effort: ReasoningEffort::Auto,
            currency: preset.currency,
            pricing: preset.pricing,
            budget_limit: Some(0.0), // 0 = unlimited by default
            supports_remote_balance: preset.supports_remote_balance,
        }
    }
}

pub fn validate_endpoint(
    protocol: AiProtocol,
    base_url: &str,
    api_key: &str,
) -> Result<String, String> {
    let raw = if base_url.trim().is_empty() {
        protocol.default_base_url()
    } else {
        base_url.trim()
    };
    if raw.len() > 512 || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("API 地址包含非法字符或过长".into());
    }
    if raw.contains('?') || raw.contains('#') {
        return Err("API 地址不能包含查询参数或锚点".into());
    }
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .ok_or_else(|| "API 地址必须以 http:// 或 https:// 开头".to_string())?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("API 地址域名不合法或内嵌了凭据".into());
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_loopback = host == "localhost" || host == "127.0.0.1" || host == "[::1]";

    let clean_key = api_key.trim();
    if clean_key.chars().any(|c| c.is_control()) {
        return Err("API Key 包含非法控制字符".into());
    }
    if !is_loopback && clean_key.is_empty() {
        return Err("远程 API 端点必须填写 API Key".into());
    }
    Ok(raw.trim_end_matches('/').to_string())
}

pub fn sanitize_error_text(raw: &str, api_key: &str) -> String {
    let key = api_key.trim();
    let mut msg = raw.replace(['\r', '\n'], " ");
    if key.len() >= 4 {
        msg = msg.replace(key, "[REDACTED]");
    }
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        "请求失败".to_string()
    } else if trimmed.chars().count() > 400 {
        trimmed.chars().take(400).collect()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_validation_and_redaction() {
        assert!(
            validate_endpoint(AiProtocol::OpenAi, "https://api.deepseek.com/v1/", "sk-test123")
                .is_ok()
        );
        assert!(validate_endpoint(AiProtocol::OpenAi, "http://127.0.0.1:11434/v1", "").is_ok());
        assert!(validate_endpoint(AiProtocol::OpenAi, "https://api.openai.com/v1", "").is_err());
        assert!(
            validate_endpoint(
                AiProtocol::OpenAi,
                "https://user:pass@api.openai.com/v1",
                "sk-1"
            )
            .is_err()
        );

        let sanitized = sanitize_error_text("auth failed for key sk-secret-9999!", "sk-secret-9999");
        assert!(!sanitized.contains("sk-secret-9999"));
        assert!(sanitized.contains("[REDACTED]"));
    }
}

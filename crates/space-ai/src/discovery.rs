//! Read-only discovery of existing local AI provider configurations on Windows:
//! 1. Agy Powertools (`%USERPROFILE%\.gemini\antigravity\plugin_data\agy-powertools\ai-providers.json`)
//! 2. Claude Code (`%USERPROFILE%\.claude\settings.json`)
//! 3. Codex CLI (`%USERPROFILE%\.codex\auth.json` + `config.toml`)
//! 4. OpenCode (`%USERPROFILE%\.config\opencode\opencode.json`)
//! 5. Standard environment variables (`DEEPSEEK_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, etc.)
//!
//! External files are strictly read-only and never modified.

use crate::provider::{AiProtocol, Currency, ModelPricing, PROVIDER_PRESETS, ProviderConfig};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct DiscoveredProvider {
    pub source_label: String,
    pub config: ProviderConfig,
    pub api_key: String,
}

fn user_home() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

pub fn discover_local_providers() -> Vec<DiscoveredProvider> {
    let mut found = Vec::new();
    if let Some(home) = user_home() {
        // 1. Agy Powertools
        let pt_path = home
            .join(".gemini")
            .join("antigravity")
            .join("plugin_data")
            .join("agy-powertools")
            .join("ai-providers.json");
        if let Ok(raw) = fs::read_to_string(&pt_path) {
            found.extend(parse_powertools_providers(&raw));
        }

        // 2. Claude Code
        let claude_path = home.join(".claude").join("settings.json");
        if let Ok(raw) = fs::read_to_string(&claude_path) {
            if let Some(item) = parse_claude_settings(&raw) {
                found.push(item);
            }
        }

        // 3. Codex CLI
        let codex_dir = home.join(".codex");
        if let Some(item) = load_codex_provider(&codex_dir) {
            found.push(item);
        }

        // 4. OpenCode
        let oc_candidates = [
            home.join(".config").join("opencode").join("opencode.json"),
            home.join(".config").join("opencode").join("config.json"),
        ];
        for p in oc_candidates {
            if let Ok(raw) = fs::read_to_string(&p) {
                found.extend(parse_opencode_config(&raw));
            }
        }
    }

    // 5. Environment variables
    found.extend(discover_env_providers());

    // Deduplicate by (base_url, model, key_tail) while preserving discovery priority.
    let mut deduped: Vec<DiscoveredProvider> = Vec::new();
    for item in found {
        let dup = deduped.iter().any(|e| {
            e.config.base_url.eq_ignore_ascii_case(&item.config.base_url)
                && e.config.model == item.config.model
                && e.api_key == item.api_key
        });
        if !dup {
            deduped.push(item);
        }
    }
    deduped
}

fn infer_currency_and_pricing(
    protocol: AiProtocol,
    base_url: &str,
) -> (Currency, ModelPricing, bool) {
    let lower = base_url.to_ascii_lowercase();
    for preset in PROVIDER_PRESETS {
        if lower.contains("deepseek.com") && preset.id == "deepseek" {
            return (preset.currency, preset.pricing, preset.supports_remote_balance);
        }
        if lower.contains("siliconflow") && preset.id == "siliconflow" {
            return (preset.currency, preset.pricing, preset.supports_remote_balance);
        }
        if lower.contains("openrouter.ai") && preset.id == "openrouter" {
            return (preset.currency, preset.pricing, preset.supports_remote_balance);
        }
        if lower.contains("anthropic.com") && preset.id == "anthropic" {
            return (preset.currency, preset.pricing, preset.supports_remote_balance);
        }
        if lower.contains("googleapis.com") && preset.id == "gemini" {
            return (preset.currency, preset.pricing, preset.supports_remote_balance);
        }
    }
    match protocol {
        AiProtocol::Anthropic => (
            Currency::Usd,
            PROVIDER_PRESETS[2].pricing,
            false,
        ),
        AiProtocol::Gemini => (
            Currency::Usd,
            PROVIDER_PRESETS[3].pricing,
            false,
        ),
        _ => (Currency::Usd, ModelPricing::default(), false),
    }
}

pub fn parse_powertools_providers(raw: &str) -> Vec<DiscoveredProvider> {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let arr = v
        .as_array()
        .or_else(|| v["providers"].as_array());
    let Some(list) = arr else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in list {
        let name = entry["name"].as_str().unwrap_or("").trim();
        let proto_str = entry["protocol"]
            .as_str()
            .or_else(|| entry["provider"].as_str())
            .unwrap_or("openai")
            .trim()
            .to_ascii_lowercase();
        let protocol = match proto_str.as_str() {
            "openai" => AiProtocol::OpenAi,
            "openai-responses" => AiProtocol::OpenAiResponses,
            "anthropic" => AiProtocol::Anthropic,
            "gemini" => AiProtocol::Gemini,
            _ => continue,
        };
        let base_url = entry["baseUrl"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| protocol.default_base_url())
            .trim_end_matches('/')
            .to_string();
        let api_key = entry["apiKey"].as_str().unwrap_or("").trim().to_string();
        let is_local = base_url.contains("localhost") || base_url.contains("127.0.0.1");
        if api_key.is_empty() && !is_local {
            continue;
        }
        let model = entry["models"]
            .as_array()
            .and_then(|m| m.first())
            .and_then(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_model_for(protocol, &base_url))
            .to_string();

        let (currency, pricing, supports_remote_balance) =
            infer_currency_and_pricing(protocol, &base_url);
        let display = if name.is_empty() {
            protocol.display_name().to_string()
        } else {
            name.to_string()
        };
        let id = entry["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("powertools")
            .to_string();

        out.push(DiscoveredProvider {
            source_label: format!("Powertools · {display}"),
            config: ProviderConfig {
                id,
                name: display,
                protocol,
                base_url,
                model,
                currency,
                pricing,
                budget_limit: Some(if currency == Currency::Cny { 50.0 } else { 20.0 }),
                supports_remote_balance,
            },
            api_key,
        });
    }
    out
}

pub fn parse_claude_settings(raw: &str) -> Option<DiscoveredProvider> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let env = v.get("env")?;
    let api_key = env["ANTHROPIC_AUTH_TOKEN"]
        .as_str()
        .or_else(|| env["ANTHROPIC_API_KEY"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let mut base_url = env["ANTHROPIC_BASE_URL"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(AiProtocol::Anthropic.default_base_url())
        .trim_end_matches('/')
        .to_string();
    if !base_url.ends_with("/v1") && !base_url.contains("/v1/") {
        base_url.push_str("/v1");
    }

    let model = v["model"]
        .as_str()
        .or_else(|| env["ANTHROPIC_MODEL"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("claude-sonnet-4-20250514")
        .to_string();

    let (currency, pricing, supports_remote_balance) =
        infer_currency_and_pricing(AiProtocol::Anthropic, &base_url);

    Some(DiscoveredProvider {
        source_label: "Claude Code".into(),
        config: ProviderConfig {
            id: "claude-code".into(),
            name: "Claude Code".into(),
            protocol: AiProtocol::Anthropic,
            base_url,
            model,
            currency,
            pricing,
            budget_limit: Some(20.0),
            supports_remote_balance,
        },
        api_key,
    })
}

fn load_codex_provider(codex_dir: &Path) -> Option<DiscoveredProvider> {
    let auth_raw = fs::read_to_string(codex_dir.join("auth.json")).ok()?;
    let auth: Value = serde_json::from_str(&auth_raw).ok()?;
    let api_key = auth["OPENAI_API_KEY"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let mut base_url = AiProtocol::OpenAi.default_base_url().to_string();
    let mut model = "gpt-4.1-mini".to_string();
    if let Ok(toml_raw) = fs::read_to_string(codex_dir.join("config.toml")) {
        for line in toml_raw.lines() {
            let trimmed = line.trim();
            if let Some(val) = extract_toml_string(trimmed, "base_url") {
                base_url = val.trim_end_matches('/').to_string();
            } else if let Some(val) = extract_toml_string(trimmed, "model") {
                model = val;
            }
        }
    }

    let (currency, pricing, supports_remote_balance) =
        infer_currency_and_pricing(AiProtocol::OpenAi, &base_url);
    Some(DiscoveredProvider {
        source_label: "Codex CLI".into(),
        config: ProviderConfig {
            id: "codex".into(),
            name: "Codex CLI".into(),
            protocol: AiProtocol::OpenAi,
            base_url,
            model,
            currency,
            pricing,
            budget_limit: Some(20.0),
            supports_remote_balance,
        },
        api_key,
    })
}

fn extract_toml_string(line: &str, key: &str) -> Option<String> {
    let rest = line.strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    let unquoted = rest.strip_prefix('"')?.split('"').next()?;
    let clean = unquoted.trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_string())
    }
}

pub fn parse_opencode_config(raw: &str) -> Vec<DiscoveredProvider> {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(providers) = v.get("provider").and_then(|p| p.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (id, entry) in providers {
        let opts = &entry["options"];
        let api_key = opts["apiKey"]
            .as_str()
            .or_else(|| entry["apiKey"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(api_key) = api_key else { continue };
        let base_url = opts["baseURL"]
            .as_str()
            .or_else(|| opts["baseUrl"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(AiProtocol::OpenAi.default_base_url())
            .trim_end_matches('/')
            .to_string();
        let protocol = if id.to_ascii_lowercase().contains("anthropic") {
            AiProtocol::Anthropic
        } else if id.to_ascii_lowercase().contains("google")
            || id.to_ascii_lowercase().contains("gemini")
        {
            AiProtocol::Gemini
        } else {
            AiProtocol::OpenAi
        };
        let model = entry["models"]
            .as_object()
            .and_then(|m| m.keys().next())
            .cloned()
            .unwrap_or_else(|| default_model_for(protocol, &base_url).to_string());
        let (currency, pricing, supports_remote_balance) =
            infer_currency_and_pricing(protocol, &base_url);
        out.push(DiscoveredProvider {
            source_label: format!("OpenCode · {id}"),
            config: ProviderConfig {
                id: format!("opencode-{id}"),
                name: format!("OpenCode ({id})"),
                protocol,
                base_url,
                model,
                currency,
                pricing,
                budget_limit: Some(if currency == Currency::Cny { 50.0 } else { 20.0 }),
                supports_remote_balance,
            },
            api_key: api_key.to_string(),
        });
    }
    out
}

fn discover_env_providers() -> Vec<DiscoveredProvider> {
    let specs: &[(&str, Option<&str>, usize, &str)] = &[
        ("DEEPSEEK_API_KEY", None, 0, "环境变量 · DeepSeek"),
        ("OPENAI_API_KEY", Some("OPENAI_BASE_URL"), 1, "环境变量 · OpenAI"),
        ("ANTHROPIC_API_KEY", Some("ANTHROPIC_BASE_URL"), 2, "环境变量 · Anthropic"),
        ("GEMINI_API_KEY", None, 3, "环境变量 · Gemini"),
        ("GOOGLE_API_KEY", None, 3, "环境变量 · Gemini"),
        ("SILICONFLOW_API_KEY", None, 4, "环境变量 · 硅基流动"),
        ("OPENROUTER_API_KEY", None, 5, "环境变量 · OpenRouter"),
    ];
    let mut out = Vec::new();
    for &(key_var, url_var, preset_idx, label) in specs {
        let Ok(key) = std::env::var(key_var) else {
            continue;
        };
        let key = key.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let mut cfg = ProviderConfig::from_preset(&PROVIDER_PRESETS[preset_idx]);
        if let Some(uv) = url_var {
            if let Ok(u) = std::env::var(uv) {
                let u = u.trim().trim_end_matches('/');
                if !u.is_empty() {
                    cfg.base_url = u.to_string();
                }
            }
        }
        if cfg.budget_limit.is_none() {
            cfg.budget_limit = Some(if cfg.currency == Currency::Cny { 50.0 } else { 20.0 });
        }
        out.push(DiscoveredProvider {
            source_label: label.to_string(),
            config: cfg,
            api_key: key,
        });
    }
    out
}

fn default_model_for(protocol: AiProtocol, base_url: &str) -> &'static str {
    let lower = base_url.to_ascii_lowercase();
    if lower.contains("deepseek.com") {
        return "deepseek-chat";
    }
    match protocol {
        AiProtocol::OpenAi | AiProtocol::OpenAiResponses => "gpt-4.1-mini",
        AiProtocol::Anthropic => "claude-sonnet-4-20250514",
        AiProtocol::Gemini => "gemini-2.5-flash",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_powertools_and_claude_configs() {
        let pt_json = r#"{
            "version": 1,
            "providers": [
                {
                    "id": "ds-main",
                    "name": "My DeepSeek",
                    "protocol": "openai",
                    "baseUrl": "https://api.deepseek.com/v1",
                    "apiKey": "sk-pt-demo-key",
                    "models": ["deepseek-reasoner", "deepseek-chat"]
                }
            ]
        }"#;
        let pt = parse_powertools_providers(pt_json);
        assert_eq!(pt.len(), 1);
        assert_eq!(pt[0].config.model, "deepseek-reasoner");
        assert_eq!(pt[0].config.currency, Currency::Cny);
        assert!(pt[0].config.supports_remote_balance);
        assert_eq!(pt[0].api_key, "sk-pt-demo-key");

        let claude_json = r#"{
            "model": "claude-sonnet-4-5",
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "sk-ant-demo",
                "ANTHROPIC_BASE_URL": "https://proxy.example.com"
            }
        }"#;
        let cc = parse_claude_settings(claude_json).expect("claude parsed");
        assert_eq!(cc.config.protocol, AiProtocol::Anthropic);
        assert_eq!(cc.config.base_url, "https://proxy.example.com/v1");
        assert_eq!(cc.config.model, "claude-sonnet-4-5");
        assert_eq!(cc.api_key, "sk-ant-demo");
    }
}

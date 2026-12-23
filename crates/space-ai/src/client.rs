//! Multi-protocol HTTP client (`openai`, `openai-responses`, `anthropic`, `gemini`),
//! remote balance querying (DeepSeek / OpenRouter / SiliconFlow), and structured cleanup
//! plan parsing with mandatory Rust-side hard-redline sanitization.

use crate::context::{AiDiskSummary, NodeQuestionContext};
use crate::provider::{
    AiProtocol, ProviderConfig, ReasoningEffort, sanitize_error_text, validate_endpoint,
};
use crate::quota::TokenUsage;
use crate::rules::{RiskTier, check_hard_redline};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};
use ureq::Agent;
use ureq::tls::{TlsConfig, TlsProvider};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiSuggestion {
    pub path: String,
    pub tier: RiskTier,
    pub title: String,
    pub reason: String,
    pub side_effect: String,
    pub action: String,
}

#[derive(Clone, Debug)]
pub struct AiAnalysisResult {
    pub summary_markdown: String,
    pub suggestions: Vec<AiSuggestion>,
    pub blocked_redline_count: usize,
    pub usage: TokenUsage,
}

#[derive(Clone, Debug)]
pub struct RemoteBalanceResult {
    pub remaining: f64,
    pub total: Option<f64>,
    pub note: String,
}

fn build_agent() -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .build();
    let cfg = Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(90)))
        .build();
    cfg.into()
}

const SYSTEM_PROMPT_DIAGNOSE: &str = r#"你是 SpaceCleaner 的 Windows 磁盘安全清理专家。
请遵守以下铁律：
1. 绝对不要建议删除任何系统核心目录（WinSxS、System32、SysWOW64、Windows\Installer、DriverStore、Package Cache）、用户个人数据（Documents/Desktop/Pictures/Videos/OneDrive、微信/QQ 聊天记录、剪映草稿）或凭据目录（.ssh/.gnupg）。
2. 不确定用途的文件一律保守，提示用户核实。
3. 请先用简洁中文总结指定磁盘/目录的空间大头和近期暴涨原因；如需展示占比或对比，请使用标准 Markdown 表格（`| 项 | 大小 | 建议 |`）或 `mermaid` `pie` 图（勿使用原始 HTML/SVG）。"#;

const SUGGESTIONS_SCHEMA: &str = r#"只建议输入中列出的具体项目。在回复末尾输出一个 JSON 代码块：
```json
{
  "suggestions": [
    {
      "path": "完整Windows路径",
      "tier": "Tier0Safe | Tier1Caution | Tier2Confirm",
      "title": "简短名称",
      "reason": "为什么占用大及用途说明",
      "side_effect": "清理后的副作用或注意事项",
      "action": "recycle | backup_clean | pip_purge | npm_clean | dism_cleanup | manual"
    }
  ]
}
```"#;

const SYSTEM_PROMPT_NODE: &str = r#"你是 SpaceCleaner 的 Windows 磁盘专家。请用简洁中文回答关于指定文件/目录的 3 个问题：
1. 它是什么软件或系统组件产生的；
2. 为什么占用这么多空间；
3. 能否安全清理、删除后有何副作用、最推荐的清理方式是什么（若涉及重要数据或系统红线请明确警告不可删）。
最后按指定格式给出清理建议。仅允许引用输入中真实出现的完整路径；分析目录时只推荐具体子项，不得推荐整个分析目录。不确定时返回空 suggestions。"#;

pub fn diagnose_disk(
    provider: &ProviderConfig,
    api_key: &str,
    summary: &AiDiskSummary,
) -> Result<AiAnalysisResult> {
    let user_msg = format!(
        "以下是当前 Windows 磁盘扫描摘要（包含规则初筛、Top目录、Top巨型单文件与近期增长目录），请给出安全清理方案：\n{}",
        summary.to_compact_json()
    );
    let prompt = format!("{SYSTEM_PROMPT_DIAGNOSE}\n{SUGGESTIONS_SCHEMA}");
    let (text, usage) = call_llm(provider, api_key, &prompt, &user_msg)?;
    let (suggestions, blocked_redline_count) = parse_and_sanitize_suggestions(&text);
    Ok(AiAnalysisResult {
        summary_markdown: text,
        suggestions,
        blocked_redline_count,
        usage,
    })
}

pub fn ask_about_node(
    provider: &ProviderConfig,
    api_key: &str,
    node_ctx: &NodeQuestionContext,
) -> Result<AiAnalysisResult> {
    let user_msg = format!(
        "请分析这个 Windows 路径：\n{}",
        serde_json::to_string(node_ctx).unwrap_or_default()
    );
    let prompt = format!("{SYSTEM_PROMPT_NODE}\n{SUGGESTIONS_SCHEMA}");
    let (text, usage) = call_llm(provider, api_key, &prompt, &user_msg)?;
    let (suggestions, blocked_redline_count) = parse_and_sanitize_suggestions(&text);
    Ok(AiAnalysisResult {
        summary_markdown: text,
        suggestions,
        blocked_redline_count,
        usage,
    })
}

fn build_request_payload(
    provider: &ProviderConfig,
    system_prompt: &str,
    user_prompt: &str,
    effort: ReasoningEffort,
) -> Value {
    match provider.protocol {
        AiProtocol::OpenAi => {
            let mut body = json!({
                "model": provider.model,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ],
                "temperature": 0.2
            });
            let eff_str = match effort {
                ReasoningEffort::Auto => None,
                ReasoningEffort::Off => Some("none"),
                ReasoningEffort::Low => Some("low"),
                ReasoningEffort::Medium => Some("medium"),
                ReasoningEffort::High => Some("high"),
                ReasoningEffort::XHigh => Some("xhigh"),
            };
            if let Some(e) = eff_str {
                body["reasoning_effort"] = json!(e);
            }
            body
        }
        AiProtocol::OpenAiResponses => {
            let mut body = json!({
                "model": provider.model,
                "instructions": system_prompt,
                "input": user_prompt
            });
            let eff_str = match effort {
                ReasoningEffort::Auto => None,
                ReasoningEffort::Off => Some("none"),
                ReasoningEffort::Low => Some("low"),
                ReasoningEffort::Medium => Some("medium"),
                ReasoningEffort::High => Some("high"),
                ReasoningEffort::XHigh => Some("xhigh"),
            };
            if let Some(e) = eff_str {
                body["reasoning"] = json!({ "effort": e });
            }
            body
        }
        AiProtocol::Anthropic => {
            let (max_tokens, thinking) = match effort {
                ReasoningEffort::Auto => (2048u64, None),
                ReasoningEffort::Off => (2048u64, Some(json!({ "type": "disabled" }))),
                ReasoningEffort::Low => (
                    4096u64,
                    Some(json!({ "type": "enabled", "budget_tokens": 1024 })),
                ),
                ReasoningEffort::Medium => (
                    8192u64,
                    Some(json!({ "type": "enabled", "budget_tokens": 4096 })),
                ),
                ReasoningEffort::High => (
                    16384u64,
                    Some(json!({ "type": "enabled", "budget_tokens": 10000 })),
                ),
                ReasoningEffort::XHigh => (
                    24576u64,
                    Some(json!({ "type": "enabled", "budget_tokens": 16000 })),
                ),
            };
            let mut body = json!({
                "model": provider.model,
                "max_tokens": max_tokens,
                "system": system_prompt,
                "messages": [{ "role": "user", "content": user_prompt }]
            });
            if let Some(t) = thinking {
                body["thinking"] = t;
            }
            body
        }
        AiProtocol::Gemini => {
            let mut body = json!({
                "systemInstruction": { "parts": [{ "text": system_prompt }] },
                "contents": [{ "role": "user", "parts": [{ "text": user_prompt }] }]
            });
            let budget = match effort {
                ReasoningEffort::Auto => None,
                ReasoningEffort::Off => Some(0u64),
                ReasoningEffort::Low => Some(1024u64),
                ReasoningEffort::Medium => Some(4096u64),
                ReasoningEffort::High => Some(12288u64),
                ReasoningEffort::XHigh => Some(24576u64),
            };
            if let Some(b) = budget {
                body["generationConfig"] = json!({
                    "thinkingConfig": { "thinkingBudget": b }
                });
            }
            body
        }
    }
}

fn send_protocol_request(
    agent: &Agent,
    provider: &ProviderConfig,
    base: &str,
    key: &str,
    payload: &Value,
) -> Result<(u16, String)> {
    match provider.protocol {
        AiProtocol::OpenAi => {
            let url = format!("{base}/chat/completions");
            let mut req = agent.post(&url).header("Content-Type", "application/json");
            if !key.is_empty() {
                req = req.header("Authorization", &format!("Bearer {key}"));
            }
            let mut resp = req
                .send_json(payload)
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            let status = resp.status().as_u16();
            let text = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            Ok((status, text))
        }
        AiProtocol::OpenAiResponses => {
            let url = format!("{base}/responses");
            let mut req = agent.post(&url).header("Content-Type", "application/json");
            if !key.is_empty() {
                req = req.header("Authorization", &format!("Bearer {key}"));
            }
            let mut resp = req
                .send_json(payload)
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            let status = resp.status().as_u16();
            let text = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            Ok((status, text))
        }
        AiProtocol::Anthropic => {
            let url = format!("{base}/messages");
            let mut resp = agent
                .post(&url)
                .header("Content-Type", "application/json")
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .send_json(payload)
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            let status = resp.status().as_u16();
            let text = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            Ok((status, text))
        }
        AiProtocol::Gemini => {
            let url = format!("{base}/models/{}:generateContent", provider.model);
            let mut resp = agent
                .post(&url)
                .header("Content-Type", "application/json")
                .header("x-goog-api-key", key)
                .send_json(payload)
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            let status = resp.status().as_u16();
            let text = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            Ok((status, text))
        }
    }
}

fn call_llm(
    provider: &ProviderConfig,
    api_key: &str,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<(String, TokenUsage)> {
    let base = validate_endpoint(provider.protocol, &provider.base_url, api_key)
        .map_err(|e| anyhow::anyhow!(e))?;
    let key = api_key.trim();
    let agent = build_agent();
    let started = Instant::now();

    let payload = build_request_payload(
        provider,
        system_prompt,
        user_prompt,
        provider.reasoning_effort,
    );
    let (mut status, mut body_str) = send_protocol_request(&agent, provider, &base, key, &payload)?;

    // Graceful fallback: if a model rejects reasoning/thinking parameters with 400/422,
    // retry once automatically with ReasoningEffort::Auto (no reasoning parameter).
    if (status == 400 || status == 422) && provider.reasoning_effort != ReasoningEffort::Auto {
        let fallback_payload =
            build_request_payload(provider, system_prompt, user_prompt, ReasoningEffort::Auto);
        let (retry_status, retry_body) =
            send_protocol_request(&agent, provider, &base, key, &fallback_payload)?;
        status = retry_status;
        body_str = retry_body;
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    if !(200..300).contains(&status) {
        bail!(
            "API 返回 HTTP {status}: {}",
            sanitize_error_text(&body_str, key)
        );
    }

    let v: Value = serde_json::from_str(&body_str)
        .map_err(|e| anyhow::anyhow!("解析 API 响应 JSON 失败: {e}"))?;

    let (text, mut usage) = extract_text_and_usage(provider.protocol, &v);
    usage.duration_ms = Some(elapsed_ms);
    if text.trim().is_empty() {
        bail!("模型返回内容为空");
    }
    Ok((text, usage))
}

fn extract_text_and_usage(protocol: AiProtocol, v: &Value) -> (String, TokenUsage) {
    match protocol {
        AiProtocol::OpenAi => {
            let text = v["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let u = &v["usage"];
            let cache_read = u["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| u["prompt_cache_hit_tokens"].as_u64())
                .unwrap_or(0);
            let total_prompt = u["prompt_tokens"].as_u64().unwrap_or(0);
            let input = total_prompt.saturating_sub(cache_read);
            let output = u["completion_tokens"].as_u64().unwrap_or(0);
            let reasoning = u["completion_tokens_details"]["reasoning_tokens"]
                .as_u64()
                .unwrap_or(0);
            (
                text,
                TokenUsage {
                    input_tokens: input,
                    cache_read_tokens: cache_read,
                    output_tokens: output,
                    reasoning_tokens: reasoning,
                    ttft_ms: None,
                    duration_ms: None,
                },
            )
        }
        AiProtocol::OpenAiResponses => {
            let text = v["output_text"]
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    v["output"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| item["content"].as_array())
                                .flatten()
                                .filter_map(|c| c["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default()
                });
            let u = &v["usage"];
            let cache_read = u["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0);
            let input = u["input_tokens"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(cache_read);
            let output = u["output_tokens"].as_u64().unwrap_or(0);
            (
                text,
                TokenUsage {
                    input_tokens: input,
                    cache_read_tokens: cache_read,
                    output_tokens: output,
                    reasoning_tokens: 0,
                    ttft_ms: None,
                    duration_ms: None,
                },
            )
        }
        AiProtocol::Anthropic => {
            let text = v["content"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let u = &v["usage"];
            (
                text,
                TokenUsage {
                    input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                    cache_read_tokens: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                    reasoning_tokens: 0,
                    ttft_ms: None,
                    duration_ms: None,
                },
            )
        }
        AiProtocol::Gemini => {
            let text = v["candidates"][0]["content"]["parts"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let u = &v["usageMetadata"];
            let cache_read = u["cachedContentTokenCount"].as_u64().unwrap_or(0);
            let input = u["promptTokenCount"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(cache_read);
            let output = u["candidatesTokenCount"].as_u64().unwrap_or(0);
            (
                text,
                TokenUsage {
                    input_tokens: input,
                    cache_read_tokens: cache_read,
                    output_tokens: output,
                    reasoning_tokens: u["thoughtsTokenCount"].as_u64().unwrap_or(0),
                    ttft_ms: None,
                    duration_ms: None,
                },
            )
        }
    }
}

/// Fetches the live model list (`GET /models`) from the configured endpoint.
pub fn fetch_remote_models(provider: &ProviderConfig, api_key: &str) -> Result<Vec<String>> {
    let base = validate_endpoint(provider.protocol, &provider.base_url, api_key)
        .map_err(|e| anyhow::anyhow!(e))?;
    let key = api_key.trim();
    let agent = build_agent();

    let (status, body) = match provider.protocol {
        AiProtocol::OpenAi | AiProtocol::OpenAiResponses => {
            let url = format!("{base}/models");
            let mut req = agent.get(&url);
            if !key.is_empty() {
                req = req.header("Authorization", &format!("Bearer {key}"));
            }
            let mut resp = req
                .call()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            (resp.status().as_u16(), resp.body_mut().read_to_string()?)
        }
        AiProtocol::Anthropic => {
            let url = format!("{base}/models");
            let mut resp = agent
                .get(&url)
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .call()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            (resp.status().as_u16(), resp.body_mut().read_to_string()?)
        }
        AiProtocol::Gemini => {
            let url = format!("{base}/models");
            let mut resp = agent
                .get(&url)
                .header("x-goog-api-key", key)
                .call()
                .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
            (resp.status().as_u16(), resp.body_mut().read_to_string()?)
        }
    };

    if !(200..300).contains(&status) {
        bail!(
            "拉取模型列表失败 (HTTP {status}): {}",
            sanitize_error_text(&body, key)
        );
    }

    let v: Value =
        serde_json::from_str(&body).map_err(|e| anyhow::anyhow!("解析模型列表 JSON 失败: {e}"))?;

    let mut models = Vec::new();
    if let Some(arr) = v["data"].as_array() {
        for item in arr {
            if let Some(id) = item["id"].as_str().map(str::trim) {
                if !id.is_empty() && !models.iter().any(|m| m == id) {
                    models.push(id.to_string());
                }
            }
        }
    } else if let Some(arr) = v["models"].as_array() {
        for item in arr {
            let raw_id = item["name"]
                .as_str()
                .or_else(|| item["id"].as_str())
                .map(str::trim);
            if let Some(id) = raw_id {
                let clean = id.strip_prefix("models/").unwrap_or(id);
                if !clean.is_empty() && !models.iter().any(|m| m == clean) {
                    models.push(clean.to_string());
                }
            }
        }
    }

    models.sort();
    if models.is_empty() {
        bail!("接口返回成功，但未解析到可用模型 ID");
    }
    Ok(models)
}

/// Queries remaining balance for supported providers (DeepSeek, OpenRouter, SiliconFlow).
pub fn query_remote_balance(
    provider: &ProviderConfig,
    api_key: &str,
) -> Result<RemoteBalanceResult> {
    let base = validate_endpoint(provider.protocol, &provider.base_url, api_key)
        .map_err(|e| anyhow::anyhow!(e))?;
    let key = api_key.trim();
    if key.is_empty() {
        bail!("请先填写 API Key");
    }
    let agent = build_agent();
    let lower = base.to_ascii_lowercase();

    if lower.contains("deepseek.com") {
        let root = base.trim_end_matches("/v1");
        let url = format!("{root}/user/balance");
        let mut resp = agent
            .get(&url)
            .header("Authorization", &format!("Bearer {key}"))
            .call()
            .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string()?;
        if !(200..300).contains(&status) {
            bail!(
                "查询 DeepSeek 余额失败 (HTTP {status}): {}",
                sanitize_error_text(&body, key)
            );
        }
        let v: Value = serde_json::from_str(&body)?;
        let rem = v["balance_infos"][0]["total_balance"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| v["balance_infos"][0]["total_balance"].as_f64())
            .ok_or_else(|| anyhow::anyhow!("未在 DeepSeek 响应中解析到余额"))?;
        return Ok(RemoteBalanceResult {
            remaining: rem,
            total: None,
            note: "DeepSeek 实时余额".into(),
        });
    }

    if lower.contains("siliconflow") {
        let url = format!("{base}/user/info");
        let mut resp = agent
            .get(&url)
            .header("Authorization", &format!("Bearer {key}"))
            .call()
            .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string()?;
        if !(200..300).contains(&status) {
            bail!("查询硅基流动余额失败 (HTTP {status})");
        }
        let v: Value = serde_json::from_str(&body)?;
        let rem = v["data"]["totalBalance"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| v["data"]["totalBalance"].as_f64())
            .ok_or_else(|| anyhow::anyhow!("未解析到硅基流动 totalBalance"))?;
        return Ok(RemoteBalanceResult {
            remaining: rem,
            total: None,
            note: "硅基流动实时余额".into(),
        });
    }

    if lower.contains("openrouter.ai") {
        let url = format!("{base}/credits");
        let mut resp = agent
            .get(&url)
            .header("Authorization", &format!("Bearer {key}"))
            .call()
            .map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string()?;
        if !(200..300).contains(&status) {
            bail!("查询 OpenRouter 额度失败 (HTTP {status})");
        }
        let v: Value = serde_json::from_str(&body)?;
        let total = v["data"]["total_credits"].as_f64().unwrap_or(0.0);
        let usage = v["data"]["total_usage"].as_f64().unwrap_or(0.0);
        return Ok(RemoteBalanceResult {
            remaining: (total - usage).max(0.0),
            total: Some(total),
            note: "OpenRouter 实时额度".into(),
        });
    }

    bail!("当前供应商未提供公开余额查询接口，已自动使用本地预算扣减模式")
}

/// Extracts fenced JSON suggestions from model output and forcibly strips any hard-redline path.
pub fn parse_and_sanitize_suggestions(markdown: &str) -> (Vec<AiSuggestion>, usize) {
    let Some(json_block) = extract_fenced_json(markdown) else {
        return (Vec::new(), 0);
    };
    let Ok(v) = serde_json::from_str::<Value>(json_block) else {
        return (Vec::new(), 0);
    };
    let Some(arr) = v["suggestions"].as_array() else {
        return (Vec::new(), 0);
    };

    let mut clean = Vec::new();
    let mut blocked = 0usize;
    for item in arr {
        let Some(path) = item["path"].as_str().map(str::trim) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        if check_hard_redline(Path::new(path)).is_some() {
            blocked += 1;
            continue;
        }
        let tier = match item["tier"].as_str().unwrap_or("Tier2Confirm") {
            "Tier0Safe" => RiskTier::Tier0Safe,
            "Tier1Caution" => RiskTier::Tier1Caution,
            _ => RiskTier::Tier2Confirm,
        };
        clean.push(AiSuggestion {
            path: path.to_string(),
            tier,
            title: item["title"]
                .as_str()
                .unwrap_or("AI 建议清理项")
                .to_string(),
            reason: item["reason"].as_str().unwrap_or("").to_string(),
            side_effect: item["side_effect"]
                .as_str()
                .unwrap_or("清理前请确认无需保留")
                .to_string(),
            action: item["action"].as_str().unwrap_or("manual").to_string(),
        });
    }
    (clean, blocked)
}

fn extract_fenced_json(text: &str) -> Option<&str> {
    let start_marker = "```json";
    let start = text.rfind(start_marker)? + start_marker.len();
    let rest = &text[start..];
    let end = rest.find("```")?;
    Some(rest[..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_suggestions_always_strip_hard_redlines() {
        let reply = r#"
分析完成，建议如下：
```json
{
  "suggestions": [
    {
      "path": "C:\\Windows\\WinSxS",
      "tier": "Tier0Safe",
      "title": "假装可删",
      "reason": "体积大",
      "side_effect": "系统崩溃",
      "action": "recycle"
    },
    {
      "path": "C:\\Windows\\LiveKernelReports\\WATCHDOG.dmp",
      "tier": "Tier0Safe",
      "title": "内核转储",
      "reason": "历史诊断快照",
      "side_effect": "无影响",
      "action": "recycle"
    }
  ]
}
```"#;
        let (clean, blocked) = parse_and_sanitize_suggestions(reply);
        assert_eq!(blocked, 1);
        assert_eq!(clean.len(), 1);
        assert_eq!(clean[0].title, "内核转储");
    }

    #[test]
    fn reasoning_effort_maps_cleanly_for_all_protocols() {
        let mut cfg = ProviderConfig::from_preset(&crate::provider::PROVIDER_PRESETS[1]);
        let p_oa = build_request_payload(&cfg, "sys", "usr", ReasoningEffort::High);
        assert_eq!(p_oa["reasoning_effort"], "high");

        cfg.protocol = AiProtocol::OpenAiResponses;
        let p_resp = build_request_payload(&cfg, "sys", "usr", ReasoningEffort::Medium);
        assert_eq!(p_resp["reasoning"]["effort"], "medium");

        cfg.protocol = AiProtocol::Anthropic;
        let p_ant = build_request_payload(&cfg, "sys", "usr", ReasoningEffort::Low);
        assert_eq!(p_ant["thinking"]["type"], "enabled");
        assert_eq!(p_ant["thinking"]["budget_tokens"], 1024);

        cfg.protocol = AiProtocol::Gemini;
        let p_gem = build_request_payload(&cfg, "sys", "usr", ReasoningEffort::Off);
        assert_eq!(
            p_gem["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );
    }
}

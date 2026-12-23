use super::*;
use std::time::Instant;
use tokio::sync::watch;

#[derive(Clone)]
pub struct Cancel(watch::Sender<bool>);
impl Default for Cancel {
    fn default() -> Self {
        Self(watch::channel(false).0)
    }
}
impl Cancel {
    pub fn stop(&self) {
        self.0.send_replace(true);
    }
    pub fn stopped(&self) -> bool {
        *self.0.borrow()
    }
}

pub fn stream_answer(
    provider: &ProviderConfig,
    key: &str,
    system: &str,
    prompt: &str,
    cancel: Cancel,
    mut emit: impl FnMut(&str),
) -> Result<AiAnalysisResult> {
    let base = provider.endpoint(key).map_err(anyhow::Error::msg)?;
    let mut stop = cancel.0.subscribe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let started = Instant::now();
    let result = runtime.block_on(async {
        tokio::select! {biased;
            _=stop.wait_for(|s|*s)=>bail!("已取消"),
            r=send(provider,&base,key.trim(),system,prompt,&mut emit)=>r,
        }
    });
    let (text, mut usage) =
        result.map_err(|e| anyhow::anyhow!(sanitize_error_text(&e.to_string(), key)))?;
    usage.duration_ms = Some(started.elapsed().as_millis() as u64);
    if text.trim().is_empty() {
        bail!("模型没有返回可显示的内容");
    }
    // Some OpenAI-compatible endpoints omit the streaming usage event.
    if usage.total_tokens() == 0 {
        usage.estimated = true;
        usage.input_tokens = ((system.len() + prompt.len()) as u64).div_ceil(3);
        usage.output_tokens = (text.len() as u64).div_ceil(3);
    }
    let (suggestions, blocked_redline_count) = parse_and_sanitize_suggestions(&text);
    let summary_markdown = text
        .split_once("```json")
        .map(|(s, _)| s.trim_end().to_owned())
        .unwrap_or(text);
    Ok(AiAnalysisResult {
        summary_markdown,
        suggestions,
        blocked_redline_count,
        usage,
    })
}

async fn send(
    p: &ProviderConfig,
    base: &str,
    key: &str,
    system: &str,
    prompt: &str,
    emit: &mut impl FnMut(&str),
) -> Result<(String, TokenUsage)> {
    let builder = reqwest::Client::builder();
    let builder = if reqwest::Url::parse(base)?
        .host_str()
        .is_some_and(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]"))
    {
        builder.no_proxy()
    } else {
        builder
    };
    let http = builder
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()?;
    let mut effort = p.reasoning_effort;
    let mut stream = true;
    loop {
        let mut body = build_request_payload(p, system, prompt, effort);
        if stream && p.protocol != AiProtocol::Gemini {
            body["stream"] = json!(true);
        }
        let req = match p.protocol {
            AiProtocol::OpenAi | AiProtocol::OpenAiResponses => {
                let endpoint = if p.protocol == AiProtocol::OpenAi {
                    if stream {
                        body["stream_options"] = json!({"include_usage":true});
                    }
                    "chat/completions"
                } else {
                    "responses"
                };
                let req = http.post(format!("{base}/{endpoint}"));
                if key.is_empty() {
                    req
                } else {
                    req.bearer_auth(key)
                }
            }
            AiProtocol::Anthropic => http
                .post(format!("{base}/messages"))
                .header("anthropic-version", "2023-06-01")
                .header("x-api-key", key),
            AiProtocol::Gemini => {
                let method = if stream {
                    "streamGenerateContent?alt=sse"
                } else {
                    "generateContent"
                };
                http.post(format!("{base}/models/{}:{method}", p.model))
                    .header("x-goog-api-key", key)
            }
        };
        let mut resp = req.json(&body).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let err =
                String::from_utf8_lossy(&resp.chunk().await?.unwrap_or_default()).into_owned();
            if matches!(status.as_u16(), 400 | 422) {
                if stream
                    && (err.to_lowercase().contains("stream") || effort == ReasoningEffort::Auto)
                {
                    stream = false;
                    continue;
                }
                if effort != ReasoningEffort::Auto {
                    effort = ReasoningEffort::Auto;
                    continue;
                }
            }
            bail!("HTTP {status}: {err}");
        }
        let events = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("event-stream");
        let mut buffer = Vec::new();
        let mut answer = Answer::default();
        let mut bytes = 0;
        while let Some(chunk) = resp.chunk().await? {
            bytes += chunk.len();
            if bytes > 8 * 1024 * 1024 {
                bail!("分析响应超过 8 MB 限制");
            }
            buffer.extend_from_slice(&chunk);
            if events {
                let mut offset = 0;
                while let Some(n) = buffer[offset..].iter().position(|&b| b == b'\n') {
                    answer.line(p.protocol, &buffer[offset..offset + n], emit)?;
                    offset += n + 1;
                }
                buffer.drain(..offset);
            }
        }
        if !events {
            return Ok(extract_text_and_usage(
                p.protocol,
                &serde_json::from_slice(&buffer)?,
            ));
        }
        answer.line(p.protocol, &buffer, emit)?;
        if !answer.finished {
            bail!("响应中断，未生成清理操作");
        }
        return Ok((answer.text, answer.usage));
    }
}

#[derive(Default)]
struct Answer {
    text: String,
    usage: TokenUsage,
    finished: bool,
}
impl Answer {
    fn line(
        &mut self,
        protocol: AiProtocol,
        line: &[u8],
        emit: &mut impl FnMut(&str),
    ) -> Result<()> {
        let Some(data) = std::str::from_utf8(line)?
            .trim()
            .strip_prefix("data:")
            .map(str::trim)
        else {
            return Ok(());
        };
        if data == "[DONE]" {
            self.finished = true;
            return Ok(());
        }
        if data.is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_str(data)?;
        let kind = v["type"].as_str().unwrap_or("");
        if !v["error"].is_null()
            || matches!(kind, "error" | "response.failed" | "response.incomplete")
        {
            bail!("AI 响应异常：{}", v["error"]);
        }
        let mut delta = String::new();
        match protocol {
            AiProtocol::OpenAi => {
                let choice = &v["choices"][0];
                delta = choice["delta"]["content"].as_str().unwrap_or("").to_owned();
                if v["usage"].is_object() {
                    self.usage = extract_text_and_usage(protocol, &v).1;
                }
                self.finished |= choice["finish_reason"] == "stop";
            }
            AiProtocol::OpenAiResponses => match kind {
                "response.output_text.delta" => delta = v["delta"].as_str().unwrap_or("").into(),
                "response.completed" => {
                    let (text, u) = extract_text_and_usage(protocol, &v["response"]);
                    self.usage = u;
                    if self.text.is_empty() {
                        delta = text;
                    }
                    self.finished = true;
                }
                _ => {}
            },
            AiProtocol::Anthropic => match kind {
                "message_start" => self.usage = extract_text_and_usage(protocol, &v["message"]).1,
                "content_block_delta" => delta = v["delta"]["text"].as_str().unwrap_or("").into(),
                "message_delta" => {
                    if let Some(output) = v["usage"]["output_tokens"].as_u64() {
                        self.usage.output_tokens = output;
                        self.usage.estimated = self.usage.total_input() == 0;
                    }
                }
                "message_stop" => self.finished = true,
                _ => {}
            },
            AiProtocol::Gemini => {
                let (text, u) = extract_text_and_usage(protocol, &v);
                delta = text;
                if v["usageMetadata"].is_object() {
                    self.usage = u;
                }
                self.finished |= v["candidates"][0]["finishReason"] == "STOP";
            }
        }
        if !delta.is_empty() {
            self.text.push_str(&delta);
            emit(&delta);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_drops_a_live_stream_before_completion() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut provider = ProviderConfig::from_preset(&crate::provider::PROVIDER_PRESETS[0]);
        provider.base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let mut buf = [0u8; 4096];
            assert!(conn.read(&mut buf).unwrap() > 0);
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n").unwrap();
            loop {
                match conn.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(e) => panic!("client did not close: {e}"),
                }
            }
        });
        let cancel = Cancel::default();
        let result = stream_answer(&provider, "", "test", "hello", cancel.clone(), |delta| {
            assert_eq!(delta, "first");
            cancel.stop();
        });
        assert!(result.unwrap_err().to_string().contains("已取消"));
        server.join().unwrap();
    }
    #[test]
    fn streams_preserve_text_and_final_usage() {
        for (protocol, parts) in [
            (
                AiProtocol::OpenAi,
                vec![
                    r#"data: {"choices":[{"delta":{"content":"ok"}}]}"#,
                    r#"data: {"usage":{"completion_tokens":5}}"#,
                    "data: [DONE]",
                ],
            ),
            (
                AiProtocol::Anthropic,
                vec![
                    r#"data: {"type":"content_block_delta","delta":{"text":"ok"}}"#,
                    r#"data: {"type":"message_delta","usage":{"output_tokens":5}}"#,
                    r#"data: {"type":"message_stop"}"#,
                ],
            ),
            (
                AiProtocol::OpenAiResponses,
                vec![
                    r#"data: {"type":"response.output_text.delta","delta":"ok"}"#,
                    r#"data: {"type":"response.completed","response":{"usage":{"output_tokens":5}}}"#,
                ],
            ),
            (
                AiProtocol::Gemini,
                vec![
                    r#"data: {"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"ok"}]}}],"usageMetadata":{"candidatesTokenCount":5}}"#,
                ],
            ),
        ] {
            let mut a = Answer::default();
            let mut displayed = String::new();
            for line in parts {
                a.line(protocol, line.as_bytes(), &mut |s| displayed.push_str(s))
                    .unwrap();
            }
            assert_eq!(displayed, "ok");
            assert!(a.finished);
            assert_eq!(a.usage.output_tokens, 5);
        }
    }
}

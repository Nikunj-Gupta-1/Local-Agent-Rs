use crate::config::{AppConfig, DEFAULT_GEMINI_URL};
use crate::context::ContextProfile;
use crate::providers::utf8_stream::Utf8LineBuffer;
use crate::providers::{ChatRequest, LlmProvider, ProviderStream};
use crate::types::{ChatMessage, ConnectionTestResult, ProviderChunk, ProviderKind, Role, ToolCall};
use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub struct GeminiProvider {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub context_window: usize,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    client: reqwest::Client,
}

impl GeminiProvider {
    pub fn from_config(cfg: &AppConfig) -> Self {
        let settings = cfg.provider_settings(ProviderKind::Gemini);
        let profile = ContextProfile::for_mode(cfg.context_mode, settings.context_window);
        let connect_timeout = Duration::from_secs(cfg.timeouts.connect_secs.clamp(2, 15));
        let read_timeout = Duration::from_secs(cfg.timeouts.read_secs.max(30));
        let client = reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .build()
            .expect("reqwest client builds");

        Self {
            base_url: DEFAULT_GEMINI_URL.to_string(),
            api_key: cfg.resolved_api_key(ProviderKind::Gemini),
            model: settings.model.clone(),
            context_window: profile.context_window,
            connect_timeout,
            read_timeout,
            client,
        }
    }

    pub fn convert_messages(messages: &[ChatMessage]) -> (Option<Value>, Vec<Value>) {
        let mut system_instruction: Option<Value> = None;
        let mut contents: Vec<Value> = Vec::new();

        for msg in messages {
            match msg.role {
                Role::System => {
                    system_instruction = Some(json!({
                        "parts": [{"text": msg.content}]
                    }));
                }
                Role::User => {
                    contents.push(json!({
                        "role": "user",
                        "parts": [{"text": msg.content}]
                    }));
                }
                Role::Assistant => {
                    let mut parts = Vec::new();
                    if !msg.content.is_empty() {
                        parts.push(json!({"text": msg.content}));
                    }
                    for tc in &msg.tool_calls {
                        let args_val: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        parts.push(json!({
                            "functionCall": {
                                "name": tc.function.name,
                                "args": args_val
                            }
                        }));
                    }
                    if !parts.is_empty() {
                        contents.push(json!({"role": "model", "parts": parts}));
                    }
                }
                Role::Tool => {
                    let tool_name = msg.name.as_deref().unwrap_or("tool");
                    let res_obj = match serde_json::from_str::<Value>(&msg.content) {
                        Ok(Value::Object(map)) => Value::Object(map),
                        Ok(other) => json!({"output": other}),
                        Err(_) => json!({"result": msg.content}),
                    };
                    contents.push(json!({
                        "role": "user",
                        "parts": [{
                            "functionResponse": {
                                "name": tool_name,
                                "response": res_obj
                            }
                        }]
                    }));
                }
            }
        }

        (system_instruction, contents)
    }

    pub fn convert_tools(tools: Option<&[Value]>) -> Option<Value> {
        let tools = tools?;
        if tools.is_empty() {
            return None;
        }
        let declarations: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let f = t.get("function")?;
                Some(json!({
                    "name": f.get("name")?,
                    "description": f.get("description").and_then(Value::as_str).unwrap_or(""),
                    "parameters": f.get("parameters").cloned().unwrap_or_else(|| json!({}))
                }))
            })
            .collect();
        if declarations.is_empty() {
            None
        } else {
            Some(json!([{"functionDeclarations": declarations}]))
        }
    }
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    fn id(&self) -> ProviderKind {
        ProviderKind::Gemini
    }

    fn label(&self) -> &'static str {
        "Google Gemini"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn context_window(&self) -> usize {
        self.context_window
    }

    fn endpoint_url(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    async fn test_connection(&self, cancel: CancellationToken) -> ConnectionTestResult {
        if self.api_key.is_empty() {
            return ConnectionTestResult {
                ok: false,
                message: "Gemini API key is missing.".to_string(),
                models: Vec::new(),
                normalized_url: None,
            };
        }

        let url = format!("{}/models?key={}", self.base_url, self.api_key);
        let req_fut = self.client.get(&url).timeout(self.connect_timeout).send();
        let resp = tokio::select! {
            _ = cancel.cancelled() => {
                return ConnectionTestResult {
                    ok: false,
                    message: "Connection test cancelled.".to_string(),
                    models: Vec::new(),
                    normalized_url: None,
                };
            }
            res = req_fut => res,
        };

        match resp {
            Ok(r) if r.status().is_success() => {
                let bytes = r.bytes().await.unwrap_or_default();
                let models: Vec<String> = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|v| v.get("models").and_then(Value::as_array).cloned())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|m| {
                        m.get("supportedGenerationMethods")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("generateContent")))
                    })
                    .filter_map(|m| {
                        m.get("name")
                            .and_then(Value::as_str)
                            .map(|s| s.trim_start_matches("models/").to_string())
                    })
                    .collect();
                let count = models.len();
                let out = if models.is_empty() {
                    ProviderKind::Gemini
                        .fallback_models()
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect()
                } else {
                    models
                };
                ConnectionTestResult {
                    ok: true,
                    message: format!("Connected to Google Gemini ({count} models available)"),
                    models: out,
                    normalized_url: None,
                }
            }
            Ok(r) if matches!(r.status().as_u16(), 400 | 401 | 403) => ConnectionTestResult {
                ok: false,
                message: "Invalid Gemini API key".to_string(),
                models: Vec::new(),
                normalized_url: None,
            },
            Ok(r) => ConnectionTestResult {
                ok: false,
                message: format!("Gemini error HTTP {}", r.status().as_u16()),
                models: Vec::new(),
                normalized_url: None,
            },
            Err(err) => ConnectionTestResult {
                ok: false,
                message: format!("Cannot reach Gemini API: {err}"),
                models: Vec::new(),
                normalized_url: None,
            },
        }
    }

    fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> ProviderStream<'_> {
        Box::pin(stream! {
            if self.api_key.is_empty() {
                yield ProviderChunk::Error {
                    error: "Gemini API key is not configured.".to_string(),
                };
                return;
            }

            let model_name = if self.model.starts_with("gemini") {
                self.model.as_str()
            } else {
                "gemini-2.5-flash"
            };
            let endpoint = format!(
                "{}/models/{model_name}:streamGenerateContent?key={}&alt=sse",
                self.base_url, self.api_key
            );

            let (system_instruction, contents) = Self::convert_messages(&req.messages);
            let mut payload = json!({
                "contents": contents,
                "generationConfig": {
                    "temperature": req.temperature,
                    "maxOutputTokens": req.max_tokens.unwrap_or(8_192),
                }
            });
            if let Some(sys) = system_instruction {
                payload["systemInstruction"] = sys;
            }
            if let Some(g_tools) = Self::convert_tools(req.tools.as_deref()) {
                payload["tools"] = g_tools;
            }

            let req_start = Instant::now();
            let send_fut = self.client.post(&endpoint).json(&payload).send();
            let resp = tokio::select! {
                _ = cancel.cancelled() => return,
                res = tokio::time::timeout(self.read_timeout, send_fut) => {
                    match res {
                        Ok(Ok(r)) => r,
                        Ok(Err(err)) => {
                            yield ProviderChunk::Error { error: format!("Gemini API error: {err}") };
                            return;
                        }
                        Err(_) => {
                            yield ProviderChunk::Error { error: "Gemini API timed out.".into() };
                            return;
                        }
                    }
                }
            };

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                yield ProviderChunk::Error {
                    error: format!("Gemini API HTTP {status}: {}", body.trim().chars().take(240).collect::<String>()),
                };
                return;
            }

            let mut byte_stream = resp.bytes_stream();
            let mut line_buf = Utf8LineBuffer::new();
            let mut full_content = String::new();
            let mut full_thinking = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut first_token_at: Option<Instant> = None;
            let mut emitted_chars = 0usize;

            loop {
                let next_item = tokio::select! {
                    _ = cancel.cancelled() => return,
                    item = tokio::time::timeout(self.read_timeout, byte_stream.next()) => item,
                };

                let bytes = match next_item {
                    Ok(Some(Ok(b))) => b,
                    Ok(Some(Err(err))) => {
                        yield ProviderChunk::Error { error: format!("Gemini stream error: {err}") };
                        return;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        yield ProviderChunk::Error { error: "Gemini timed out mid-stream.".into() };
                        return;
                    }
                };

                for line in line_buf.push_bytes(&bytes) {
                    let trimmed = line.trim();
                    let Some(data_raw) = trimmed.strip_prefix("data:") else {
                        continue;
                    };
                    let Ok(chunk) = serde_json::from_str::<Value>(data_raw.trim()) else {
                        continue;
                    };

                    let Some(parts) = chunk
                        .get("candidates")
                        .and_then(Value::as_array)
                        .and_then(|c| c.first())
                        .and_then(|c| c.get("content"))
                        .and_then(|c| c.get("parts"))
                        .and_then(Value::as_array)
                    else {
                        continue;
                    };

                    for part in parts {
                        let text = part.get("text").and_then(Value::as_str).unwrap_or("");
                        if !text.is_empty() {
                            if first_token_at.is_none() {
                                first_token_at = Some(Instant::now());
                            }
                            emitted_chars += text.chars().count();
                            if part.get("thought").and_then(Value::as_bool).unwrap_or(false) {
                                full_thinking.push_str(text);
                                yield ProviderChunk::Thinking { content: text.to_string() };
                            } else {
                                full_content.push_str(text);
                                yield ProviderChunk::Token { content: text.to_string() };
                            }
                        }

                        if let Some(fc) = part.get("functionCall")
                            && let Some(name) = fc.get("name").and_then(Value::as_str)
                        {
                            let args_str = fc
                                .get("args")
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "{}".to_string());
                            let tc = ToolCall::function(
                                format!("call_{name}_{}", tool_calls.len()),
                                name,
                                args_str,
                            );
                            tool_calls.push(tc.clone());
                            yield ProviderChunk::ToolCall { tool_call: tc };
                        }
                    }
                }
            }

            let output_tokens_est = emitted_chars.div_ceil(4);
            let ttft_ms = first_token_at.map(|t| t.duration_since(req_start).as_millis() as u64);
            let tok_per_sec = first_token_at.and_then(|t| {
                let gen_secs = t.elapsed().as_secs_f64();
                if gen_secs > 0.02 && output_tokens_est > 0 {
                    Some((output_tokens_est as f64 / gen_secs * 10.0).round() / 10.0)
                } else {
                    None
                }
            });

            yield ProviderChunk::Done {
                content: full_content,
                thinking: full_thinking,
                tool_calls,
                finish_reason: Some("stop".to_string()),
                ttft_ms,
                tok_per_sec,
                output_tokens_est,
            };
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_openai_messages_to_gemini_format() {
        let msgs = vec![
            ChatMessage::system("You are helpful."),
            ChatMessage::user("Hello"),
            ChatMessage::assistant("Hi there!"),
            ChatMessage::tool("tc_1", "list_dir", r#"{"ok": true}"#),
        ];
        let (sys, contents) = GeminiProvider::convert_messages(&msgs);
        assert_eq!(sys.unwrap()["parts"][0]["text"], "You are helpful.");
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[0]["role"], "user");
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(contents[2]["parts"][0]["functionResponse"]["name"], "list_dir");
    }
}

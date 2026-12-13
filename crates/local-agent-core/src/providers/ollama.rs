use crate::config::{normalize_ollama_url, AppConfig, DEFAULT_OLLAMA_URL};
use crate::context::ContextProfile;
use crate::providers::think_parser::{ThinkSegmentKind, ThinkTagStreamParser};
use crate::providers::utf8_stream::Utf8LineBuffer;
use crate::providers::{ChatRequest, LlmProvider, ProviderStream};
use crate::types::{ConnectionTestResult, ProviderChunk, ProviderKind, ToolCall};
use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug)]
pub struct OllamaProvider {
    pub url: String,
    pub model: String,
    pub context_window: usize,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    client: reqwest::Client,
}

impl OllamaProvider {
    pub fn from_config(cfg: &AppConfig) -> Self {
        let settings = cfg.provider_settings(ProviderKind::Ollama);
        let url = normalize_ollama_url(&settings.url, DEFAULT_OLLAMA_URL);
        let profile = ContextProfile::for_mode(cfg.context_mode, settings.context_window);
        let connect_timeout = Duration::from_secs(cfg.timeouts.connect_secs.clamp(2, 10));
        let read_timeout = Duration::from_secs(cfg.timeouts.read_secs.max(30));

        let client = reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .build()
            .expect("reqwest client builds");

        Self {
            url,
            model: settings.model.clone(),
            context_window: profile.context_window,
            connect_timeout,
            read_timeout,
            client,
        }
    }
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    fn id(&self) -> ProviderKind {
        ProviderKind::Ollama
    }

    fn label(&self) -> &'static str {
        "Local Ollama"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn context_window(&self) -> usize {
        self.context_window
    }

    fn endpoint_url(&self) -> Option<&str> {
        Some(&self.url)
    }

    async fn test_connection(&self, cancel: CancellationToken) -> ConnectionTestResult {
        let endpoint = format!("{}/api/tags", self.url);
        let req_fut = self
            .client
            .get(&endpoint)
            .timeout(self.connect_timeout)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => {
                return ConnectionTestResult {
                    ok: false,
                    message: "Connection test cancelled.".to_string(),
                    models: Vec::new(),
                    normalized_url: Some(self.url.clone()),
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
                    .filter_map(|m| m.get("name").and_then(Value::as_str).map(String::from))
                    .collect();
                let count = models.len();
                ConnectionTestResult {
                    ok: true,
                    message: format!("Connected to Ollama ({count} models available)"),
                    models,
                    normalized_url: Some(self.url.clone()),
                }
            }
            Ok(r) => ConnectionTestResult {
                ok: false,
                message: format!("Ollama responded with HTTP {}", r.status().as_u16()),
                models: Vec::new(),
                normalized_url: Some(self.url.clone()),
            },
            Err(err) => ConnectionTestResult {
                ok: false,
                message: format!(
                    "Cannot reach Ollama at {}. Ensure 'ollama serve' is running. ({err})",
                    self.url
                ),
                models: Vec::new(),
                normalized_url: Some(self.url.clone()),
            },
        }
    }

    fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> ProviderStream<'_> {
        Box::pin(stream! {
            let endpoint = format!("{}/api/chat", self.url);
            let mut options = json!({
                "num_ctx": self.context_window,
                "temperature": req.temperature,
                "top_k": 64,
                "top_p": 0.95,
            });
            if let Some(mt) = req.max_tokens {
                options["num_predict"] = json!(mt);
            }

            let mut payload = json!({
                "model": self.model,
                "messages": req.messages,
                "stream": true,
                "think": req.enable_thinking,
                "options": options,
            });
            if let Some(ref tools) = req.tools
                && !tools.is_empty()
            {
                payload["tools"] = Value::Array(tools.clone());
            }

            let req_start = Instant::now();
            let send_fut = self.client.post(&endpoint).json(&payload).send();
            let resp = tokio::select! {
                _ = cancel.cancelled() => return,
                res = tokio::time::timeout(self.read_timeout, send_fut) => {
                    match res {
                        Ok(Ok(r)) => r,
                        Ok(Err(err)) => {
                            yield ProviderChunk::Error { error: format!("Ollama error: {err}") };
                            return;
                        }
                        Err(_) => {
                            yield ProviderChunk::Error { error: "Ollama timed out waiting for response.".into() };
                            return;
                        }
                    }
                }
            };

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                yield ProviderChunk::Error {
                    error: format!("Ollama HTTP {status}: {}", body.trim().chars().take(240).collect::<String>()),
                };
                return;
            }

            let mut byte_stream = resp.bytes_stream();
            let mut line_buf = Utf8LineBuffer::new();
            let mut think_parser = ThinkTagStreamParser::new();
            let mut full_content = String::new();
            let mut full_thinking = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut first_token_at: Option<Instant> = None;
            let mut emitted_chars = 0usize;

            'outer: loop {
                let next_item = tokio::select! {
                    _ = cancel.cancelled() => return,
                    item = tokio::time::timeout(self.read_timeout, byte_stream.next()) => item,
                };

                let bytes = match next_item {
                    Ok(Some(Ok(b))) => b,
                    Ok(Some(Err(err))) => {
                        yield ProviderChunk::Error { error: format!("Ollama stream error: {err}") };
                        return;
                    }
                    Ok(None) => break 'outer,
                    Err(_) => {
                        yield ProviderChunk::Error { error: "Ollama timed out mid-stream.".into() };
                        return;
                    }
                };

                for line in line_buf.push_bytes(&bytes) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(chunk) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };

                    if let Some(msg) = chunk.get("message") {
                        let thinking_delta = msg.get("thinking").and_then(Value::as_str).unwrap_or("");
                        if !thinking_delta.is_empty() {
                            if first_token_at.is_none() {
                                first_token_at = Some(Instant::now());
                            }
                            emitted_chars += thinking_delta.chars().count();
                            full_thinking.push_str(thinking_delta);
                            yield ProviderChunk::Thinking { content: thinking_delta.to_string() };
                        }

                        let content_delta = msg.get("content").and_then(Value::as_str).unwrap_or("");
                        if !content_delta.is_empty() {
                            if first_token_at.is_none() {
                                first_token_at = Some(Instant::now());
                            }
                            emitted_chars += content_delta.chars().count();
                            for (kind, piece) in think_parser.feed(content_delta) {
                                match kind {
                                    ThinkSegmentKind::Thinking => {
                                        full_thinking.push_str(&piece);
                                        yield ProviderChunk::Thinking { content: piece };
                                    }
                                    ThinkSegmentKind::Token => {
                                        full_content.push_str(&piece);
                                        yield ProviderChunk::Token { content: piece };
                                    }
                                }
                            }
                        }

                        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                            for tc_val in tcs {
                                if let Some(fn_obj) = tc_val.get("function")
                                    && let Some(name) = fn_obj.get("name").and_then(Value::as_str)
                                {
                                    let args_str = match fn_obj.get("arguments") {
                                        Some(Value::String(s)) => s.clone(),
                                        Some(other) => other.to_string(),
                                        None => "{}".to_string(),
                                    };
                                    let id = tc_val
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .map(String::from)
                                        .unwrap_or_else(|| {
                                            format!("call_{}", &Uuid::new_v4().simple().to_string()[..8])
                                        });
                                    let tc = ToolCall::function(id, name, args_str);
                                    tool_calls.push(tc.clone());
                                    yield ProviderChunk::ToolCall { tool_call: tc };
                                }
                            }
                        }
                    }

                    if chunk.get("done").and_then(Value::as_bool).unwrap_or(false) {
                        break 'outer;
                    }
                }
            }

            for (kind, piece) in think_parser.flush() {
                match kind {
                    ThinkSegmentKind::Thinking => {
                        full_thinking.push_str(&piece);
                        yield ProviderChunk::Thinking { content: piece };
                    }
                    ThinkSegmentKind::Token => {
                        full_content.push_str(&piece);
                        yield ProviderChunk::Token { content: piece };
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

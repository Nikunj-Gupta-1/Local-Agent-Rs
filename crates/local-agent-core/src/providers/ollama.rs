use crate::config::{normalize_ollama_url, AppConfig, DEFAULT_OLLAMA_URL};
use crate::context::ContextProfile;
use crate::providers::think_parser::{ThinkSegmentKind, ThinkTagStreamParser};
use crate::providers::utf8_stream::Utf8LineBuffer;
use crate::providers::{ChatRequest, LlmProvider, ProviderStream};
use crate::types::{ChatMessage, ConnectionTestResult, ProviderChunk, ProviderKind, Role, ToolCall};
use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

static OLLAMA_INLINE_TOOL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<tool_call>\s*(\{.*?\})\s*</tool_call>").expect("valid inline tool regex")
});

#[derive(Debug)]
pub struct OllamaProvider {
    pub url: String,
    pub model: String,
    pub context_window: usize,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    think_rejected: AtomicBool,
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
            think_rejected: AtomicBool::new(false),
            client,
        }
    }

    /// Convert OpenAI-style `ChatMessage`s to Ollama `/api/chat` format where
    /// `assistant.tool_calls[].function.arguments` MUST be a JSON object rather than a JSON string.
    pub fn convert_messages(messages: &[ChatMessage]) -> Vec<Value> {
        messages
            .iter()
            .map(|msg| {
                let role = match msg.role {
                    Role::System => "system",
                    Role::User => "user",
                    Role::Assistant => "assistant",
                    Role::Tool => "tool",
                };
                let mut obj = json!({
                    "role": role,
                    "content": msg.content,
                });
                if msg.role == Role::User && !msg.attachments.is_empty() {
                    let imgs: Vec<String> = crate::vision::encode_message_images(&msg.attachments)
                        .into_iter()
                        .map(|e| e.base64_data)
                        .collect();
                    if !imgs.is_empty() {
                        obj["images"] = json!(imgs);
                    }
                }
                if !msg.tool_calls.is_empty() {
                    let tcs: Vec<Value> = msg
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            let args_obj = serde_json::from_str::<Value>(&tc.function.arguments)
                                .ok()
                                .filter(Value::is_object)
                                .unwrap_or_else(|| json!({}));
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.function.name,
                                    "arguments": args_obj,
                                }
                            })
                        })
                        .collect();
                    obj["tool_calls"] = Value::Array(tcs);
                }
                if let Some(ref name) = msg.name {
                    obj["tool_name"] = json!(name);
                }
                obj
            })
            .collect()
    }
}

fn extract_inline_tool_calls(text: &str) -> (String, Vec<ToolCall>) {
    let mut calls = Vec::new();
    for cap in OLLAMA_INLINE_TOOL_RE.captures_iter(text) {
        let Some(raw) = cap.get(1).map(|m| m.as_str()) else {
            continue;
        };
        if let Ok(val) = serde_json::from_str::<Value>(raw)
            && let Some(name) = val.get("name").and_then(Value::as_str)
        {
            let args_val = val
                .get("arguments")
                .or_else(|| val.get("args"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let args_str = match args_val {
                Value::String(s) => s,
                other => other.to_string(),
            };
            let id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..8]);
            calls.push(ToolCall::function(id, name, args_str));
        }
    }
    if calls.is_empty() {
        return (text.to_string(), calls);
    }
    let cleaned = OLLAMA_INLINE_TOOL_RE.replace_all(text, "").trim().to_string();
    (cleaned, calls)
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

            let converted_messages = Self::convert_messages(&req.messages);
            let mut include_think = !self.think_rejected.load(Ordering::Relaxed);

            yield ProviderChunk::Status {
                message: format!("Waiting for Ollama ({})...", self.model),
            };

            let req_start = Instant::now();
            let resp = loop {
                if cancel.is_cancelled() {
                    return;
                }

                let mut payload = json!({
                    "model": self.model,
                    "messages": converted_messages,
                    "stream": true,
                    "options": options,
                });
                if include_think {
                    payload["think"] = json!(req.enable_thinking);
                }
                if let Some(ref tools) = req.tools
                    && !tools.is_empty()
                {
                    payload["tools"] = Value::Array(tools.clone());
                }

                let send_fut = self.client.post(&endpoint).json(&payload).send();
                let r = tokio::select! {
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

                if r.status().is_success() {
                    break r;
                }

                let status = r.status().as_u16();
                let body = r.text().await.unwrap_or_default();
                if status == 400
                    && include_think
                    && body.to_ascii_lowercase().contains("think")
                {
                    include_think = false;
                    self.think_rejected.store(true, Ordering::Relaxed);
                    continue;
                }

                yield ProviderChunk::Error {
                    error: format!(
                        "Ollama HTTP {status}: {}",
                        body.trim().chars().take(240).collect::<String>()
                    ),
                };
                return;
            };

            let mut byte_stream = resp.bytes_stream();
            let mut line_buf = Utf8LineBuffer::new();
            let mut think_parser = ThinkTagStreamParser::new();
            let mut full_content = String::new();
            let mut full_thinking = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut finish_reason: Option<String> = None;
            let mut first_token_at: Option<Instant> = None;
            let mut emitted_chars = 0usize;

            'outer: loop {
                let next_item = tokio::select! {
                    _ = cancel.cancelled() => return,
                    item = tokio::time::timeout(self.read_timeout, byte_stream.next()) => item,
                };

                let (lines, is_eof_tail): (Vec<String>, bool) = match next_item {
                    Ok(Some(Ok(b))) => (line_buf.push_bytes(&b), false),
                    Ok(Some(Err(err))) => {
                        yield ProviderChunk::Error { error: format!("Ollama stream error: {err}") };
                        return;
                    }
                    Ok(None) => {
                        let tail = line_buf.finish().into_iter().collect::<Vec<_>>();
                        if tail.is_empty() {
                            break 'outer;
                        }
                        (tail, true)
                    }
                    Err(_) => {
                        yield ProviderChunk::Error { error: "Ollama timed out mid-stream.".into() };
                        return;
                    }
                };

                for line in lines {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(chunk) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };

                    if let Some(err_str) = chunk.get("error").and_then(Value::as_str)
                        && !err_str.is_empty()
                    {
                        yield ProviderChunk::Error {
                            error: format!("Ollama stream error: {err_str}"),
                        };
                        return;
                    }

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

                    if let Some(dr) = chunk.get("done_reason").and_then(Value::as_str)
                        && !dr.is_empty()
                    {
                        finish_reason = Some(dr.to_ascii_lowercase());
                    }

                    if chunk.get("done").and_then(Value::as_bool).unwrap_or(false) {
                        break 'outer;
                    }
                }
                if is_eof_tail {
                    break 'outer;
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

            if tool_calls.is_empty()
                && req.tools.as_ref().is_some_and(|t| !t.is_empty())
                && full_content.contains("<tool_call>")
            {
                let (cleaned, inline_calls) = extract_inline_tool_calls(&full_content);
                if !inline_calls.is_empty() {
                    full_content = cleaned;
                    for tc in &inline_calls {
                        yield ProviderChunk::ToolCall { tool_call: tc.clone() };
                    }
                    tool_calls = inline_calls;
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
                finish_reason: finish_reason.or_else(|| Some("stop".to_string())),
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
    use axum::body::Body;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[test]
    fn converts_assistant_tool_call_arguments_to_json_objects() {
        let tc = ToolCall::function("c1", "list_dir", r#"{"path":"src"}"#);
        let msgs = vec![
            ChatMessage::user("list src"),
            ChatMessage::assistant_with_tools("", vec![tc]),
            ChatMessage::tool("c1", "list_dir", r#"{"ok":true}"#),
        ];
        let out = OllamaProvider::convert_messages(&msgs);
        assert!(out[1]["tool_calls"][0]["function"]["arguments"].is_object());
        assert_eq!(out[1]["tool_calls"][0]["function"]["arguments"]["path"], "src");
        assert_eq!(out[2]["tool_name"], "list_dir");
    }

    #[tokio::test]
    async fn mock_ollama_retries_without_think_on_http_400_and_sends_object_args() {
        let seen_bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = Router::new().route(
            "/api/chat",
            post({
                let seen_bodies = seen_bodies.clone();
                move |axum::Json(body): axum::Json<Value>| {
                    let seen_bodies = seen_bodies.clone();
                    async move {
                        seen_bodies.lock().unwrap().push(body.clone());
                        if body.get("think").is_some() {
                            return (
                                StatusCode::BAD_REQUEST,
                                Body::from(r#"{"error":"model does not support thinking"}"#),
                            );
                        }
                        (
                            StatusCode::OK,
                            Body::from("{\"message\":{\"content\":\"Clean reply — ok\"},\"done\":true}\n"),
                        )
                    }
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut cfg = AppConfig::default();
        cfg.set_provider_url(ProviderKind::Ollama, &format!("http://{addr}"));
        cfg.set_provider_model(ProviderKind::Ollama, "devstral-small-2", false);
        let prov = OllamaProvider::from_config(&cfg);

        let tc = ToolCall::function("c1", "read_file", r#"{"path":"Cargo.toml"}"#);
        let req = ChatRequest::new(vec![
            ChatMessage::user("read Cargo.toml"),
            ChatMessage::assistant_with_tools("", vec![tc]),
            ChatMessage::tool("c1", "read_file", r#"{"ok":true}"#),
        ]);
        let chunks: Vec<ProviderChunk> = prov
            .chat_stream(req, CancellationToken::new())
            .collect()
            .await;

        assert!(chunks.iter().any(|c| matches!(c, ProviderChunk::Token { content } if content.contains("Clean reply"))));
        let bodies = seen_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].get("think").is_some());
        assert!(bodies[1].get("think").is_none());
        assert!(bodies[1]["messages"][1]["tool_calls"][0]["function"]["arguments"].is_object());
    }
}

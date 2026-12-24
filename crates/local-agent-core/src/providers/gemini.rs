use crate::config::{AppConfig, DEFAULT_GEMINI_URL};
use crate::context::ContextProfile;
use crate::providers::utf8_stream::Utf8LineBuffer;
use crate::providers::{ChatRequest, LlmProvider, ProviderStream};
use crate::types::{ChatMessage, ConnectionTestResult, ProviderChunk, ProviderKind, Role, ToolCall};
use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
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
    pub overload_max_retries: usize,
    pub overload_retry_delay_secs: f64,
    thinking_config_rejected: AtomicBool,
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
            overload_max_retries: cfg.timeouts.overload_max_retries,
            overload_retry_delay_secs: cfg.timeouts.overload_retry_delay_secs,
            thinking_config_rejected: AtomicBool::new(false),
            client,
        }
    }

    fn build_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !self.api_key.is_empty()
            && let Ok(val) = HeaderValue::from_str(self.api_key.trim())
        {
            headers.insert(HeaderName::from_static("x-goog-api-key"), val);
        }
        headers
    }

    fn is_gemini_3_or_4(model_name: &str) -> bool {
        let low = model_name.to_ascii_lowercase();
        low.starts_with("gemini-4") || low.starts_with("gemini-3")
    }

    pub fn thinking_config_for(model_name: &str, enable_thinking: bool) -> Option<Value> {
        let low = model_name.to_ascii_lowercase();
        if low.starts_with("gemini-4") {
            if enable_thinking {
                Some(json!({ "thinkingLevel": "HIGH", "includeThoughts": true }))
            } else {
                Some(json!({ "thinkingLevel": "LOW", "includeThoughts": false }))
            }
        } else if low.starts_with("gemini-3") {
            if enable_thinking {
                Some(json!({ "thinkingLevel": "HIGH", "includeThoughts": true }))
            } else {
                Some(json!({ "thinkingLevel": "MINIMAL", "includeThoughts": false }))
            }
        } else if low.starts_with("gemini-2.5") {
            if enable_thinking {
                Some(json!({ "thinkingBudget": -1, "includeThoughts": true }))
            } else {
                Some(json!({ "thinkingBudget": 0, "includeThoughts": false }))
            }
        } else {
            None
        }
    }

    fn model_sort_rank(name: &str) -> (u8, String) {
        let low = name.to_ascii_lowercase();
        let rank = if low.starts_with("gemini-4-neon") {
            0
        } else if low.starts_with("gemini-4-hydrogen") {
            1
        } else if low.starts_with("gemini-4-argon") {
            2
        } else if low.starts_with("gemini-4-carbon") {
            3
        } else if low.starts_with("gemini-4") {
            4
        } else if low.starts_with("gemini-3.8") {
            5
        } else if low.starts_with("gemini-3.5") {
            6
        } else if low.starts_with("gemini-3") {
            7
        } else if low.starts_with("gemma-4") {
            8
        } else if low.starts_with("gemini-2.5") {
            9
        } else {
            10
        };
        (rank, low)
    }

    pub fn convert_messages(messages: &[ChatMessage]) -> (Option<Value>, Vec<Value>) {
        Self::convert_messages_for_model(messages, "gemini-3.8-flash")
    }

    pub fn convert_messages_for_model(
        messages: &[ChatMessage],
        model_name: &str,
    ) -> (Option<Value>, Vec<Value>) {
        let mut system_parts: Vec<Value> = Vec::new();
        let mut contents: Vec<Value> = Vec::new();
        let needs_sig_fallback = Self::is_gemini_3_or_4(model_name);

        let push_role_parts = |contents: &mut Vec<Value>, role: &str, mut parts: Vec<Value>| {
            if parts.is_empty() {
                return;
            }
            if let Some(last) = contents.last_mut()
                && last.get("role").and_then(Value::as_str) == Some(role)
                && let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut)
            {
                existing.append(&mut parts);
                return;
            }
            contents.push(json!({
                "role": role,
                "parts": parts,
            }));
        };

        for msg in messages {
            match msg.role {
                Role::System => {
                    if !msg.content.trim().is_empty() {
                        system_parts.push(json!({"text": msg.content}));
                    }
                }
                Role::User => {
                    let mut parts = vec![json!({"text": msg.content})];
                    if !msg.attachments.is_empty() {
                        for img in crate::vision::encode_message_images(&msg.attachments) {
                            parts.push(json!({
                                "inlineData": {
                                    "mimeType": img.mime_type,
                                    "data": img.base64_data,
                                }
                            }));
                        }
                    }
                    push_role_parts(&mut contents, "user", parts);
                }
                Role::Assistant => {
                    let mut parts = Vec::new();
                    if !msg.content.is_empty() {
                        parts.push(json!({"text": msg.content}));
                    }
                    for tc in &msg.tool_calls {
                        let args_val: Value = serde_json::from_str::<Value>(&tc.function.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        let mut part = json!({
                            "functionCall": {
                                "name": tc.function.name,
                                "args": args_val
                            }
                        });
                        if let Some(ref sig) = tc.thought_signature {
                            part["thoughtSignature"] = json!(sig);
                        } else if needs_sig_fallback {
                            part["thoughtSignature"] = json!("skip_thought_signature_validator");
                        }
                        parts.push(part);
                    }
                    push_role_parts(&mut contents, "model", parts);
                }
                Role::Tool => {
                    let tool_name = msg.name.as_deref().unwrap_or("tool");
                    let res_obj = match serde_json::from_str::<Value>(&msg.content) {
                        Ok(Value::Object(map)) => Value::Object(map),
                        Ok(other) => json!({"output": other}),
                        Err(_) => json!({"result": msg.content}),
                    };
                    push_role_parts(
                        &mut contents,
                        "user",
                        vec![json!({
                            "functionResponse": {
                                "name": tool_name,
                                "response": res_obj
                            }
                        })],
                    );
                }
            }
        }

        let system_instruction = if system_parts.is_empty() {
            None
        } else {
            Some(json!({ "parts": system_parts }))
        };

        (system_instruction, contents)
    }

    fn sanitize_schema(val: &Value) -> Value {
        match val {
            Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (k, v) in map {
                    if matches!(k.as_str(), "additionalProperties" | "$schema" | "default") {
                        continue;
                    }
                    out.insert(k.clone(), Self::sanitize_schema(v));
                }
                Value::Object(out)
            }
            Value::Array(arr) => Value::Array(arr.iter().map(Self::sanitize_schema).collect()),
            other => other.clone(),
        }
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
                let params = f
                    .get("parameters")
                    .map(Self::sanitize_schema)
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                Some(json!({
                    "name": f.get("name")?,
                    "description": f.get("description").and_then(Value::as_str).unwrap_or(""),
                    "parameters": params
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

        let url = format!("{}/models", self.base_url.trim_end_matches('/'));
        let req_fut = self
            .client
            .get(&url)
            .headers(self.build_headers())
            .timeout(self.connect_timeout)
            .send();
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
                let mut models: Vec<String> = serde_json::from_slice::<Value>(&bytes)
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
                    .filter(|name| {
                        let low = name.to_ascii_lowercase();
                        !low.contains("embedding")
                            && !low.contains("aqa")
                            && !low.contains("imagen")
                            && !low.contains("veo")
                            && !low.contains("tts")
                    })
                    .collect();
                models.sort_by_key(|m| Self::model_sort_rank(m));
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

            let model_name = if self.model.trim().is_empty() {
                "gemini-3.8-flash"
            } else {
                self.model.trim()
            };
            let endpoint = format!(
                "{}/models/{model_name}:streamGenerateContent?alt=sse",
                self.base_url.trim_end_matches('/')
            );

            let (system_instruction, contents) =
                Self::convert_messages_for_model(&req.messages, model_name);
            let converted_tools = Self::convert_tools(req.tools.as_deref());
            let headers = self.build_headers();

            let mut use_thinking_cfg = !self.thinking_config_rejected.load(Ordering::Relaxed);
            let max_attempts = 1 + self.overload_max_retries;
            let mut retry_delay = self.overload_retry_delay_secs.max(0.0);
            let mut attempt = 0usize;

            while attempt < max_attempts {
                if cancel.is_cancelled() {
                    return;
                }

                if attempt == 0 {
                    yield ProviderChunk::Status {
                        message: format!("Waiting for Google Gemini ({model_name})..."),
                    };
                }

                let mut gen_cfg = json!({
                    "temperature": req.temperature,
                    "maxOutputTokens": req.max_tokens.unwrap_or(8_192),
                });
                if use_thinking_cfg
                    && let Some(tcfg) = Self::thinking_config_for(model_name, req.enable_thinking)
                {
                    gen_cfg["thinkingConfig"] = tcfg;
                }

                let mut payload = json!({
                    "contents": contents,
                    "generationConfig": gen_cfg,
                });
                if let Some(ref sys) = system_instruction {
                    payload["systemInstruction"] = sys.clone();
                }
                if let Some(ref g_tools) = converted_tools {
                    payload["tools"] = g_tools.clone();
                }

                let req_start = Instant::now();
                let send_fut = self
                    .client
                    .post(&endpoint)
                    .headers(headers.clone())
                    .json(&payload)
                    .send();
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

                    if status == 400
                        && use_thinking_cfg
                        && body.to_ascii_lowercase().contains("thinking")
                    {
                        use_thinking_cfg = false;
                        self.thinking_config_rejected.store(true, Ordering::Relaxed);
                        continue;
                    }

                    if matches!(status, 429 | 500 | 503) && attempt + 1 < max_attempts {
                        yield ProviderChunk::Status {
                            message: format!(
                                "Gemini rate-limited / busy (HTTP {status}) — retrying in {:.1}s ({}/{})...",
                                retry_delay,
                                attempt + 1,
                                max_attempts - 1
                            ),
                        };
                        if retry_delay > 0.0 {
                            tokio::select! {
                                _ = cancel.cancelled() => return,
                                _ = tokio::time::sleep(Duration::from_secs_f64(retry_delay)) => {}
                            }
                            retry_delay = (retry_delay * 2.0).min(10.0);
                        }
                        attempt += 1;
                        continue;
                    }

                    yield ProviderChunk::Error {
                        error: format!(
                            "Gemini API HTTP {status}: {}",
                            body.trim().chars().take(280).collect::<String>()
                        ),
                    };
                    return;
                }

                let mut byte_stream = resp.bytes_stream();
                let mut line_buf = Utf8LineBuffer::new();
                let mut full_content = String::new();
                let mut full_thinking = String::new();
                let mut tool_calls: Vec<ToolCall> = Vec::new();
                let mut finish_reason: Option<String> = None;
                let mut first_token_at: Option<Instant> = None;
                let mut emitted_chars = 0usize;

                loop {
                    let next_item = tokio::select! {
                        _ = cancel.cancelled() => return,
                        item = tokio::time::timeout(self.read_timeout, byte_stream.next()) => item,
                    };

                    let (lines, is_eof_tail): (Vec<String>, bool) = match next_item {
                        Ok(Some(Ok(b))) => (line_buf.push_bytes(&b), false),
                        Ok(Some(Err(err))) => {
                            yield ProviderChunk::Error { error: format!("Gemini stream error: {err}") };
                            return;
                        }
                        Ok(None) => {
                            let tail = line_buf.finish().into_iter().collect::<Vec<_>>();
                            if tail.is_empty() {
                                break;
                            }
                            (tail, true)
                        }
                        Err(_) => {
                            yield ProviderChunk::Error { error: "Gemini timed out mid-stream.".into() };
                            return;
                        }
                    };

                    for line in lines {
                        let trimmed = line.trim();
                        let Some(data_raw) = trimmed.strip_prefix("data:") else {
                            continue;
                        };
                        let Ok(chunk) = serde_json::from_str::<Value>(data_raw.trim()) else {
                            continue;
                        };

                        if let Some(err_obj) = chunk.get("error").filter(|v| !v.is_null()) {
                            let msg = err_obj
                                .get("message")
                                .and_then(Value::as_str)
                                .map(String::from)
                                .unwrap_or_else(|| err_obj.to_string());
                            yield ProviderChunk::Error {
                                error: format!("Gemini stream error: {msg}"),
                            };
                            return;
                        }

                        if let Some(block) = chunk
                            .get("promptFeedback")
                            .and_then(|pf| pf.get("blockReason"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            yield ProviderChunk::Error {
                                error: format!("Gemini blocked prompt: {block}"),
                            };
                            return;
                        }

                        let Some(cand0) = chunk
                            .get("candidates")
                            .and_then(Value::as_array)
                            .and_then(|c| c.first())
                        else {
                            continue;
                        };

                        if let Some(fr) = cand0.get("finishReason").and_then(Value::as_str)
                            && !fr.is_empty()
                        {
                            finish_reason = Some(match fr {
                                "MAX_TOKENS" => "length".to_string(),
                                "STOP" => "stop".to_string(),
                                other => other.to_ascii_lowercase(),
                            });
                        }

                        let Some(parts) = cand0
                            .get("content")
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
                                let mut tc = ToolCall::function(
                                    format!("call_{name}_{}", tool_calls.len()),
                                    name,
                                    args_str,
                                );
                                tc.thought_signature = part
                                    .get("thoughtSignature")
                                    .or_else(|| part.get("thought_signature"))
                                    .and_then(Value::as_str)
                                    .map(String::from);
                                tool_calls.push(tc.clone());
                                yield ProviderChunk::ToolCall { tool_call: tc };
                            }
                        }
                    }
                    if is_eof_tail {
                        break;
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
                return;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderMap as AxumHeaders, StatusCode};
    use axum::routing::{get, post};
    use axum::Router;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    async fn spawn_mock_gemini(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[test]
    fn converts_parallel_tools_thought_signature_and_thinking_config() {
        let mut tc1 = ToolCall::function("c1", "list_dir", r#"{"path":"."}"#);
        tc1.thought_signature = Some("sig_abc_123".to_string());
        let tc2 = ToolCall::function("c2", "stat_file", r#"{"path":"Cargo.toml"}"#);

        let msgs = vec![
            ChatMessage::system("You are helpful."),
            ChatMessage::user("Inspect workspace"),
            ChatMessage::assistant_with_tools("", vec![tc1, tc2]),
            ChatMessage::tool("c1", "list_dir", r#"{"ok": true}"#),
            ChatMessage::tool("c2", "stat_file", r#"{"ok": true, "size": 42}"#),
        ];

        let (sys, contents) = GeminiProvider::convert_messages_for_model(&msgs, "gemini-4-neon");
        assert_eq!(sys.unwrap()["parts"][0]["text"], "You are helpful.");
        // Parallel tool results MUST be grouped into a single user turn!
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "sig_abc_123");
        assert_eq!(
            contents[1]["parts"][1]["thoughtSignature"],
            "skip_thought_signature_validator"
        );
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(contents[2]["parts"].as_array().unwrap().len(), 2);
        assert_eq!(contents[2]["parts"][0]["functionResponse"]["name"], "list_dir");
        assert_eq!(contents[2]["parts"][1]["functionResponse"]["name"], "stat_file");

        // Gemini 4 / 3.8 use thinkingLevel, legacy 2.5 uses thinkingBudget
        let cfg4 = GeminiProvider::thinking_config_for("gemini-4-neon", true).unwrap();
        assert_eq!(cfg4["thinkingLevel"], "HIGH");
        assert_eq!(cfg4["includeThoughts"], true);

        let cfg38_off = GeminiProvider::thinking_config_for("gemini-3.8-flash", false).unwrap();
        assert_eq!(cfg38_off["thinkingLevel"], "MINIMAL");

        let cfg25 = GeminiProvider::thinking_config_for("gemini-2.5-flash", true).unwrap();
        assert_eq!(cfg25["thinkingBudget"], -1);
    }

    #[tokio::test]
    async fn mock_gemini_captures_thought_signature_header_sort_and_retries_429() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let captured_headers = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured_body = Arc::new(Mutex::new(Option::<Value>::None));

        let app = Router::new()
            .route(
                "/models",
                get({
                    let captured_headers = captured_headers.clone();
                    move |headers: AxumHeaders| {
                        let captured_headers = captured_headers.clone();
                        async move {
                            if let Some(k) = headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) {
                                captured_headers.lock().unwrap().push(k.to_string());
                            }
                            axum::Json(json!({
                                "models": [
                                    {"name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"]},
                                    {"name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"]},
                                    {"name": "models/gemini-3.8-flash", "supportedGenerationMethods": ["generateContent"]},
                                    {"name": "models/gemini-4-neon", "supportedGenerationMethods": ["generateContent"]}
                                ]
                            }))
                        }
                    }
                }),
            )
            .route(
                "/models/gemini-4-neon:streamGenerateContent",
                post({
                    let attempts = attempts.clone();
                    let captured_body = captured_body.clone();
                    move |axum::Json(body): axum::Json<Value>| {
                        let attempts = attempts.clone();
                        let captured_body = captured_body.clone();
                        async move {
                            let n = attempts.fetch_add(1, Ordering::SeqCst);
                            *captured_body.lock().unwrap() = Some(body);
                            if n == 0 {
                                return (
                                    StatusCode::TOO_MANY_REQUESTS,
                                    [(CONTENT_TYPE, "application/json")],
                                    Body::from(r#"{"error":{"message":"rate limit"}}"#),
                                );
                            }
                            let sse = concat!(
                                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Thinking...\",\"thought\":true}]}}]}\n\n",
                                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"list_dir\",\"args\":{\"path\":\".\"}},\"thoughtSignature\":\"sig_xyz_999\"}]}}]}\n\n"
                            );
                            (
                                StatusCode::OK,
                                [(CONTENT_TYPE, "text/event-stream")],
                                Body::from(sse),
                            )
                        }
                    }
                }),
            );

        let url = spawn_mock_gemini(app).await;
        let mut cfg = AppConfig::default();
        cfg.providers.gemini.api_key = "test-gemini-key".to_string();
        cfg.providers.gemini.model = "gemini-4-neon".to_string();
        cfg.timeouts.overload_max_retries = 2;
        cfg.timeouts.overload_retry_delay_secs = 0.01;

        let mut prov = GeminiProvider::from_config(&cfg);
        prov.base_url = url;

        let conn = prov.test_connection(CancellationToken::new()).await;
        assert!(conn.ok);
        assert_eq!(conn.models[0], "gemini-4-neon");
        assert_eq!(conn.models[1], "gemini-3.8-flash");
        assert_eq!(captured_headers.lock().unwrap().as_slice(), &["test-gemini-key"]);

        let chunks: Vec<ProviderChunk> = prov
            .chat_stream(ChatRequest::new(vec![ChatMessage::user("hi")]), CancellationToken::new())
            .collect()
            .await;

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let tc = chunks
            .iter()
            .find_map(|c| match c {
                ProviderChunk::ToolCall { tool_call } => Some(tool_call.clone()),
                _ => None,
            })
            .expect("captured tool call");
        assert_eq!(tc.thought_signature.as_deref(), Some("sig_xyz_999"));

        let sent = captured_body.lock().unwrap().clone().unwrap();
        assert_eq!(
            sent["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "HIGH"
        );
    }
}

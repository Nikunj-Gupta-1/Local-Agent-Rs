use crate::config::{
    normalize_magnitude_url, normalize_openai_base_url, AppConfig, DEFAULT_OPENAI_COMPAT_URL,
    DEFAULT_OPENROUTER_URL,
};
use crate::context::{compute_safe_max_tokens, estimate_request_tokens, ContextProfile};
use crate::providers::think_parser::{ThinkSegmentKind, ThinkTagStreamParser};
use crate::providers::utf8_stream::Utf8LineBuffer;
use crate::providers::{ChatRequest, LlmProvider, ProviderStream};
use crate::types::{ChatMessage, ConnectionTestResult, ProviderChunk, ProviderKind, ToolCall};
use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

static INLINE_TOOL_CALL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<tool_call>\s*(\{.*?\})\s*</tool_call>").expect("valid inline tool call regex")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiPreset {
    Magnitude,
    OpenRouter,
    OpenAiCompatible,
}

impl OpenAiPreset {
    pub fn kind(self) -> ProviderKind {
        match self {
            Self::Magnitude => ProviderKind::Magnitude,
            Self::OpenRouter => ProviderKind::Openrouter,
            Self::OpenAiCompatible => ProviderKind::OpenaiCompatible,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Magnitude => "Magnitude",
            Self::OpenRouter => "OpenRouter",
            Self::OpenAiCompatible => "OpenAI-compatible endpoint",
        }
    }

    pub fn require_api_key(self) -> bool {
        matches!(self, Self::OpenRouter)
    }
}

#[derive(Debug)]
pub struct OpenAiCompatProvider {
    pub preset: OpenAiPreset,
    pub url: String,
    pub api_key: String,
    pub model: String,
    pub context_window: usize,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub send_thinking_control: bool,
    pub overload_max_retries: usize,
    pub overload_retry_delay_secs: f64,
    pub site_url: Option<String>,
    pub app_name: Option<String>,
    thinking_control_rejected: AtomicBool,
    vision_rejected: AtomicBool,
    client: reqwest::Client,
}

impl OpenAiCompatProvider {
    pub fn from_config(cfg: &AppConfig, preset: OpenAiPreset) -> Self {
        let kind = preset.kind();
        let settings = cfg.provider_settings(kind);
        let url = match preset {
            OpenAiPreset::Magnitude => normalize_magnitude_url(&settings.url),
            OpenAiPreset::OpenRouter => {
                normalize_openai_base_url(&settings.url, DEFAULT_OPENROUTER_URL)
            }
            OpenAiPreset::OpenAiCompatible => {
                normalize_openai_base_url(&settings.url, DEFAULT_OPENAI_COMPAT_URL)
            }
        };
        let api_key = cfg.resolved_api_key(kind);
        let profile = ContextProfile::for_mode(cfg.context_mode, settings.context_window);
        let connect_timeout = Duration::from_secs(cfg.timeouts.connect_secs.max(2));
        let read_timeout = Duration::from_secs(cfg.timeouts.read_secs.max(15));

        let client = reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .build()
            .expect("reqwest client builds");

        Self {
            preset,
            url,
            api_key,
            model: settings.model.clone(),
            context_window: profile.context_window,
            connect_timeout,
            read_timeout,
            send_thinking_control: cfg.agents.send_thinking_control,
            overload_max_retries: cfg.timeouts.overload_max_retries,
            overload_retry_delay_secs: cfg.timeouts.overload_retry_delay_secs,
            site_url: settings.site_url.clone(),
            app_name: settings.app_name.clone(),
            thinking_control_rejected: AtomicBool::new(false),
            vision_rejected: AtomicBool::new(false),
            client,
        }
    }

    /// Serialize messages for OpenAI-compatible `/chat/completions`, emitting multimodal
    /// `image_url` content parts for image attachments on recent user turns when `include_images` is true.
    pub fn convert_messages(messages: &[ChatMessage], include_images: bool) -> (Vec<Value>, bool) {
        let mut has_images = false;
        // Only attach base64 image payloads on the latest 2 user messages that have images
        let image_indices: Vec<usize> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.role == crate::types::Role::User
                    && m.attachments
                        .iter()
                        .any(|a| a.kind == crate::types::AttachmentKind::Image)
            })
            .map(|(i, _)| i)
            .collect();
        let active_img_cutoff = image_indices
            .len()
            .saturating_sub(2);
        let active_img_set: std::collections::HashSet<usize> = image_indices
            .into_iter()
            .skip(active_img_cutoff)
            .collect();

        let out = messages
            .iter()
            .enumerate()
            .map(|(idx, msg)| {
                let role = match msg.role {
                    crate::types::Role::System => "system",
                    crate::types::Role::User => "user",
                    crate::types::Role::Assistant => "assistant",
                    crate::types::Role::Tool => "tool",
                };
                let mut obj = json!({ "role": role });
                if include_images && active_img_set.contains(&idx) {
                    let encoded = crate::vision::encode_message_images(&msg.attachments);
                    if !encoded.is_empty() {
                        has_images = true;
                        let mut parts = vec![json!({ "type": "text", "text": msg.content })];
                        for img in encoded {
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:{};base64,{}", img.mime_type, img.base64_data)
                                }
                            }));
                        }
                        obj["content"] = Value::Array(parts);
                    } else {
                        obj["content"] = json!(msg.content);
                    }
                } else {
                    obj["content"] = json!(msg.content);
                }
                if !msg.tool_calls.is_empty() {
                    obj["tool_calls"] = json!(msg.tool_calls);
                }
                if let Some(ref tc_id) = msg.tool_call_id {
                    obj["tool_call_id"] = json!(tc_id);
                }
                if let Some(ref name) = msg.name {
                    obj["name"] = json!(name);
                }
                obj
            })
            .collect();
        (out, has_images)
    }

    fn build_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !self.api_key.is_empty()
            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", self.api_key))
        {
            headers.insert(AUTHORIZATION, val);
        }
        if self.preset == OpenAiPreset::OpenRouter {
            if let Some(ref site) = self.site_url
                && !site.trim().is_empty()
                && let Ok(val) = HeaderValue::from_str(site.trim())
            {
                headers.insert(HeaderName::from_static("http-referer"), val);
            }
            if let Some(ref app) = self.app_name
                && !app.trim().is_empty()
                && let Ok(val) = HeaderValue::from_str(app.trim())
            {
                headers.insert(HeaderName::from_static("x-title"), val);
            }
        }
        headers
    }

    fn is_retryable_overload(msg: &str) -> bool {
        let low = msg.to_ascii_lowercase();
        [
            "overloaded",
            "service unavailable",
            "please retry",
            "bytes are required",
            "try again",
        ]
        .iter()
        .any(|m| low.contains(m))
    }

    fn is_retryable_prefix_error(msg: &str) -> bool {
        let low = msg.to_ascii_lowercase();
        [
            "prefix hit is no longer cached",
            "no longer cached",
            "residency:",
        ]
        .iter()
        .any(|m| low.contains(m))
    }

    fn bust_prefix_cache(messages: &[ChatMessage], attempt: usize) -> Vec<ChatMessage> {
        let mut cloned = messages.to_vec();
        if let Some(first) = cloned.first_mut() {
            let trimmed = first.content.trim_start_matches(' ');
            first.content = format!("{}{trimmed}", " ".repeat(attempt.max(1)));
        }
        cloned
    }

    fn extract_error_detail(body: &str) -> String {
        if let Ok(val) = serde_json::from_str::<Value>(body) {
            if let Some(err) = val.get("error") {
                if let Some(msg) = err.get("message").and_then(Value::as_str) {
                    return msg.to_string();
                }
                if let Some(s) = err.as_str() {
                    return s.to_string();
                }
                return err.to_string();
            }
            if let Some(detail) = val
                .get("detail")
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
            {
                return detail.to_string();
            }
        }
        body.trim().chars().take(250).collect()
    }
}

/// Optional fallback parser for small quantized models (e.g., 1.7B GGUF) that emit
/// `<tool_call>{"name": "...", "arguments": {...}}</tool_call>` inside plain content.
pub fn extract_inline_tool_calls(text: &str) -> (String, Vec<ToolCall>) {
    let mut calls = Vec::new();
    for cap in INLINE_TOOL_CALL_RE.captures_iter(text) {
        if let Some(json_str) = cap.get(1).map(|m| m.as_str())
            && let Ok(val) = serde_json::from_str::<Value>(json_str)
            && let Some(name) = val.get("name").and_then(Value::as_str)
        {
            let args_val = val.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let args_str = match args_val {
                Value::String(s) => s,
                other => other.to_string(),
            };
            calls.push(ToolCall::function(
                format!("call_{}", &Uuid::new_v4().simple().to_string()[..8]),
                name,
                args_str,
            ));
        }
    }
    if calls.is_empty() {
        return (text.to_string(), calls);
    }
    let cleaned = INLINE_TOOL_CALL_RE.replace_all(text, "").trim().to_string();
    (cleaned, calls)
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    fn id(&self) -> ProviderKind {
        self.preset.kind()
    }

    fn label(&self) -> &'static str {
        self.preset.label()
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
        if self.preset.require_api_key() && self.api_key.is_empty() {
            return ConnectionTestResult {
                ok: false,
                message: format!(
                    "{} API key is missing. Add it in Settings or set {}.",
                    self.label(),
                    self.id().env_api_key().unwrap_or("API_KEY")
                ),
                models: Vec::new(),
                normalized_url: Some(self.url.clone()),
            };
        }

        let endpoint = format!("{}/models", self.url);
        let req_fut = self
            .client
            .get(&endpoint)
            .headers(self.build_headers())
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
            Ok(r) => {
                let status = r.status();
                let body_bytes = r.bytes().await.unwrap_or_default();
                let body = String::from_utf8_lossy(&body_bytes);

                if status.is_success() {
                    let models: Vec<String> = serde_json::from_str::<Value>(&body)
                        .ok()
                        .and_then(|v| v.get("data").and_then(Value::as_array).cloned())
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|m| m.get("id").and_then(Value::as_str).map(String::from))
                        .collect();
                    let count = models.len();
                    let models_out = if models.is_empty() {
                        vec![self.model.clone()]
                    } else {
                        models
                    };
                    return ConnectionTestResult {
                        ok: true,
                        message: format!(
                            "Connected to {} ({count} models available)",
                            self.label()
                        ),
                        models: models_out,
                        normalized_url: Some(self.url.clone()),
                    };
                }

                let detail = Self::extract_error_detail(&body);
                let msg = if status.as_u16() == 401 || status.as_u16() == 403 {
                    format!(
                        "Authentication failed (HTTP {}). Check your API / Network Access Key. {detail}",
                        status.as_u16()
                    )
                } else {
                    format!(
                        "{} responded with HTTP {}: {detail}",
                        self.label(),
                        status.as_u16()
                    )
                };
                ConnectionTestResult {
                    ok: false,
                    message: msg.trim().to_string(),
                    models: Vec::new(),
                    normalized_url: Some(self.url.clone()),
                }
            }
            Err(err) if err.is_timeout() => ConnectionTestResult {
                ok: false,
                message: format!(
                    "Timed out connecting to {} after {}s. Check IP, port, and firewall.",
                    self.url,
                    self.connect_timeout.as_secs()
                ),
                models: Vec::new(),
                normalized_url: Some(self.url.clone()),
            },
            Err(err) => ConnectionTestResult {
                ok: false,
                message: format!(
                    "Cannot reach {} at {}: {err}",
                    self.label(),
                    self.url
                ),
                models: Vec::new(),
                normalized_url: Some(self.url.clone()),
            },
        }
    }

    fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> ProviderStream<'_> {
        Box::pin(stream! {
            if self.preset.require_api_key() && self.api_key.is_empty() {
                yield ProviderChunk::Error {
                    error: format!(
                        "{} API key is missing. Add it in Settings or set {}.",
                        self.label(),
                        self.id().env_api_key().unwrap_or("API_KEY")
                    ),
                };
                return;
            }

            let endpoint = format!("{}/chat/completions", self.url);
            let headers = self.build_headers();
            let est_input = estimate_request_tokens(&req.messages, req.tools.as_deref());
            let safe_max_tokens = compute_safe_max_tokens(
                est_input,
                self.context_window,
                req.max_tokens,
                256,
                512,
            );

            let mut active_messages = req.messages.clone();
            let mut use_thinking_kwargs = !req.enable_thinking
                && self.send_thinking_control
                && !self.thinking_control_rejected.load(Ordering::Relaxed);
            let mut use_vision = !self.vision_rejected.load(Ordering::Relaxed);

            let max_attempts = 1 + self.overload_max_retries;
            let mut retry_delay = self.overload_retry_delay_secs.max(0.0);
            let mut attempt = 0usize;

            while attempt < max_attempts {
                if cancel.is_cancelled() {
                    return;
                }

                if attempt == 0 {
                    yield ProviderChunk::Status {
                        message: format!("Waiting for {} ({})...", self.label(), self.model),
                    };
                }

                let (serialized_messages, sent_images) =
                    Self::convert_messages(&active_messages, use_vision);

                let mut payload = json!({
                    "model": self.model,
                    "messages": serialized_messages,
                    "temperature": req.temperature,
                    "max_tokens": safe_max_tokens,
                    "stream": true,
                });
                if let Some(ref tools) = req.tools
                    && !tools.is_empty()
                {
                    payload["tools"] = Value::Array(tools.clone());
                }
                if use_thinking_kwargs {
                    payload["chat_template_kwargs"] = json!({"enable_thinking": false});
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
                                let msg = if err.is_timeout() {
                                    format!(
                                        "{} timed out (connect={}s, read={}s). The remote model may still be loading or prefilling.",
                                        self.label(),
                                        self.connect_timeout.as_secs(),
                                        self.read_timeout.as_secs()
                                    )
                                } else {
                                    format!("Cannot reach {} at {}: {err}", self.label(), self.url)
                                };
                                yield ProviderChunk::Error { error: msg };
                                return;
                            }
                            Err(_) => {
                                yield ProviderChunk::Error {
                                    error: format!(
                                        "{} timed out waiting for response headers ({}s).",
                                        self.label(),
                                        self.read_timeout.as_secs()
                                    ),
                                };
                                return;
                            }
                        }
                    }
                };

                let status = resp.status();
                if !status.is_success() {
                    let body_bytes = resp.bytes().await.unwrap_or_default();
                    let body = String::from_utf8_lossy(&body_bytes);
                    let detail = Self::extract_error_detail(&body);

                    // Auto-retry once without chat_template_kwargs (does NOT consume overload retry budget)
                    let low_detail = detail.to_ascii_lowercase();
                    let mentions_thinking = low_detail.contains("chat_template")
                        || low_detail.contains("thinking")
                        || low_detail.contains("unknown")
                        || low_detail.contains("unexpected")
                        || low_detail.contains("extra");
                    if status.as_u16() == 400 && use_thinking_kwargs && (mentions_thinking || detail.is_empty()) {
                        use_thinking_kwargs = false;
                        self.thinking_control_rejected.store(true, Ordering::Relaxed);
                        continue;
                    }

                    // Auto-fallback to text-only if active model rejects multimodal image parts
                    if status.as_u16() == 400
                        && sent_images
                        && use_vision
                        && (crate::vision::is_vision_unsupported_error(&detail) || detail.is_empty())
                    {
                        use_vision = false;
                        self.vision_rejected.store(true, Ordering::Relaxed);
                        yield ProviderChunk::Status {
                            message: format!(
                                "{} ({}) does not support Vision images — continuing text-only (switch to Gemma 4 or Gemini to inspect images).",
                                self.label(),
                                self.model
                            ),
                        };
                        continue;
                    }

                    let is_prefix_err = status.as_u16() == 500 && Self::is_retryable_prefix_error(&detail);
                    let is_overload = matches!(status.as_u16(), 429 | 503)
                        || (status.as_u16() == 500 && Self::is_retryable_overload(&detail));

                    if is_prefix_err || is_overload {
                        if attempt + 1 < max_attempts {
                            let reason = if is_prefix_err {
                                active_messages = Self::bust_prefix_cache(&req.messages, attempt + 1);
                                format!(
                                    "{} prefix cache evicted (HTTP {}) — retrying fresh prefill in {:.1}s ({}/{})...",
                                    self.label(),
                                    status.as_u16(),
                                    retry_delay,
                                    attempt + 1,
                                    max_attempts - 1
                                )
                            } else {
                                format!(
                                    "{} busy / freeing memory (HTTP {}) — retrying in {:.1}s ({}/{})...",
                                    self.label(),
                                    status.as_u16(),
                                    retry_delay,
                                    attempt + 1,
                                    max_attempts - 1
                                )
                            };
                            yield ProviderChunk::Status { message: reason };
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

                        let tip = if is_prefix_err {
                            "Tip: Magnitude prefix-cache residency error under tight memory. Try lowering context or refreshing the model."
                        } else {
                            "Tip: Lower Max Output Tokens or close unused chats on the remote host to free request memory."
                        };
                        yield ProviderChunk::Error {
                            error: format!("[{} HTTP {}] {detail}. {tip}", self.label(), status.as_u16()),
                        };
                        return;
                    }

                    let err_msg = match status.as_u16() {
                        401 | 403 => format!(
                            "[{} HTTP {}] Invalid or missing API / Network Access Key. {detail}",
                            self.label(),
                            status.as_u16()
                        ),
                        404 => format!(
                            "[{} HTTP 404] Endpoint or model '{}' not found at {endpoint}. {detail}",
                            self.label(),
                            self.model
                        ),
                        code => format!("[{} HTTP {code}] {detail}", self.label()),
                    };
                    yield ProviderChunk::Error { error: err_msg.trim().to_string() };
                    return;
                }

                // Stream SSE bytes strictly as UTF-8
                let mut byte_stream = resp.bytes_stream();
                let mut line_buf = Utf8LineBuffer::new();
                let mut think_parser = ThinkTagStreamParser::new();
                let mut full_content = String::new();
                let mut full_thinking = String::new();
                let mut partial_calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
                let mut finish_reason: Option<String> = None;
                let mut first_token_at: Option<Instant> = None;
                let mut emitted_chars: usize = 0;
                let mut should_retry = false;
                let mut retry_reason = String::new();

                'stream_loop: loop {
                    let next_item = tokio::select! {
                        _ = cancel.cancelled() => return,
                        item = tokio::time::timeout(self.read_timeout, byte_stream.next()) => item,
                    };

                    let (lines, is_eof_tail): (Vec<String>, bool) = match next_item {
                        Ok(Some(Ok(b))) => (line_buf.push_bytes(&b), false),
                        Ok(Some(Err(err))) => {
                            yield ProviderChunk::Error {
                                error: format!("{} stream read error: {err}", self.label()),
                            };
                            return;
                        }
                        Ok(None) => {
                            let tail = line_buf.finish().into_iter().collect::<Vec<_>>();
                            if tail.is_empty() {
                                break 'stream_loop;
                            }
                            (tail, true)
                        }
                        Err(_) => {
                            yield ProviderChunk::Error {
                                error: format!(
                                    "{} timed out mid-stream after {}s.",
                                    self.label(),
                                    self.read_timeout.as_secs()
                                ),
                            };
                            return;
                        }
                    };

                    for line in lines {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Some(data_raw) = trimmed.strip_prefix("data:") else {
                            continue;
                        };
                        let data_str = data_raw.trim();
                        if data_str.is_empty() {
                            continue;
                        }
                        if data_str == "[DONE]" {
                            break 'stream_loop;
                        }

                        let Ok(chunk) = serde_json::from_str::<Value>(data_str) else {
                            continue;
                        };

                        if let Some(err_obj) = chunk.get("error").filter(|v| !v.is_null()) {
                            let err_msg = err_obj
                                .get("message")
                                .and_then(Value::as_str)
                                .map(String::from)
                                .unwrap_or_else(|| err_obj.to_string());
                            let no_output = full_content.is_empty()
                                && full_thinking.is_empty()
                                && partial_calls.is_empty();
                            let is_prefix = Self::is_retryable_prefix_error(&err_msg);
                            let is_over = Self::is_retryable_overload(&err_msg);

                            if no_output && (is_prefix || is_over) && attempt + 1 < max_attempts {
                                should_retry = true;
                                if is_prefix {
                                    active_messages = Self::bust_prefix_cache(&req.messages, attempt + 1);
                                    retry_reason = format!(
                                        "{} prefix cache evicted — retrying fresh prefill in {:.1}s ({}/{})...",
                                        self.label(),
                                        retry_delay,
                                        attempt + 1,
                                        max_attempts - 1
                                    );
                                } else {
                                    retry_reason = format!(
                                        "{} busy / freeing memory — retrying in {:.1}s ({}/{})...",
                                        self.label(),
                                        retry_delay,
                                        attempt + 1,
                                        max_attempts - 1
                                    );
                                }
                                break 'stream_loop;
                            }

                            yield ProviderChunk::Error {
                                error: format!("[{} stream error] {err_msg}", self.label()),
                            };
                            return;
                        }

                        let Some(choice0) = chunk
                            .get("choices")
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.first())
                        else {
                            continue;
                        };

                        if let Some(fr) = choice0.get("finish_reason").and_then(Value::as_str)
                            && !fr.is_empty()
                        {
                            finish_reason = Some(fr.to_string());
                        }

                        let Some(delta) = choice0.get("delta") else {
                            continue;
                        };

                        let reasoning = delta
                            .get("reasoning_content")
                            .or_else(|| delta.get("reasoning"))
                            .or_else(|| delta.get("thinking"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !reasoning.is_empty() {
                            if first_token_at.is_none() {
                                first_token_at = Some(Instant::now());
                            }
                            emitted_chars += reasoning.chars().count();
                            full_thinking.push_str(reasoning);
                            yield ProviderChunk::Thinking {
                                content: reasoning.to_string(),
                            };
                        }

                        let content = delta.get("content").and_then(Value::as_str).unwrap_or("");
                        if !content.is_empty() {
                            if first_token_at.is_none() {
                                first_token_at = Some(Instant::now());
                            }
                            emitted_chars += content.chars().count();
                            for (kind, piece) in think_parser.feed(content) {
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

                        if let Some(tc_deltas) = delta.get("tool_calls").and_then(Value::as_array) {
                            for tcd in tc_deltas {
                                let explicit_idx = tcd.get("index").and_then(Value::as_u64).map(|v| v as usize);
                                let incoming_id = tcd
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty());

                                let idx = match explicit_idx {
                                    Some(i) => i,
                                    None => {
                                        if let Some(id_str) = incoming_id {
                                            partial_calls
                                                .iter()
                                                .find_map(|(&k, v)| (v.id == id_str).then_some(k))
                                                .unwrap_or_else(|| {
                                                    if partial_calls.is_empty() {
                                                        0
                                                    } else {
                                                        partial_calls.keys().next_back().map(|k| k + 1).unwrap_or(0)
                                                    }
                                                })
                                        } else {
                                            partial_calls.keys().next_back().copied().unwrap_or(0)
                                        }
                                    }
                                };

                                let entry = partial_calls.entry(idx).or_insert_with(|| PartialToolCall {
                                    id: format!("call_{}", &Uuid::new_v4().simple().to_string()[..8]),
                                    name: String::new(),
                                    arguments: String::new(),
                                });
                                if let Some(id_str) = incoming_id {
                                    entry.id = id_str.to_string();
                                }
                                if let Some(fn_delta) = tcd.get("function") {
                                    if let Some(name) = fn_delta.get("name").and_then(Value::as_str)
                                        && !name.is_empty()
                                    {
                                        if entry.name.is_empty() {
                                            entry.name = name.to_string();
                                        } else if entry.name != name {
                                            entry.name.push_str(name);
                                        }
                                    }
                                    if let Some(raw_args) = fn_delta.get("arguments") {
                                        if let Some(s) = raw_args.as_str() {
                                            entry.arguments.push_str(s);
                                        } else if raw_args.is_object() {
                                            entry.arguments.push_str(&raw_args.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if is_eof_tail {
                        break 'stream_loop;
                    }
                }

                if should_retry {
                    yield ProviderChunk::Status { message: retry_reason };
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

                // Flush trailing buffered think tags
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

                let mut tool_calls: Vec<ToolCall> = partial_calls
                    .into_values()
                    .filter(|p| !p.name.trim().is_empty())
                    .map(|p| ToolCall::function(p.id, p.name, p.arguments))
                    .collect();

                // Small-model fallback: extract inline <tool_call>{...}</tool_call> if tools were requested
                if tool_calls.is_empty()
                    && req.tools.as_ref().is_some_and(|t| !t.is_empty())
                    && full_content.contains("<tool_call>")
                {
                    let (cleaned, inline_calls) = extract_inline_tool_calls(&full_content);
                    if !inline_calls.is_empty() {
                        full_content = cleaned;
                        tool_calls = inline_calls;
                    }
                }

                for tc in &tool_calls {
                    yield ProviderChunk::ToolCall { tool_call: tc.clone() };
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
                    finish_reason,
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
    use axum::extract::State;
    use axum::http::{HeaderMap as AxumHeaders, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::sync::{Arc, Mutex};

    async fn spawn_mock_server(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        format!("http://{addr}/inference/v1")
    }

    #[tokio::test]
    async fn handles_utf8_no_charset_null_tool_args_and_think_tags() {
        let app = Router::new().route(
            "/inference/v1/chat/completions",
            post(|| async {
                // Deliberately omit `; charset=utf-8` on Content-Type to mimic Magnitude/llama.cpp!
                let body = concat!(
                    "data:{\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"nk>plan — step’s 1</t\"}}]}\n",
                    "data:{\"choices\":[{\"delta\":{\"content\":\"hink>Hello — café 🚀\"}}]}\n",
                    "data:{\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":null}}]}}]}\n",
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":null,\"arguments\":\"{\\\"path\\\": \"}}]}}]}\n",
                    "data:{\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
                    "data:[DONE]\n"
                );
                (
                    [(CONTENT_TYPE, "text/event-stream")],
                    Body::from(body.as_bytes().to_vec()),
                )
            }),
        );
        let url = spawn_mock_server(app).await;

        let mut cfg = AppConfig::default();
        cfg.set_provider_url(ProviderKind::Magnitude, &url);
        let prov = OpenAiCompatProvider::from_config(&cfg, OpenAiPreset::Magnitude);

        let chunks: Vec<ProviderChunk> = prov
            .chat_stream(ChatRequest::new(vec![ChatMessage::user("hi")]), CancellationToken::new())
            .collect()
            .await;

        let done = chunks
            .iter()
            .find_map(|c| match c {
                ProviderChunk::Done {
                    content,
                    thinking,
                    tool_calls,
                    finish_reason,
                    ..
                } => Some((content, thinking, tool_calls, finish_reason)),
                _ => None,
            })
            .expect("Done chunk");

        assert_eq!(done.0, "Hello — café 🚀");
        assert_eq!(done.1, "plan — step’s 1");
        assert_eq!(done.2.len(), 1);
        assert_eq!(done.2[0].function.name, "read_file");
        assert_eq!(done.2[0].function.arguments, "{\"path\": \"a.rs\"}");
        assert_eq!(done.3.as_deref(), Some("tool_calls"));
    }

    #[tokio::test]
    async fn retries_400_thinking_kwargs_503_overload_and_500_prefix_cache() {
        #[derive(Default)]
        struct MockState {
            calls: Vec<Value>,
        }
        let state = Arc::new(Mutex::new(MockState::default()));

        let app = Router::new()
            .route(
                "/inference/v1/chat/completions",
                post(|State(st): State<Arc<Mutex<MockState>>>, Json(body): Json<Value>| async move {
                    let n = {
                        let mut guard = st.lock().unwrap();
                        guard.calls.push(body);
                        guard.calls.len()
                    };
                    match n {
                        1 => (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {"message": "Unknown field chat_template_kwargs"}})),
                        )
                            .into_response(),
                        2 => (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"error": {"message": "Service unavailable: overloaded"}})),
                        )
                            .into_response(),
                        3 => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({"error": {"message": "internal engine failure: residency: prefix hit is no longer cached."}})),
                        )
                            .into_response(),
                        _ => (
                            [(CONTENT_TYPE, "text/event-stream")],
                            Body::from("data: {\"choices\":[{\"delta\":{\"content\":\"Recovered!\"}}]}\ndata: [DONE]\n"),
                        )
                            .into_response(),
                    }
                }),
            )
            .with_state(state.clone());

        let url = spawn_mock_server(app).await;
        let mut cfg = AppConfig::default();
        cfg.set_provider_url(ProviderKind::Magnitude, &url);
        cfg.timeouts.overload_retry_delay_secs = 0.0;
        cfg.agents.send_thinking_control = true;

        let prov = OpenAiCompatProvider::from_config(&cfg, OpenAiPreset::Magnitude);
        let mut req = ChatRequest::new(vec![
            ChatMessage::system("sys"),
            ChatMessage::user("hi"),
        ]);
        req.enable_thinking = false;

        let chunks: Vec<ProviderChunk> = prov
            .chat_stream(req, CancellationToken::new())
            .collect()
            .await;

        let done_text = chunks.iter().find_map(|c| match c {
            ProviderChunk::Done { content, .. } => Some(content.as_str()),
            _ => None,
        });
        assert_eq!(done_text, Some("Recovered!"));

        let guard = state.lock().unwrap();
        assert_eq!(guard.calls.len(), 4);
        assert!(guard.calls[0].get("chat_template_kwargs").is_some());
        assert!(guard.calls[1].get("chat_template_kwargs").is_none());
        assert_ne!(
            guard.calls[2]["messages"][0]["content"],
            guard.calls[3]["messages"][0]["content"],
            "HTTP 500 residency retry must bust stale prefix cache"
        );
    }

    #[tokio::test]
    async fn openrouter_sends_attribution_headers_and_requires_key() {
        let mut cfg = AppConfig::default();
        cfg.providers.openrouter.api_key.clear();
        let no_key = OpenAiCompatProvider::from_config(&cfg, OpenAiPreset::OpenRouter);
        let chunks: Vec<ProviderChunk> = no_key
            .chat_stream(ChatRequest::new(vec![ChatMessage::user("hi")]), CancellationToken::new())
            .collect()
            .await;
        assert!(matches!(chunks.first(), Some(ProviderChunk::Error { .. })));

        let captured = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let app = Router::new()
            .route(
                "/inference/v1/chat/completions",
                post({
                    let captured = captured.clone();
                    move |headers: AxumHeaders| {
                        let captured = captured.clone();
                        async move {
                            let mut guard = captured.lock().unwrap();
                            for k in ["authorization", "http-referer", "x-title"] {
                                if let Some(v) = headers.get(k).and_then(|h| h.to_str().ok()) {
                                    guard.push((k.to_string(), v.to_string()));
                                }
                            }
                            (
                                [(CONTENT_TYPE, "text/event-stream")],
                                Body::from("data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\ndata: [DONE]\n"),
                            )
                        }
                    }
                }),
            );
        let url = spawn_mock_server(app).await;
        cfg.set_provider_url(ProviderKind::Openrouter, &url);
        cfg.providers.openrouter.api_key = "sk-or-test".to_string();
        let prov = OpenAiCompatProvider::from_config(&cfg, OpenAiPreset::OpenRouter);
        let _chunks: Vec<ProviderChunk> = prov
            .chat_stream(ChatRequest::new(vec![ChatMessage::user("hi")]), CancellationToken::new())
            .collect()
            .await;

        let hdrs = captured.lock().unwrap();
        assert!(hdrs.iter().any(|(k, v)| k == "authorization" && v == "Bearer sk-or-test"));
        assert!(hdrs.iter().any(|(k, _)| k == "http-referer"));
        assert!(hdrs.iter().any(|(k, v)| k == "x-title" && v == "Local Agent"));
    }

    #[tokio::test]
    async fn cancellation_token_aborts_hung_stream_immediately() {
        let app = Router::new().route(
            "/inference/v1/chat/completions",
            post(|| async {
                let s = async_stream::stream! {
                    yield Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                        b"data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n"
                    ));
                    tokio::time::sleep(Duration::from_secs(30)).await;
                };
                ([(CONTENT_TYPE, "text/event-stream")], Body::from_stream(s))
            }),
        );
        let url = spawn_mock_server(app).await;
        let mut cfg = AppConfig::default();
        cfg.set_provider_url(ProviderKind::Magnitude, &url);
        let prov = OpenAiCompatProvider::from_config(&cfg, OpenAiPreset::Magnitude);

        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel_trigger.cancel();
        });

        let start = Instant::now();
        let _chunks: Vec<ProviderChunk> = prov
            .chat_stream(ChatRequest::new(vec![ChatMessage::user("hi")]), cancel)
            .collect()
            .await;
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "Stream must abort immediately upon CancellationToken::cancel()"
        );
    }

    #[test]
    fn extracts_inline_tool_call_fallback_cleanly() {
        let text = "Checking files...\n<tool_call>{\"name\": \"list_dir\", \"arguments\": {\"path\": \".\"}}</tool_call>";
        let (cleaned, calls) = extract_inline_tool_calls(text);
        assert_eq!(cleaned, "Checking files...");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name, "list_dir");
        assert_eq!(calls[0].function.arguments, "{\"path\":\".\"}");
    }

    #[tokio::test]
    async fn separates_parallel_tool_calls_when_index_is_omitted() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"list_dir\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"stat_file\",\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}}]}}]}\n",
            "data: [DONE]\n"
        );
        let app = Router::new().route(
            "/inference/v1/chat/completions",
            post(move || async move { ([(CONTENT_TYPE, "text/event-stream")], Body::from(sse)) }),
        );
        let url = spawn_mock_server(app).await;
        let mut cfg = AppConfig::default();
        cfg.set_provider_url(ProviderKind::OpenaiCompatible, &url);
        let prov = OpenAiCompatProvider::from_config(&cfg, OpenAiPreset::OpenAiCompatible);

        let chunks: Vec<ProviderChunk> = prov
            .chat_stream(ChatRequest::new(vec![ChatMessage::user("check")]), CancellationToken::new())
            .collect()
            .await;

        let calls: Vec<ToolCall> = chunks
            .into_iter()
            .filter_map(|c| match c {
                ProviderChunk::ToolCall { tool_call } => Some(tool_call),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_a");
        assert_eq!(calls[0].function.name, "list_dir");
        assert_eq!(calls[1].id, "call_b");
        assert_eq!(calls[1].function.name, "stat_file");
    }
}

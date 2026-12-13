pub mod gemini;
pub mod ollama;
pub mod openai_compat;
pub mod think_parser;
pub mod utf8_stream;

use crate::config::AppConfig;
use crate::providers::gemini::GeminiProvider;
use crate::providers::ollama::OllamaProvider;
use crate::providers::openai_compat::{OpenAiCompatProvider, OpenAiPreset};
use crate::types::{ChatMessage, ConnectionTestResult, ProviderChunk, ProviderKind};
use async_trait::async_trait;
use futures_util::Stream;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: Option<Vec<Value>>,
    pub temperature: f32,
    pub enable_thinking: bool,
    pub max_tokens: Option<usize>,
}

impl ChatRequest {
    pub fn new(messages: Vec<ChatMessage>) -> Self {
        Self {
            messages,
            tools: None,
            temperature: 0.7,
            enable_thinking: true,
            max_tokens: None,
        }
    }
}

pub type ProviderStream<'a> = Pin<Box<dyn Stream<Item = ProviderChunk> + Send + 'a>>;

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn id(&self) -> ProviderKind;
    fn label(&self) -> &'static str;
    fn model(&self) -> &str;
    fn context_window(&self) -> usize;
    fn endpoint_url(&self) -> Option<&str>;
    async fn test_connection(&self, cancel: CancellationToken) -> ConnectionTestResult;
    fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> ProviderStream<'_>;
}

/// Construct the concrete async provider for `kind` from `AppConfig`.
pub fn build_provider(cfg: &AppConfig, kind: ProviderKind) -> Arc<dyn LlmProvider> {
    match kind {
        ProviderKind::Magnitude => {
            Arc::new(OpenAiCompatProvider::from_config(cfg, OpenAiPreset::Magnitude))
        }
        ProviderKind::Openrouter => {
            Arc::new(OpenAiCompatProvider::from_config(cfg, OpenAiPreset::OpenRouter))
        }
        ProviderKind::OpenaiCompatible => Arc::new(OpenAiCompatProvider::from_config(
            cfg,
            OpenAiPreset::OpenAiCompatible,
        )),
        ProviderKind::Ollama => Arc::new(OllamaProvider::from_config(cfg)),
        ProviderKind::Gemini => Arc::new(GeminiProvider::from_config(cfg)),
    }
}

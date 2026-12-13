use futures_util::StreamExt;
use local_agent_core::config::AppConfig;
use local_agent_core::providers::{build_provider, ChatRequest};
use local_agent_core::types::{ChatMessage, ContextMode, ProviderChunk, ProviderKind};
use tokio_util::sync::CancellationToken;

/// Live smoke test against Magnitude (set `MAGNITUDE_TEST_URL`, default `127.0.0.1:10100`, LFM3-1.7B-QAD-Q4_0, 128k).
/// Run with:
///   MAGNITUDE_TEST_URL=127.0.0.1 cargo test -p local-agent-core --test stage2_live_magnitude -- --ignored --nocapture
#[tokio::test]
#[ignore = "live network test against Magnitude server"]
async fn live_magnitude_connect_and_clean_utf8_stream() {
    let url = std::env::var("MAGNITUDE_TEST_URL").unwrap_or_else(|_| "127.0.0.1".to_string());
    let model = std::env::var("MAGNITUDE_TEST_MODEL")
        .unwrap_or_else(|_| "hf:LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-QAD-Q4_0.gguf".to_string());

    let mut cfg = AppConfig {
        active_provider: ProviderKind::Magnitude,
        context_mode: ContextMode::High,
        ..Default::default()
    };
    cfg.set_provider_url(ProviderKind::Magnitude, &url);
    cfg.set_provider_model(ProviderKind::Magnitude, &model, true);

    let prov = build_provider(&cfg, ProviderKind::Magnitude);
    let conn = prov.test_connection(CancellationToken::new()).await;
    println!("Connection result: {conn:?}");
    assert!(conn.ok, "Expected Magnitude connection ok: {}", conn.message);
    assert!(
        conn.models.iter().any(|m| m.contains("LFM3-1.7B")),
        "Expected LFM3-1.7B in discovered models: {:?}",
        conn.models
    );

    let mut req = ChatRequest::new(vec![ChatMessage::user(
        "Reply in one short sentence using an em-dash (—) and a curly apostrophe (it’s) explaining what Rust is.",
    )]);
    req.enable_thinking = false;
    req.max_tokens = Some(128);

    let chunks: Vec<ProviderChunk> = prov
        .chat_stream(req, CancellationToken::new())
        .collect()
        .await;

    let mut final_text = String::new();
    let mut ttft = None;
    let mut tps = None;
    for chunk in chunks {
        match chunk {
            ProviderChunk::Done {
                content,
                ttft_ms,
                tok_per_sec,
                ..
            } => {
                final_text = content;
                ttft = ttft_ms;
                tps = tok_per_sec;
            }
            ProviderChunk::Error { error } => panic!("Provider stream error: {error}"),
            _ => {}
        }
    }

    println!("Live LFM3 reply: {final_text}");
    println!("Telemetry: ttft_ms={ttft:?}, tok_per_sec={tps:?}");
    assert!(!final_text.trim().is_empty(), "Expected non-empty reply");
    assert!(
        !final_text.contains("â€") && !final_text.contains("Ã"),
        "Found UTF-8 mojibake in live Magnitude output: {final_text}"
    );
}

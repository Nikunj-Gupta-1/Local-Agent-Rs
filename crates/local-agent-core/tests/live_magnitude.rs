use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::AppConfig;
use local_agent_core::types::{
    AgentEvent, ClassifierMode, ContextMode, HitlResponse, ProviderKind, SafetyMode,
};
use std::time::{Duration, Instant};

fn build_live_engine(td: &tempfile::TempDir, safety: SafetyMode, classifier: ClassifierMode) -> AgentEngine {
    let url = std::env::var("MAGNITUDE_TEST_URL").unwrap_or_else(|_| "127.0.0.1".to_string());
    let model = std::env::var("MAGNITUDE_TEST_MODEL")
        .unwrap_or_else(|_| "hf:LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-QAD-Q4_0.gguf".to_string());

    let mut cfg = AppConfig {
        active_provider: ProviderKind::Magnitude,
        context_mode: ContextMode::High,
        safety_mode: safety,
        ..Default::default()
    };
    cfg.set_provider_url(ProviderKind::Magnitude, &url);
    cfg.set_provider_model(ProviderKind::Magnitude, &model, true);
    cfg.workspace.roots = vec![td.path().to_path_buf()];
    cfg.workspace.output_dir = td.path().join("output");
    cfg.workspace.data_dir = td.path().join("data");
    cfg.workspace.log_dir = td.path().join("logs");
    cfg.agents.classifier_mode = classifier;
    cfg.agents.enable_thinking = false;
    cfg.agents.planner_discovery_tools = Some(false);
    cfg.agents.critic_enabled = true;
    cfg.agents.max_subtasks = 4;
    cfg.agents.ollama_embeddings = false;

    AgentEngine::new(
        cfg,
        Some(td.path().join("mem.db")),
        Some(td.path().join("sess.db")),
        true,
    )
    .unwrap()
}

/// Full Live E2E Suite against Magnitude (set `MAGNITUDE_TEST_URL`, default `127.0.0.1:10100`, LFM3-1.7B-QAD-Q4_0, 128k).
/// Run with:
///   MAGNITUDE_TEST_URL=127.0.0.1 cargo test --offline -p local-agent-core --test live_magnitude -- --ignored --nocapture
#[tokio::test]
#[ignore = "live E2E test against Magnitude LFM3-1.7B server"]
async fn live_e2e_direct_multiturn_tools_plan_hitl_and_interrupt() {
    let td = tempfile::tempdir().unwrap();
    std::fs::write(
        td.path().join("trips.txt"),
        "Planned Trips 2027:\n1. Tokyo — Ramen & Shibuya (May)\n2. Kyoto — Bamboo Grove & Tea House (June)\nSECRET_CODE=ALPHA_9042\n",
    )
    .unwrap();

    // 1. Direct Q&A + Multi-Turn Follow-up + Session Persistence (F3) + Telemetry (F5)
    let engine = build_live_engine(&td, SafetyMode::Auto, ClassifierMode::DirectOnly);
    let (_, mut rx1) = engine.start_run(
        "Use read_file or search_in_files to find the SECRET_CODE in trips.txt inside the workspace, then state the code.",
        None,
    );
    let mut reply1 = String::new();
    let mut saw_tool = false;
    let mut saw_metrics = false;
    while let Some(ev) = rx1.recv().await {
        match ev {
            AgentEvent::Token { content } => reply1.push_str(&content),
            AgentEvent::ToolResult { name, ok, .. } => {
                println!("  [live tool] {name} ok={ok}");
                saw_tool = true;
            }
            AgentEvent::UsageMetrics { metrics } => {
                if metrics.ttft_ms.is_some() {
                    println!(
                        "  [live metrics] input~{} tok, ctx={}, ttft={:?}ms, tps={:?}",
                        metrics.estimated_input_tokens,
                        metrics.context_window,
                        metrics.ttft_ms,
                        metrics.tok_per_sec
                    );
                    saw_metrics = true;
                }
            }
            AgentEvent::Error { error } => panic!("Live turn 1 error: {error}"),
            _ => {}
        }
    }
    println!("Live Turn 1 reply: {reply1}");
    assert!(saw_tool, "Expected LFM3-1.7B to call a workspace file tool");
    assert!(saw_metrics, "Expected live F5 UsageMetrics telemetry");
    assert!(
        reply1.contains("ALPHA_9042"),
        "Expected grounded SECRET_CODE from trips.txt, got: {reply1}"
    );
    assert!(!reply1.contains("â€") && !reply1.contains("Ã"), "Mojibake detected: {reply1}");

    // Follow-up turn verifying multi-turn session history
    let (_, mut rx2) = engine.start_run(
        "Which two Japanese cities were listed in that same file?",
        None,
    );
    let mut reply2 = String::new();
    while let Some(ev) = rx2.recv().await {
        if let AgentEvent::Token { content } = ev {
            reply2.push_str(&content);
        }
    }
    println!("Live Turn 2 follow-up: {reply2}");
    assert!(
        reply2.contains("Tokyo") || reply2.contains("Kyoto"),
        "Expected follow-up to recall Tokyo/Kyoto, got: {reply2}"
    );
    assert!(!engine.list_sessions(5).is_empty(), "Expected F3 saved session");

    // 2. Multi-Agent PLAN + Safe Mode HITL Plan Approval + Tool Approval + Critic
    let plan_engine = build_live_engine(&td, SafetyMode::Safe, ClassifierMode::AlwaysPlan);
    let (_, mut rx_plan) = plan_engine.start_run(
        "Create a file named greeting.txt containing 'Hello from Local-Agent-Rs' and verify it exists.",
        None,
    );
    let mut saw_plan = false;
    let mut saw_plan_hitl = false;
    let mut saw_complete = false;
    while let Some(ev) = rx_plan.recv().await {
        match &ev {
            AgentEvent::PlanCreated { subtasks, .. } => {
                println!("  [live plan] {} subtasks", subtasks.len());
                saw_plan = true;
            }
            AgentEvent::PlanApprovalRequired { action_id, .. } => {
                saw_plan_hitl = true;
                plan_engine.submit_hitl_response(action_id, HitlResponse::approve());
            }
            AgentEvent::ToolApprovalRequired {
                action_id,
                name,
                diff_preview,
                ..
            } => {
                println!("  [live hitl tool] {name} has_diff={}", diff_preview.is_some());
                plan_engine.submit_hitl_response(action_id, HitlResponse::approve());
            }
            AgentEvent::AskUser { action_id, .. } => {
                plan_engine.submit_hitl_response(action_id, HitlResponse::answer("Proceed with default."));
            }
            AgentEvent::SubtaskEvaluated {
                subtask_id,
                satisfied,
                reason,
                ..
            } => {
                println!("  [live critic] [{subtask_id}] satisfied={satisfied} reason={reason}");
            }
            AgentEvent::Complete { .. } => {
                saw_complete = true;
            }
            AgentEvent::Error { error } => panic!("Live PLAN error: {error}"),
            _ => {}
        }
    }
    assert!(saw_plan && saw_plan_hitl && saw_complete, "Expected full PLAN + HITL + Complete flow");

    // 3. Live Instant Mid-Stream Interrupt Test
    let cancel_engine = build_live_engine(&td, SafetyMode::Auto, ClassifierMode::DirectOnly);
    let (_, mut rx_int) = cancel_engine.start_run(
        "Write a very long 50-paragraph essay about the history of computing.",
        None,
    );
    let mut got_token = false;
    let mut interrupted_at: Option<Instant> = None;
    let mut saw_interrupted = false;
    while let Some(ev) = rx_int.recv().await {
        if matches!(ev, AgentEvent::Token { .. }) && !got_token {
            got_token = true;
            interrupted_at = Some(Instant::now());
            cancel_engine.interrupt();
        }
        if matches!(ev, AgentEvent::Interrupted { .. }) {
            saw_interrupted = true;
        }
    }
    assert!(saw_interrupted, "Expected Interrupted event on live mid-stream cancel");
    if let Some(t) = interrupted_at {
        println!("  [live interrupt] stopped in {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(1), "Live stream must abort rapidly");
    }
}

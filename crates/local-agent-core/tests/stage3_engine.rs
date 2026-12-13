use async_stream::stream;
use async_trait::async_trait;
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::AppConfig;
use local_agent_core::providers::{ChatRequest, LlmProvider, ProviderStream};
use local_agent_core::types::{
    AgentEvent, ClassifierMode, ConnectionTestResult, ContextMode, HitlResponse, ProviderChunk,
    ProviderKind, Role, SafetyMode, ToolCall,
};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

struct ScriptedMultiAgentProvider {
    retried_1: AtomicBool,
}

#[async_trait]
impl LlmProvider for ScriptedMultiAgentProvider {
    fn id(&self) -> ProviderKind {
        ProviderKind::Magnitude
    }
    fn label(&self) -> &'static str {
        "Mock"
    }
    fn model(&self) -> &str {
        "mock-model"
    }
    fn context_window(&self) -> usize {
        65_536
    }
    fn endpoint_url(&self) -> Option<&str> {
        None
    }
    async fn test_connection(&self, _cancel: CancellationToken) -> ConnectionTestResult {
        ConnectionTestResult {
            ok: true,
            message: "ok".into(),
            models: vec!["mock-model".into()],
            normalized_url: None,
        }
    }

    fn chat_stream(&self, req: ChatRequest, _cancel: CancellationToken) -> ProviderStream<'_> {
        let sys_txt = req.messages.first().map(|m| m.content.clone()).unwrap_or_default();
        let last_msg = req.messages.last().cloned();
        let user_txt = last_msg.as_ref().map(|m| m.content.clone()).unwrap_or_default();
        let last_is_tool = last_msg.as_ref().is_some_and(|m| m.role == Role::Tool);
        let retried = &self.retried_1;

        // 1. PlannerAgent initial plan (deliberately out of order to test DAG scheduler!)
        if sys_txt.contains("PlannerAgent") && !user_txt.contains("DYNAMIC REPLANNING") {
            let plan = json!({
                "complexity": "small",
                "reasoning": "Step 2 depends on Step 1",
                "subtasks": [
                    {"id": 2, "title": "Second step", "scope": "Write final file", "depends_on": [1]},
                    {"id": 1, "title": "First step", "scope": "Create note.txt", "depends_on": []}
                ]
            })
            .to_string();
            return Box::pin(stream! {
                yield ProviderChunk::Token { content: plan.clone() };
                yield ProviderChunk::Done {
                    content: plan, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                };
            });
        }

        // 2. PlannerAgent dynamic replan
        if sys_txt.contains("PlannerAgent") && user_txt.contains("DYNAMIC REPLANNING") {
            let revised = json!({
                "complexity": "small",
                "reasoning": "Adapted after Critic feedback",
                "subtasks": [
                    {"id": 3, "title": "Recovered write", "scope": "Write note.txt cleanly", "depends_on": []}
                ]
            })
            .to_string();
            return Box::pin(stream! {
                yield ProviderChunk::Token { content: revised.clone() };
                yield ProviderChunk::Done {
                    content: revised, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                };
            });
        }

        // 3. CriticAgent
        if sys_txt.contains("CriticAgent") {
            let verdict = if (user_txt.contains("ID: 1") || user_txt.contains("[1]"))
                && !retried.swap(true, Ordering::SeqCst)
            {
                json!({"satisfied": false, "reason": "Need clean write step.", "next_action": "Write note.txt", "needs_replan": true})
            } else {
                json!({"satisfied": true, "reason": "Verified output.", "next_action": "", "needs_replan": false})
            }
            .to_string();
            return Box::pin(stream! {
                yield ProviderChunk::Token { content: verdict.clone() };
                yield ProviderChunk::Done {
                    content: verdict, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 10,
                };
            });
        }

        // 4. ExecutorAgent
        if last_is_tool {
            let msg = "Completed subtask cleanly.".to_string();
            return Box::pin(stream! {
                yield ProviderChunk::Token { content: msg.clone() };
                yield ProviderChunk::Done {
                    content: msg, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 5,
                };
            });
        }

        let tc = ToolCall::function(
            "tc_1",
            "write_file",
            json!({"path": "note.txt", "content": "hello world\n"}).to_string(),
        );
        Box::pin(stream! {
            yield ProviderChunk::ToolCall { tool_call: tc.clone() };
            yield ProviderChunk::Done {
                content: String::new(), thinking: String::new(), tool_calls: vec![tc],
                finish_reason: Some("tool_calls".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 5,
            };
        })
    }
}

fn test_engine(td: &tempfile::TempDir) -> AgentEngine {
    let mut cfg = AppConfig {
        active_provider: ProviderKind::Magnitude,
        context_mode: ContextMode::Normal,
        safety_mode: SafetyMode::Safe,
        ..Default::default()
    };
    cfg.workspace.roots = vec![td.path().to_path_buf()];
    cfg.workspace.output_dir = td.path().join("output");
    cfg.workspace.data_dir = td.path().join("data");
    cfg.workspace.log_dir = td.path().join("logs");
    cfg.agents.planner_discovery_tools = Some(false);
    cfg.agents.ollama_embeddings = false;

    AgentEngine::new(
        cfg,
        Some(td.path().join("mem.db")),
        Some(td.path().join("sess.db")),
        false,
    )
    .unwrap()
}

#[tokio::test]
async fn multi_agent_dag_diff_preview_hitl_replan_and_session_persistence() {
    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    engine.set_provider_override(Some(Arc::new(ScriptedMultiAgentProvider {
        retried_1: AtomicBool::new(false),
    })));

    let (_run_id, mut rx) = engine.start_run("build a new utility module", None);
    let mut events = Vec::new();
    let mut saw_diff_preview = false;

    while let Some(ev) = rx.recv().await {
        match &ev {
            AgentEvent::PlanApprovalRequired { action_id, .. } => {
                assert!(engine.submit_hitl_response(action_id, HitlResponse::approve()));
            }
            AgentEvent::ToolApprovalRequired {
                action_id,
                diff_preview,
                ..
            } => {
                if let Some(dp) = diff_preview
                    && dp.added_lines.iter().any(|l| l.contains("hello world"))
                {
                    saw_diff_preview = true;
                }
                assert!(engine.submit_hitl_response(action_id, HitlResponse::approve()));
            }
            _ => {}
        }
        events.push(ev);
    }

    assert!(saw_diff_preview, "write_file approval must attach F4 DiffPreview");
    assert!(events.iter().any(|e| matches!(e, AgentEvent::PlanCreated { .. })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::PlanUpdated { .. })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::SubtaskStatusChanged { .. })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Complete { .. })));

    let starts: Vec<usize> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SubtaskStart { subtask } => Some(subtask.id),
            _ => None,
        })
        .collect();
    assert_eq!(starts[0], 1, "Subtask 1 (depends_on=[]) must run before Subtask 2");
    assert!(starts.contains(&3), "Replanned subtask 3 must execute");
    assert!(td.path().join("note.txt").exists(), "F2 workspace write_file created note.txt");

    // Verify F3 multi-session store saved the completed session
    let sessions = engine.list_sessions(10);
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].title.contains("build a new utility module"));
}

#[tokio::test]
async fn interrupt_while_paused_on_hitl_never_deadlocks() {
    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    engine.set_provider_override(Some(Arc::new(ScriptedMultiAgentProvider {
        retried_1: AtomicBool::new(false),
    })));

    let (_run_id, mut rx) = engine.start_run("build a new utility module", None);
    let start = Instant::now();
    let mut saw_interrupted = false;

    while let Some(ev) = rx.recv().await {
        if matches!(ev, AgentEvent::PlanApprovalRequired { .. }) {
            // Interrupt WITHOUT submitting a HITL response — must unblock immediately!
            engine.interrupt();
        }
        if matches!(ev, AgentEvent::Interrupted { .. }) {
            saw_interrupted = true;
        }
    }

    assert!(saw_interrupted, "Expected Interrupted event when cancelling pending HITL");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "Interrupting a pending HITL gate must unblock instantly with zero deadlock"
    );
}

#[tokio::test]
async fn direct_loop_guarantees_synthesis_empty_recovery_and_history() {
    struct SynthesisAndHistoryMock {
        mode: AtomicUsize, // 0 = always tool then synth, 1 = thinking length cutoff, 2 = history spy
        calls: AtomicUsize,
        target: String,
        seen_histories: Mutex<Vec<Vec<local_agent_core::types::ChatMessage>>>,
    }

    #[async_trait]
    impl LlmProvider for SynthesisAndHistoryMock {
        fn id(&self) -> ProviderKind { ProviderKind::Magnitude }
        fn label(&self) -> &'static str { "Mock" }
        fn model(&self) -> &str { "mock" }
        fn context_window(&self) -> usize { 65_536 }
        fn endpoint_url(&self) -> Option<&str> { None }
        async fn test_connection(&self, _: CancellationToken) -> ConnectionTestResult {
            ConnectionTestResult { ok: true, message: "ok".into(), models: vec![], normalized_url: None }
        }
        fn chat_stream(&self, req: ChatRequest, _: CancellationToken) -> ProviderStream<'_> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let mode = self.mode.load(Ordering::SeqCst);

            if mode == 0 {
                if req.tools.is_some() {
                    let tc = ToolCall::function(
                        format!("tc_{n}"),
                        "stat_file",
                        json!({"path": self.target}).to_string(),
                    );
                    return Box::pin(stream! {
                        yield ProviderChunk::ToolCall { tool_call: tc.clone() };
                        yield ProviderChunk::Done {
                            content: String::new(), thinking: String::new(), tool_calls: vec![tc],
                            finish_reason: Some("tool_calls".into()), ttft_ms: None, tok_per_sec: None, output_tokens_est: 4,
                        };
                    });
                }
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: "Final trip summary from gathered files.".into() };
                    yield ProviderChunk::Done {
                        content: "Final trip summary from gathered files.".into(),
                        thinking: String::new(), tool_calls: vec![], finish_reason: Some("stop".into()),
                        ttft_ms: None, tok_per_sec: None, output_tokens_est: 8,
                    };
                });
            }

            if mode == 1 {
                if n == 1 {
                    return Box::pin(stream! {
                        yield ProviderChunk::Thinking { content: "long reasoning cut off...".into() };
                        yield ProviderChunk::Done {
                            content: String::new(), thinking: "long reasoning cut off...".into(),
                            tool_calls: vec![], finish_reason: Some("length".into()),
                            ttft_ms: None, tok_per_sec: None, output_tokens_est: 10,
                        };
                    });
                }
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: "Recovered final answer.".into() };
                    yield ProviderChunk::Done {
                        content: "Recovered final answer.".into(), thinking: String::new(),
                        tool_calls: vec![], finish_reason: Some("stop".into()),
                        ttft_ms: None, tok_per_sec: None, output_tokens_est: 4,
                    };
                });
            }

            let count = {
                let mut h = self.seen_histories.lock().unwrap();
                h.push(req.messages.clone());
                h.len()
            };
            let reply = if count == 1 {
                "Shows list: Dynasty Show, Acrobatics."
            } else {
                "Top spots: 1. Dynasty Show."
            }
            .to_string();
            Box::pin(stream! {
                yield ProviderChunk::Token { content: reply.clone() };
                yield ProviderChunk::Done {
                    content: reply, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: None, tok_per_sec: None, output_tokens_est: 6,
                };
            })
        }
    }

    let td = tempfile::tempdir().unwrap();
    let sample = td.path().join("trip.txt");
    std::fs::write(&sample, "Tokyo trip in May").unwrap();

    let engine = test_engine(&td);
    let mut cfg = engine.config_snapshot();
    cfg.safety_mode = SafetyMode::Auto;
    cfg.agents.classifier_mode = ClassifierMode::DirectOnly;
    cfg.agents.max_turns_direct = 2;
    engine.update_config(cfg);

    let mock = Arc::new(SynthesisAndHistoryMock {
        mode: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
        target: sample.to_string_lossy().to_string(),
        seen_histories: Mutex::new(Vec::new()),
    });
    engine.set_provider_override(Some(mock.clone()));

    // 1. Tool limit hit -> guaranteed synthesis
    let (_, mut rx) = engine.start_run("summarize trips", None);
    let mut tokens = String::new();
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Token { content } = ev {
            tokens.push_str(&content);
        }
    }
    assert!(tokens.contains("Final trip summary"));

    // 2. Empty thinking cutoff -> automatic recovery
    mock.mode.store(1, Ordering::SeqCst);
    mock.calls.store(0, Ordering::SeqCst);
    let (_, mut rx2) = engine.start_run("summarize trips", None);
    let mut tokens2 = String::new();
    while let Some(ev) = rx2.recv().await {
        if let AgentEvent::Token { content } = ev {
            tokens2.push_str(&content);
        }
    }
    assert!(tokens2.contains("Recovered final answer."));

    // 3. Multi-turn history persists across prompts and clears on reset_session()
    engine.reset_session();
    mock.mode.store(2, Ordering::SeqCst);
    let (_, mut r3) = engine.start_run("summarize china directory", None);
    while r3.recv().await.is_some() {}
    let (_, mut r4) = engine.start_run("tell me top spots", None);
    while r4.recv().await.is_some() {}

    {
        let histories = mock.seen_histories.lock().unwrap();
        assert_eq!(histories.len(), 2);
        let roles: Vec<Role> = histories[1].iter().map(|m| m.role).collect();
        assert_eq!(roles, vec![Role::System, Role::User, Role::Assistant, Role::User]);
        assert!(histories[1][2].content.contains("Dynasty Show"));
    }

    // 4. PermissionError caught cleanly by dispatch_tool_direct
    let outside = engine
        .dispatch_tool_direct("read_file", &json!({"path": "/etc/hosts"}))
        .await;
    assert_eq!(outside["ok"], false);
    assert_eq!(outside["error_type"], "PermissionError");
}

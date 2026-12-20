use async_stream::stream;
use async_trait::async_trait;
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::AppConfig;
use local_agent_core::providers::{ChatRequest, LlmProvider, ProviderStream};
use local_agent_core::types::{
    AgentEvent, AssistantMode, ClassifierMode, ConnectionTestResult, ContextMode, HitlResponse,
    ProviderChunk, ProviderKind, Role, SafetyMode, ToolCall,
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
    engine.set_assistant_mode(AssistantMode::Deep);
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
    engine.set_assistant_mode(AssistantMode::Deep);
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

#[tokio::test]
async fn v15_deep_mode_unbounded_critic_retries_past_three_and_persists_compacted_memory() {
    struct FourAttemptCriticProvider {
        critic_calls: AtomicUsize,
    }

    #[async_trait]
    impl LlmProvider for FourAttemptCriticProvider {
        fn id(&self) -> ProviderKind { ProviderKind::Magnitude }
        fn label(&self) -> &'static str { "MockDeep" }
        fn model(&self) -> &str { "mock-deep" }
        fn context_window(&self) -> usize { 65_536 }
        fn endpoint_url(&self) -> Option<&str> { None }
        async fn test_connection(&self, _: CancellationToken) -> ConnectionTestResult {
            ConnectionTestResult { ok: true, message: "ok".into(), models: vec![], normalized_url: None }
        }
        fn chat_stream(&self, req: ChatRequest, _: CancellationToken) -> ProviderStream<'_> {
            let sys_txt = req.messages.first().map(|m| m.content.clone()).unwrap_or_default();
            let last_is_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);

            if sys_txt.contains("PlannerAgent") {
                let plan = json!({
                    "complexity": "small",
                    "reasoning": "Single writing subtask",
                    "subtasks": [
                        {"id": 1, "title": "Write Chapter 1", "scope": "Write full prose to ch1.md", "depends_on": []}
                    ]
                }).to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: plan.clone() };
                    yield ProviderChunk::Done {
                        content: plan, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                    };
                });
            }

            if sys_txt.contains("CriticAgent") {
                let attempt = self.critic_calls.fetch_add(1, Ordering::SeqCst) + 1;
                let verdict = if attempt < 4 {
                    json!({
                        "satisfied": false,
                        "reason": format!("Attempt {attempt} too short; expand chapter prose."),
                        "next_action": "Write more detailed scenes to ch1.md",
                        "needs_replan": false
                    })
                } else {
                    json!({
                        "satisfied": true,
                        "reason": "Full chapter verified on attempt 4.",
                        "next_action": "",
                        "needs_replan": false
                    })
                }.to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: verdict.clone() };
                    yield ProviderChunk::Done {
                        content: verdict, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 15,
                    };
                });
            }

            if sys_txt.contains("working-memory compactor") {
                let compacted = json!({
                    "rolling_summary": "Completed Chapter 1 of the Obsidian Dragon saga in ch1.md.",
                    "continuity_ledger": "Protagonist Aria arrived at the Obsidian Spire with the silver key.",
                    "new_pinned_facts": ["Aria carries the silver key to the Obsidian Spire."]
                }).to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: compacted.clone() };
                    yield ProviderChunk::Done {
                        content: compacted, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 25,
                    };
                });
            }

            if last_is_tool {
                let msg = "Updated ch1.md with expanded prose.".to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: msg.clone() };
                    yield ProviderChunk::Done {
                        content: msg, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 8,
                    };
                });
            }

            let tc = ToolCall::function(
                "tc_write_ch1",
                "write_file",
                json!({"path": "ch1.md", "content": "Aria stepped through the mist toward the Obsidian Spire.\n"}).to_string(),
            );
            Box::pin(stream! {
                yield ProviderChunk::ToolCall { tool_call: tc.clone() };
                yield ProviderChunk::Done {
                    content: String::new(), thinking: String::new(), tool_calls: vec![tc],
                    finish_reason: Some("tool_calls".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 10,
                };
            })
        }
    }

    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    let mut cfg = engine.config_snapshot();
    cfg.assistant_mode = AssistantMode::Deep;
    cfg.safety_mode = SafetyMode::Auto;
    // Deliberately set critic_enabled = false to verify Deep Mode ALWAYS auto-enables Critic
    cfg.agents.critic_enabled = false;
    cfg.agents.auto_summarize_turns = true;
    engine.update_config(cfg);

    let mock = Arc::new(FourAttemptCriticProvider {
        critic_calls: AtomicUsize::new(0),
    });
    engine.set_provider_override(Some(mock.clone()));

    let sid = engine.active_session_id();
    let (_run_id, mut rx) = engine.start_run("Write Chapter 1 of the Obsidian Dragon saga", None);
    let mut eval_attempts = Vec::new();
    let mut saw_compacted = false;
    let mut saw_replan = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::SubtaskEvaluated { attempt, .. } => eval_attempts.push(attempt),
            AgentEvent::ContextCompacted { .. } => saw_compacted = true,
            AgentEvent::PlanUpdated { .. } => saw_replan = true,
            _ => {}
        }
    }

    assert_eq!(eval_attempts, vec![1, 2, 3, 4], "Deep mode must retry past old .min(2) cap until Critic accepts");
    assert!(!saw_replan, "Pure Executor <-> Critic loop must not auto-replan when needs_replan is false");
    assert!(saw_compacted, "ContextCompactor must compact after Deep subtask");
    assert!(td.path().join("ch1.md").exists(), "Executor must have written ch1.md via write_file");

    // Verify per-session rolling summary + pinned facts persisted to SQLite sessions.db
    let stored = engine.session_store().get_session(&sid).unwrap().unwrap();
    assert!(stored.scratchpad.rolling_summary.contains("Obsidian Dragon"));
    assert!(stored.scratchpad.continuity_ledger.contains("silver key"));
    assert!(stored.scratchpad.pinned_facts.iter().any(|f| f.contains("silver key")));
}

#[tokio::test]
async fn v15_light_mode_optional_critic_retries_until_done() {
    struct LightCriticMock {
        critic_calls: AtomicUsize,
    }

    #[async_trait]
    impl LlmProvider for LightCriticMock {
        fn id(&self) -> ProviderKind { ProviderKind::Magnitude }
        fn label(&self) -> &'static str { "MockLight" }
        fn model(&self) -> &str { "mock-light" }
        fn context_window(&self) -> usize { 65_536 }
        fn endpoint_url(&self) -> Option<&str> { None }
        async fn test_connection(&self, _: CancellationToken) -> ConnectionTestResult {
            ConnectionTestResult { ok: true, message: "ok".into(), models: vec![], normalized_url: None }
        }
        fn chat_stream(&self, req: ChatRequest, _: CancellationToken) -> ProviderStream<'_> {
            let sys_txt = req.messages.first().map(|m| m.content.clone()).unwrap_or_default();
            if sys_txt.contains("CriticAgent") {
                let n = self.critic_calls.fetch_add(1, Ordering::SeqCst) + 1;
                let verdict = if n == 1 {
                    json!({"satisfied": false, "reason": "Missing requested summary table.", "next_action": "Add table", "needs_replan": false})
                } else {
                    json!({"satisfied": true, "reason": "Summary table included.", "next_action": "", "needs_replan": false})
                }.to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: verdict.clone() };
                    yield ProviderChunk::Done {
                        content: verdict, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 10,
                    };
                });
            }
            let reply = if self.critic_calls.load(Ordering::SeqCst) == 0 {
                "Initial short answer."
            } else {
                "Complete answer with summary table."
            }.to_string();
            Box::pin(stream! {
                yield ProviderChunk::Token { content: reply.clone() };
                yield ProviderChunk::Done {
                    content: reply, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 8,
                };
            })
        }
    }

    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    let mut cfg = engine.config_snapshot();
    cfg.assistant_mode = AssistantMode::Light;
    cfg.agents.critic_enabled = true;
    cfg.agents.auto_summarize_turns = false;
    engine.update_config(cfg);
    engine.set_provider_override(Some(Arc::new(LightCriticMock {
        critic_calls: AtomicUsize::new(0),
    })));

    let (_, mut rx) = engine.start_run("Compare Rust and Go with a summary table", None);
    let mut verdicts = Vec::new();
    let mut tokens = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::SubtaskEvaluated { subtask_id, attempt, satisfied, .. } => {
                verdicts.push((subtask_id, attempt, satisfied));
            }
            AgentEvent::Token { content } => tokens.push_str(&content),
            _ => {}
        }
    }
    assert_eq!(verdicts, vec![(0, 1, false), (0, 2, true)]);
    assert!(tokens.contains("Complete answer with summary table."));
}

#[tokio::test]
async fn v162_critic_sees_full_5000_char_briefing_with_sources_at_end() {
    struct LongBriefingMock;

    #[async_trait]
    impl LlmProvider for LongBriefingMock {
        fn id(&self) -> ProviderKind { ProviderKind::Magnitude }
        fn label(&self) -> &'static str { "MockLongBriefing" }
        fn model(&self) -> &str { "mock-long" }
        fn context_window(&self) -> usize { 65_536 }
        fn endpoint_url(&self) -> Option<&str> { None }
        async fn test_connection(&self, _: CancellationToken) -> ConnectionTestResult {
            ConnectionTestResult { ok: true, message: "ok".into(), models: vec![], normalized_url: None }
        }
        fn chat_stream(&self, req: ChatRequest, _: CancellationToken) -> ProviderStream<'_> {
            let sys_txt = req.messages.first().map(|m| m.content.clone()).unwrap_or_default();
            let user_txt = req.messages.last().map(|m| m.content.clone()).unwrap_or_default();
            if sys_txt.contains("CriticAgent") {
                // Critic MUST receive the Sources URLs at the end of a 5,000+ char briefing!
                let saw_sources = user_txt.contains("https://simonwillison.net/2026/llms/")
                    && user_txt.contains("https://llmgateway.io/timeline");
                let verdict = json!({
                    "satisfied": saw_sources,
                    "reason": if saw_sources { "Full briefing and all end-of-document sources verified." } else { "Sources truncated!" },
                    "next_action": if saw_sources { "" } else { "Add sources" },
                    "needs_replan": false
                }).to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: verdict.clone() };
                    yield ProviderChunk::Done {
                        content: verdict, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                    };
                });
            }
            let filler = "Local LLMs in 2026 achieved major advances in quantization, MoE routing, and tool calling. ".repeat(55);
            let reply = format!(
                "## Briefing: Local LLMs 2026\n\n{filler}\n\n## Sources\n1. https://simonwillison.net/2026/llms/\n2. https://llmgateway.io/timeline"
            );
            assert!(reply.len() > 4_800);
            Box::pin(stream! {
                yield ProviderChunk::Token { content: reply.clone() };
                yield ProviderChunk::Done {
                    content: reply, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 400,
                };
            })
        }
    }

    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    let mut cfg = engine.config_snapshot();
    cfg.assistant_mode = AssistantMode::Light;
    cfg.agents.critic_enabled = true;
    cfg.agents.auto_summarize_turns = false;
    engine.update_config(cfg);
    engine.set_provider_override(Some(Arc::new(LongBriefingMock)));

    let (_, mut rx) = engine.start_run("Research local LLMs and write a structured briefing with sources.", None);
    let mut verdicts = Vec::new();
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::SubtaskEvaluated { attempt, satisfied, .. } = ev {
            verdicts.push((attempt, satisfied));
        }
    }
    assert_eq!(verdicts, vec![(1, true)], "Critic must see the full 5k-char briefing and pass Attempt #1");
}

#[tokio::test]
async fn v162_multiturn_briefing_with_rejected_write_preserves_deliverable_for_critic_and_history() {
    struct RejectWriteMock {
        exec_turns: AtomicUsize,
    }

    #[async_trait]
    impl LlmProvider for RejectWriteMock {
        fn id(&self) -> ProviderKind { ProviderKind::Magnitude }
        fn label(&self) -> &'static str { "MockRejectWrite" }
        fn model(&self) -> &str { "mock-reject-write" }
        fn context_window(&self) -> usize { 65_536 }
        fn endpoint_url(&self) -> Option<&str> { None }
        async fn test_connection(&self, _: CancellationToken) -> ConnectionTestResult {
            ConnectionTestResult { ok: true, message: "ok".into(), models: vec![], normalized_url: None }
        }
        fn chat_stream(&self, req: ChatRequest, _: CancellationToken) -> ProviderStream<'_> {
            let sys_txt = req.messages.first().map(|m| m.content.clone()).unwrap_or_default();
            let user_txt = req.messages.last().map(|m| m.content.clone()).unwrap_or_default();
            if sys_txt.contains("CriticAgent") {
                let saw_turn1_briefing = user_txt.contains("UNIQUE_BRIEFING_MARKER_2026")
                    && user_txt.contains("https://example.org/local-llms");
                let saw_user_rejection = user_txt.contains("no need to save as document");
                let ok = saw_turn1_briefing && saw_user_rejection;
                let verdict = json!({
                    "satisfied": ok,
                    "reason": if ok { "Briefing delivered in Turn 1 and user override respected." } else { "Missing Turn 1 briefing or rejection context!" },
                    "next_action": "",
                    "needs_replan": false
                }).to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: verdict.clone() };
                    yield ProviderChunk::Done {
                        content: verdict, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                    };
                });
            }

            let t = self.exec_turns.fetch_add(1, Ordering::SeqCst);
            if t == 0 {
                let body = format!(
                    "## Briefing: Local LLMs (UNIQUE_BRIEFING_MARKER_2026)\n\n{}\n\nSources:\n- https://example.org/local-llms",
                    "Detailed analysis of local inference engines and quantization trends. ".repeat(15)
                );
                let tc = ToolCall::function(
                    "tc_save",
                    "write_file",
                    json!({"path": "briefing.md", "content": body}).to_string(),
                );
                Box::pin(stream! {
                    yield ProviderChunk::Token { content: body.clone() };
                    yield ProviderChunk::ToolCall { tool_call: tc.clone() };
                    yield ProviderChunk::Done {
                        content: body, thinking: String::new(), tool_calls: vec![tc],
                        finish_reason: Some("tool_calls".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 120,
                    };
                })
            } else {
                let ack = "Understood — not saving to disk. The briefing with sources has already been provided above.".to_string();
                Box::pin(stream! {
                    yield ProviderChunk::Token { content: ack.clone() };
                    yield ProviderChunk::Done {
                        content: ack, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                    };
                })
            }
        }
    }

    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    let mut cfg = engine.config_snapshot();
    cfg.assistant_mode = AssistantMode::Light;
    cfg.safety_mode = SafetyMode::Safe;
    cfg.agents.critic_enabled = true;
    cfg.agents.auto_summarize_turns = false;
    engine.update_config(cfg);
    engine.set_provider_override(Some(Arc::new(RejectWriteMock {
        exec_turns: AtomicUsize::new(0),
    })));

    let sid = engine.active_session_id();
    let (_, mut rx) = engine.start_run("Write a briefing on local LLMs with sources.", None);
    let mut verdicts = Vec::new();
    let mut spurious_steers = 0usize;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ToolApprovalRequired { action_id, .. } => {
                engine.submit_hitl_response(
                    &action_id,
                    HitlResponse {
                        approved: false,
                        feedback: Some("no need to save as document".into()),
                        answer: None,
                        edited_subtasks: None,
                    },
                );
            }
            AgentEvent::UserSteered { .. } => spurious_steers += 1,
            AgentEvent::SubtaskEvaluated { attempt, satisfied, .. } => verdicts.push((attempt, satisfied)),
            _ => {}
        }
    }

    assert_eq!(spurious_steers, 0, "HITL rejection feedback must not emit a duplicate UserSteered event");
    assert_eq!(verdicts, vec![(1, true)], "Critic must see Turn 1 briefing + rejection and pass Attempt #1");

    // Verify saved session history preserved the actual briefing, not just the 90-char ack!
    let stored = engine.session_store().get_session(&sid).unwrap().unwrap();
    let last_asst = stored.history.last().expect("saved assistant reply");
    assert!(
        last_asst.content.contains("UNIQUE_BRIEFING_MARKER_2026"),
        "Session history must keep the substantive Turn 1 briefing, got: {}",
        last_asst.content
    );
}

#[tokio::test]
async fn v162_critic_sees_prior_conversation_and_retry_carries_previous_draft_and_evidence() {
    struct FollowupAndRetryMock {
        run_num: AtomicUsize,
        critic_saw_history: AtomicBool,
        retry_saw_prev_context: AtomicBool,
        exec_calls: AtomicUsize,
    }

    #[async_trait]
    impl LlmProvider for FollowupAndRetryMock {
        fn id(&self) -> ProviderKind { ProviderKind::Magnitude }
        fn label(&self) -> &'static str { "MockFollowupRetry" }
        fn model(&self) -> &str { "mock-followup" }
        fn context_window(&self) -> usize { 65_536 }
        fn endpoint_url(&self) -> Option<&str> { None }
        async fn test_connection(&self, _: CancellationToken) -> ConnectionTestResult {
            ConnectionTestResult { ok: true, message: "ok".into(), models: vec![], normalized_url: None }
        }
        fn chat_stream(&self, req: ChatRequest, _: CancellationToken) -> ProviderStream<'_> {
            let sys_txt = req.messages.first().map(|m| m.content.clone()).unwrap_or_default();
            let user_txt = req.messages.last().map(|m| m.content.clone()).unwrap_or_default();
            let run = self.run_num.load(Ordering::SeqCst);

            if sys_txt.contains("CriticAgent") {
                if run == 2 && user_txt.contains("TURN1_SECTION_TWO_ORIGINAL") {
                    self.critic_saw_history.store(true, Ordering::SeqCst);
                }
                let exec_n = self.exec_calls.load(Ordering::SeqCst);
                let satisfied = !(run == 2 && exec_n == 2);
                let verdict = json!({
                    "satisfied": satisfied,
                    "reason": if satisfied { "Verified." } else { "Add the requested bullet point." },
                    "next_action": if satisfied { "" } else { "Add one bullet point to section 2." },
                    "needs_replan": false
                }).to_string();
                return Box::pin(stream! {
                    yield ProviderChunk::Token { content: verdict.clone() };
                    yield ProviderChunk::Done {
                        content: verdict, thinking: String::new(), tool_calls: vec![],
                        finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                    };
                });
            }

            let n = self.exec_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if run == 2 && n >= 3 && user_txt.contains("Your Previous Attempt") && user_txt.contains("DRAFT_WITHOUT_BULLET") {
                self.retry_saw_prev_context.store(true, Ordering::SeqCst);
            }
            let reply = if run == 1 {
                "Section 1: Intro. Section 2: TURN1_SECTION_TWO_ORIGINAL long details.".to_string()
            } else if n == 2 {
                "DRAFT_WITHOUT_BULLET: Shortened section 2.".to_string()
            } else {
                "Shortened section 2:\n- Key bullet added.".to_string()
            };
            Box::pin(stream! {
                yield ProviderChunk::Token { content: reply.clone() };
                yield ProviderChunk::Done {
                    content: reply, thinking: String::new(), tool_calls: vec![],
                    finish_reason: Some("stop".into()), ttft_ms: Some(1), tok_per_sec: Some(100.0), output_tokens_est: 20,
                };
            })
        }
    }

    let td = tempfile::tempdir().unwrap();
    let engine = test_engine(&td);
    let mut cfg = engine.config_snapshot();
    cfg.assistant_mode = AssistantMode::Light;
    cfg.agents.critic_enabled = true;
    cfg.agents.auto_summarize_turns = false;
    engine.update_config(cfg);

    let mock = Arc::new(FollowupAndRetryMock {
        run_num: AtomicUsize::new(1),
        critic_saw_history: AtomicBool::new(false),
        retry_saw_prev_context: AtomicBool::new(false),
        exec_calls: AtomicUsize::new(0),
    });
    engine.set_provider_override(Some(mock.clone()));

    let (_, mut rx1) = engine.start_run("Write two sections about Rust.", None);
    while rx1.recv().await.is_some() {}

    mock.run_num.store(2, Ordering::SeqCst);
    let (_, mut rx2) = engine.start_run("Make section 2 shorter and add one bullet.", None);
    while rx2.recv().await.is_some() {}

    assert!(mock.critic_saw_history.load(Ordering::SeqCst), "Critic must receive prior conversation history on follow-up turns");
    assert!(mock.retry_saw_prev_context.load(Ordering::SeqCst), "Critic retry must pass previous attempt draft/evidence to Executor");
}

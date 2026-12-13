use crate::agents::bus::CollaborationBus;
use crate::agents::critic::CriticAgent;
use crate::agents::executor::{ExecutorAgent, LoopOptions};
use crate::agents::planner::{PlanResult, PlannerAgent};
use crate::classifier::PromptClassifier;
use crate::config::{AppConfig, EffectiveLimits};
use crate::context::ContextProfile;
use crate::hitl::HitlGate;
use crate::memory::hook::get_memory_context;
use crate::memory::indexer::harvest_session_memory;
use crate::memory::store::MemoryStore;
use crate::providers::{build_provider, ChatRequest, LlmProvider};
use crate::scratchpad::ScratchpadManager;
use crate::session::{SessionHistory, SessionRecord, SessionStore, SessionSummary};
use crate::tools::editing::{edit_file_lines, preview_edit_diff};
use crate::tools::files::{find_similar_files, list_dir, read_file, read_file_lines, search_in_files, stat_file};
use crate::tools::guard::GuardError;
use crate::tools::memory::recall_memory;
use crate::tools::notify::clean_notification_text;
use crate::tools::shell::run_command;
use crate::tools::writer::{preview_write_diff, write_file};
use crate::tools::{arg_bool, arg_str, arg_usize};
use crate::types::{
    AgentEvent, ChatMessage, ContextMode, DiffPreview, HitlResponse, ProviderChunk, ProviderKind,
    RouteKind, SafetyMode, ScratchpadSnapshot, Subtask, SubtaskStatus,
};
use crate::DEFAULT_SYSTEM_PROMPT;
use chrono::Local;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct ActiveRun {
    #[allow(dead_code)]
    run_id: String,
    cancel: CancellationToken,
}

/// Core decoupled multi-agent orchestrator shared by CLI and local-agent-daemon (SwiftUI).
pub struct AgentEngine {
    config: Arc<RwLock<AppConfig>>,
    provider_override: Arc<RwLock<Option<Arc<dyn LlmProvider>>>>,
    memory_store: Arc<MemoryStore>,
    session_store: Arc<SessionStore>,
    hitl: Arc<HitlGate>,
    scratchpad: Arc<Mutex<ScratchpadManager>>,
    session_history: Arc<Mutex<SessionHistory>>,
    active_session_id: Arc<Mutex<String>>,
    active_run: Arc<Mutex<Option<ActiveRun>>>,
    redirect_feedback: Arc<Mutex<Option<String>>>,
    base_system_prompt: String,
}

impl AgentEngine {
    pub fn new(
        config: AppConfig,
        memory_db_path: Option<PathBuf>,
        sessions_db_path: Option<PathBuf>,
        auto_seed_kb: bool,
    ) -> Result<Self, String> {
        let roots = config.resolved_workspace_roots();
        let output_dir = config.resolved_output_dir();
        let data_dir = config.resolved_data_dir();
        let log_dir = config.resolved_log_dir();

        let _ = std::fs::create_dir_all(&output_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&log_dir);

        let mem_path = memory_db_path.unwrap_or_else(|| data_dir.join("memory.db"));
        let sess_path = sessions_db_path.unwrap_or_else(|| data_dir.join("sessions.db"));

        let memory_store = MemoryStore::open(
            &mem_path,
            &config.providers.ollama.url,
            auto_seed_kb,
            config.agents.ollama_embeddings,
        )
        .map_err(|e| format!("Failed to open memory store: {e}"))?;

        let session_store = SessionStore::open(&sess_path)
            .map_err(|e| format!("Failed to open session store: {e}"))?;

        let scratchpad = ScratchpadManager::new(output_dir, roots.clone());
        let initial_session_id = format!("sess_{}", &Uuid::new_v4().simple().to_string()[..12]);

        let prompt_override = Path::new("prompts/system.txt");
        let base_system_prompt = std::fs::read_to_string(prompt_override)
            .unwrap_or_else(|_| DEFAULT_SYSTEM_PROMPT.to_string());

        Ok(Self {
            config: Arc::new(RwLock::new(config)),
            provider_override: Arc::new(RwLock::new(None)),
            memory_store: Arc::new(memory_store),
            session_store: Arc::new(session_store),
            hitl: Arc::new(HitlGate::new()),
            scratchpad: Arc::new(Mutex::new(scratchpad)),
            session_history: Arc::new(Mutex::new(SessionHistory::default())),
            active_session_id: Arc::new(Mutex::new(initial_session_id)),
            active_run: Arc::new(Mutex::new(None)),
            redirect_feedback: Arc::new(Mutex::new(None)),
            base_system_prompt,
        })
    }

    pub fn memory_store(&self) -> Arc<MemoryStore> {
        self.memory_store.clone()
    }

    pub fn session_store(&self) -> Arc<SessionStore> {
        self.session_store.clone()
    }

    pub fn config_snapshot(&self) -> AppConfig {
        self.config.read().expect("config rwlock").clone()
    }

    pub fn update_config(&self, mut next: AppConfig) {
        next.normalize_all_urls();
        let roots = next.resolved_workspace_roots();
        let out_dir = next.resolved_output_dir();
        let _ = std::fs::create_dir_all(&out_dir);
        {
            let mut sp = self.scratchpad.lock().expect("scratchpad mutex");
            sp.set_paths(out_dir, roots);
        }
        *self.config.write().expect("config rwlock") = next;
    }

    pub fn set_provider_override(&self, provider: Option<Arc<dyn LlmProvider>>) {
        *self.provider_override.write().expect("provider override lock") = provider;
    }

    pub fn active_provider(&self) -> Arc<dyn LlmProvider> {
        if let Some(ref custom) = *self.provider_override.read().expect("provider override lock") {
            return custom.clone();
        }
        let cfg = self.config_snapshot();
        build_provider(&cfg, cfg.active_provider)
    }

    pub fn set_provider(&self, kind: ProviderKind) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.active_provider = kind;
    }

    pub fn set_context_mode(&self, mode: ContextMode) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.context_mode = mode;
    }

    pub fn set_safety_mode(&self, mode: SafetyMode) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.safety_mode = mode;
    }

    pub fn set_thinking_enabled(&self, enabled: bool) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.agents.enable_thinking = enabled;
    }

    pub fn set_critic_enabled(&self, enabled: bool) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.agents.critic_enabled = enabled;
    }

    pub fn set_workspace_root(&self, root: PathBuf) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.workspace.roots = vec![root];
        let roots = cfg.resolved_workspace_roots();
        let out_dir = cfg.resolved_output_dir();
        drop(cfg);
        let mut sp = self.scratchpad.lock().expect("scratchpad mutex");
        sp.set_paths(out_dir, roots);
    }

    pub fn scratchpad_snapshot(&self) -> ScratchpadSnapshot {
        self.scratchpad.lock().expect("scratchpad mutex").snapshot()
    }

    pub fn scratchpad_markdown(&self) -> String {
        self.scratchpad
            .lock()
            .expect("scratchpad mutex")
            .render_markdown()
    }

    pub fn active_session_id(&self) -> String {
        self.active_session_id.lock().expect("session id mutex").clone()
    }

    pub fn active_history(&self) -> Vec<ChatMessage> {
        self.session_history
            .lock()
            .expect("session history mutex")
            .messages
            .clone()
    }

    pub fn is_running(&self) -> bool {
        self.active_run.lock().expect("active run mutex").is_some()
    }

    pub fn list_sessions(&self, limit: usize) -> Vec<SessionSummary> {
        self.session_store.list_sessions(limit).unwrap_or_default()
    }

    pub fn load_session(&self, session_id: &str) -> Option<SessionRecord> {
        self.interrupt();
        let record = self.session_store.get_session(session_id).ok().flatten()?;
        {
            let mut sid = self.active_session_id.lock().expect("session id mutex");
            *sid = record.summary.id.clone();
        }
        {
            let mut hist = self.session_history.lock().expect("session history mutex");
            hist.messages = record.history.clone();
        }
        {
            let mut sp = self.scratchpad.lock().expect("scratchpad mutex");
            sp.clear();
        }
        let ws = PathBuf::from(&record.summary.workspace_root);
        if ws.is_dir() {
            self.set_workspace_root(ws);
        }
        Some(record)
    }

    /// Cancel any active run immediately (unblocking HTTP streams, shell commands, and HITL waits).
    pub fn interrupt(&self) {
        if let Some(active) = self.active_run.lock().expect("active run mutex").as_ref() {
            active.cancel.cancel();
        }
        self.hitl.cancel_all();
    }

    /// Queue mid-run redirection feedback to trigger dynamic replanning.
    pub fn redirect(&self, feedback: &str) {
        let trimmed = feedback.trim();
        if !trimmed.is_empty() {
            *self.redirect_feedback.lock().expect("redirect mutex") = Some(trimmed.to_string());
        }
    }

    pub fn submit_hitl_response(&self, action_id: &str, response: HitlResponse) -> bool {
        self.hitl.submit_response(action_id, response)
    }

    /// Cancel any active run and start a fresh empty session.
    pub fn reset_session(&self) -> String {
        self.interrupt();
        self.scratchpad.lock().expect("scratchpad mutex").clear();
        self.session_history.lock().expect("session history mutex").clear();
        let next_id = format!("sess_{}", &Uuid::new_v4().simple().to_string()[..12]);
        *self.active_session_id.lock().expect("session id mutex") = next_id.clone();
        next_id
    }

    /// Direct guarded tool dispatch helper (exposed for programmatic use and tests).
    pub async fn dispatch_tool_direct(&self, name: &str, args: &Value) -> Value {
        let cfg = self.config_snapshot();
        let profile = cfg.active_context_profile();
        dispatch_tool_impl(
            name,
            args,
            &cfg,
            &profile,
            &self.scratchpad,
            &self.memory_store,
            None,
            CancellationToken::new(),
        )
        .await
    }

    /// Start an asynchronous streaming run for `user_prompt`.
    /// Cancels any previous in-flight run, snapshots config/provider safely, and returns `(run_id, event_rx)`.
    pub fn start_run(
        &self,
        user_prompt: impl Into<String>,
        session_id_override: Option<String>,
    ) -> (String, mpsc::UnboundedReceiver<AgentEvent>) {
        self.interrupt();

        let prompt = user_prompt.into();
        let run_id = format!("run_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let session_id = match session_id_override.filter(|s| !s.trim().is_empty()) {
            Some(s) => {
                *self.active_session_id.lock().expect("session id mutex") = s.clone();
                s
            }
            None => self.active_session_id(),
        };

        let cancel = CancellationToken::new();
        {
            let mut active = self.active_run.lock().expect("active run mutex");
            *active = Some(ActiveRun {
                run_id: run_id.clone(),
                cancel: cancel.clone(),
            });
        }
        *self.redirect_feedback.lock().expect("redirect mutex") = None;

        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let ctx = RunTaskContext {
            run_id: run_id.clone(),
            session_id,
            prompt,
            cfg: self.config_snapshot(),
            provider: self.active_provider(),
            memory_store: self.memory_store.clone(),
            session_store: self.session_store.clone(),
            hitl: self.hitl.clone(),
            scratchpad: self.scratchpad.clone(),
            session_history: self.session_history.clone(),
            redirect_feedback: self.redirect_feedback.clone(),
            base_system_prompt: self.base_system_prompt.clone(),
            cancel,
            event_tx,
        };

        tokio::spawn(async move {
            ctx.execute().await;
        });

        (run_id, event_rx)
    }
}

struct RunTaskContext {
    run_id: String,
    session_id: String,
    prompt: String,
    cfg: AppConfig,
    provider: Arc<dyn LlmProvider>,
    memory_store: Arc<MemoryStore>,
    session_store: Arc<SessionStore>,
    hitl: Arc<HitlGate>,
    scratchpad: Arc<Mutex<ScratchpadManager>>,
    session_history: Arc<Mutex<SessionHistory>>,
    redirect_feedback: Arc<Mutex<Option<String>>>,
    base_system_prompt: String,
    cancel: CancellationToken,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
}

impl RunTaskContext {
    fn emit(&self, ev: AgentEvent) {
        let _ = self.event_tx.send(ev);
    }

    fn emit_scratchpad(&self) {
        let snap = self.scratchpad.lock().expect("scratchpad mutex").snapshot();
        self.emit(AgentEvent::ScratchpadUpdated { scratchpad: snap });
    }

    fn workspace_roots(&self) -> Vec<PathBuf> {
        self.cfg.resolved_workspace_roots()
    }

    fn project_root_str(&self) -> String {
        self.workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string())
    }

    fn active_profile(&self) -> ContextProfile {
        let mut p = self.cfg.active_context_profile();
        let prov_ctx = self.provider.context_window();
        if prov_ctx > 0 && self.cfg.context_mode == ContextMode::High && prov_ctx > p.context_window {
            p.context_window = prov_ctx;
        } else if prov_ctx > 0 && prov_ctx < p.context_window {
            // Respect a smaller mock/provider window during testing
            p.context_window = prov_ctx;
        }
        p
    }

    fn snapshot_workspace(&self) -> String {
        let roots = self.workspace_roots();
        let Some(first) = roots.first() else {
            return "(could not snapshot workspace)".to_string();
        };
        let first_str = first.to_string_lossy().to_string();
        if let Ok(res) = list_dir(&first_str, &roots, 25)
            && res.get("ok").and_then(Value::as_bool).unwrap_or(false)
            && let Some(entries) = res.get("entries").and_then(Value::as_array)
        {
            let lines: Vec<String> = entries
                .iter()
                .take(25)
                .map(|e| {
                    let prefix = if e.get("type").and_then(Value::as_str) == Some("dir") {
                        "  [DIR] "
                    } else {
                        "        "
                    };
                    format!("{prefix}{}", e.get("name").and_then(Value::as_str).unwrap_or(""))
                })
                .collect();
            return format!("{first_str}/\n{}", lines.join("\n"));
        }
        "(could not snapshot workspace)".to_string()
    }

    fn build_full_system_prompt(&self, memory_ctx: &str, profile: &ContextProfile) -> String {
        let roots_block = self
            .workspace_roots()
            .iter()
            .map(|r| format!("- {}", r.to_string_lossy()))
            .collect::<Vec<_>>()
            .join("\n");
        #[cfg(windows)]
        let os_platform = "Windows (PowerShell)";
        #[cfg(target_os = "macos")]
        let os_platform = "macOS";
        #[cfg(all(not(windows), not(target_os = "macos")))]
        let os_platform = "Linux";

        let base = self
            .base_system_prompt
            .replace("{os_platform}", os_platform)
            .replace(
                "{workspace_roots_list}",
                if roots_block.is_empty() { "- ." } else { &roots_block },
            );
        let pad = self
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .build_agent_view(profile.scratchpad_max_chars);

        let mut parts = vec![base];
        if !memory_ctx.trim().is_empty() {
            parts.push(format!("\n---\n{memory_ctx}\n---"));
        }
        if !pad.trim().is_empty() {
            parts.push(format!("\n---\n## Current Scratchpad State\n\n{pad}\n---"));
        }
        parts.join("\n\n")
    }

    async fn classify_prompt(&self) -> (RouteKind, String) {
        let classifier = PromptClassifier::new(self.cfg.agents.classifier_mode);
        if let Some(decided) = classifier.classify_tier1(&self.prompt) {
            return decided;
        }

        // Tier-2 async LLM classification
        let req = ChatRequest {
            messages: vec![
                ChatMessage::system(
                    "You are a prompt intent classifier. Reply only with PLAN or DIRECT.",
                ),
                ChatMessage::user(PromptClassifier::build_tier2_prompt(&self.prompt)),
            ],
            tools: None,
            temperature: 0.0,
            enable_thinking: false,
            max_tokens: Some(16),
        };
        let mut raw = String::new();
        let mut stream = self.provider.chat_stream(req, self.cancel.clone());
        while let Some(chunk) = stream.next().await {
            if self.cancel.is_cancelled() {
                break;
            }
            if let ProviderChunk::Token { content } = chunk {
                raw.push_str(&content);
            }
        }
        if raw.trim().is_empty() {
            (RouteKind::Direct, "Default fallback to direct response".into())
        } else {
            PromptClassifier::parse_tier2_response(&raw)
        }
    }

    async fn run_tool_with_hitl(
        &self,
        name: String,
        args: Value,
        readonly_for_subagent: bool,
        profile: &ContextProfile,
    ) -> Value {
        let action_id = self.hitl.next_action_id(&name);
        let needs_approval =
            HitlGate::tool_needs_approval(self.cfg.safety_mode, &name, readonly_for_subagent);

        if needs_approval {
            let diff_preview = compute_diff_preview(&name, &args, &self.cfg);
            let ev = HitlGate::build_approval_event(
                action_id.clone(),
                &name,
                args.clone(),
                diff_preview,
            );
            let resp = self
                .hitl
                .await_response(&self.event_tx, action_id, ev, &self.cancel)
                .await;

            let Some(resp) = resp else {
                let res = json!({"ok": false, "cancelled": true, "error": "Execution cancelled while awaiting approval."});
                self.emit(AgentEvent::ToolResult {
                    name,
                    ok: false,
                    result: res.clone(),
                });
                return res;
            };

            if !resp.approved {
                let fb = resp.feedback.unwrap_or_default().trim().to_string();
                let msg = if fb.is_empty() {
                    "Action rejected by user.".to_string()
                } else {
                    *self.redirect_feedback.lock().expect("redirect mutex") = Some(fb.clone());
                    format!("Action rejected by user: {fb}")
                };
                let res = json!({"ok": false, "error": msg});
                self.emit(AgentEvent::ToolResult {
                    name,
                    ok: false,
                    result: res.clone(),
                });
                return res;
            }

            if name == "ask_user" {
                let res = json!({"ok": true, "user_answer": resp.answer.unwrap_or_default()});
                self.emit(AgentEvent::ToolResult {
                    name,
                    ok: true,
                    result: res.clone(),
                });
                return res;
            }
        } else {
            self.emit(AgentEvent::ToolExecuting {
                name: name.clone(),
                args: args.clone(),
            });
        }

        let res = dispatch_tool_impl(
            &name,
            &args,
            &self.cfg,
            profile,
            &self.scratchpad,
            &self.memory_store,
            Some(&self.event_tx),
            self.cancel.clone(),
        )
        .await;

        let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
        self.emit(AgentEvent::ToolResult {
            name: name.clone(),
            ok,
            result: res.clone(),
        });
        if matches!(name.as_str(), "write_file" | "edit_file_lines" | "update_scratchpad") {
            self.emit_scratchpad();
        }
        res
    }

    fn persist_session(&self, assistant_reply: &str) {
        let mut hist = self.session_history.lock().expect("session history mutex");
        if !assistant_reply.trim().is_empty() {
            hist.record_turn(&self.prompt, assistant_reply);
        }
        let messages_snapshot = hist.messages.clone();
        drop(hist);

        let project_root = self.project_root_str();
        let existing_timeline = self
            .session_store
            .get_session(&self.session_id)
            .ok()
            .flatten()
            .map(|r| r.timeline_events)
            .unwrap_or_default();
        let mut next_tl = existing_timeline;
        next_tl.push(json!({"type": "user_prompt", "content": self.prompt, "timestamp": Local::now().to_rfc3339()}));
        if !assistant_reply.trim().is_empty() {
            next_tl.push(json!({"type": "assistant_reply", "content": assistant_reply, "timestamp": Local::now().to_rfc3339()}));
        }

        let _ = self.session_store.save_session_state(
            &self.session_id,
            &project_root,
            Some(&self.prompt),
            &messages_snapshot,
            &next_tl,
        );
    }

    async fn execute(self) {
        let project_root = self.project_root_str();
        self.emit(AgentEvent::RunStart {
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            prompt: self.prompt.clone(),
            project_root: project_root.clone(),
            timestamp: Local::now().to_rfc3339(),
        });

        {
            self.scratchpad
                .lock()
                .expect("scratchpad mutex")
                .add_prompt(&self.prompt);
        }
        self.emit_scratchpad();

        let profile = self.active_profile();
        let ctx_window = profile.context_window;

        // 1. Recall Long-Term Memory (RAG)
        let (memory_ctx, recalled_items) = get_memory_context(
            &self.memory_store,
            &self.prompt,
            &project_root,
            profile.memory_top_k,
            profile.memory_max_chars,
        )
        .await;
        if !recalled_items.is_empty() {
            self.emit(AgentEvent::MemoryRecalled {
                items: recalled_items,
            });
        }

        if self.cancel.is_cancelled() {
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

        // 2. Classify Intent
        let (route, reason) = self.classify_prompt().await;
        self.emit(AgentEvent::RouteSelected { route, reason });

        if self.cancel.is_cancelled() {
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

        let executor = ExecutorAgent::new(
            self.cfg.agents.max_turns_direct,
            self.cfg.agents.max_turns_subtask,
        );

        // ── DIRECT Fast Path ──
        if route == RouteKind::Direct {
            let prior_conversation = self
                .session_history
                .lock()
                .expect("session history mutex")
                .recent_messages(&profile);
            let sys_prompt = self.build_full_system_prompt(&memory_ctx, &profile);
            let opts = LoopOptions {
                max_turns: executor.max_turns_direct,
                enable_thinking: self.cfg.agents.enable_thinking,
                context_window: ctx_window,
                context_label: format!("{} context", profile.label),
                trigger_pct: profile.trigger_pct,
                target_pct: profile.target_pct,
                max_output_tokens: profile.default_max_output,
                subtask_id: None,
                emit_turn_start: false,
                emit_interrupted_event: true,
            };

            let report = executor
                .execute_direct(
                    self.provider.as_ref(),
                    &sys_prompt,
                    &self.prompt,
                    &prior_conversation,
                    opts,
                    &self.event_tx,
                    &self.cancel,
                    |name, args, _tc| self.run_tool_with_hitl(name, args, false, &profile),
                    |line| {
                        self.scratchpad
                            .lock()
                            .expect("scratchpad mutex")
                            .add_evidence([line]);
                    },
                )
                .await;

            if report.provider_error.is_some() {
                return;
            }
            if !report.last_response.is_empty() {
                self.persist_session(&report.last_response);
            }
            let snap = self.scratchpad.lock().expect("scratchpad mutex").snapshot();
            self.emit(AgentEvent::Complete {
                run_id: self.run_id.clone(),
                session_id: self.session_id.clone(),
                scratchpad: snap,
                agent_messages: Vec::new(),
                timestamp: Local::now().to_rfc3339(),
            });
            return;
        }

        // ── Multi-Agent PLAN Orchestration ──
        self.execute_planned_workflow(&executor, &project_root, &memory_ctx, &profile)
            .await;
    }

    async fn execute_planned_workflow(
        &self,
        executor: &ExecutorAgent,
        project_root: &str,
        memory_ctx: &str,
        profile: &ContextProfile,
    ) {
        let mut bus = CollaborationBus::new();
        let ctx_window = profile.context_window;
        let snapshot = self.snapshot_workspace();

        let mut scratch_txt = self
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .build_agent_view(profile.scratchpad_max_chars);
        let recent_chat = self
            .session_history
            .lock()
            .expect("session history mutex")
            .format_summary(profile);
        if !recent_chat.is_empty() {
            scratch_txt.push_str("\n\n## Recent Conversation History\n");
            scratch_txt.push_str(&recent_chat);
        }

        let planner = PlannerAgent::new(self.cfg.agents.max_subtasks, 3);
        let critic = CriticAgent::new(self.cfg.agents.critic_temperature, 2);

        let mut plan_res: Option<PlanResult> = None;
        if self.cfg.agents.planner_enabled {
            self.emit(AgentEvent::PlannerStart);
            let discovery = self
                .cfg
                .agents
                .planner_discovery_tools
                .unwrap_or(profile.planner_discovery_default);
            plan_res = planner
                .plan_stream(
                    self.provider.as_ref(),
                    &self.prompt,
                    &snapshot,
                    &scratch_txt,
                    memory_ctx,
                    discovery,
                    ctx_window,
                    &self.event_tx,
                    &self.cancel,
                    |name, args, _tc| self.run_tool_with_hitl(name, args, true, profile),
                )
                .await;
        }

        if self.cancel.is_cancelled() {
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

        let plan = plan_res.unwrap_or_else(|| PlanResult {
            complexity: "small".to_string(),
            reasoning: "Single atomic task fallback".to_string(),
            subtasks: vec![Subtask {
                id: 1,
                title: self.prompt.clone(),
                scope: self.prompt.clone(),
                depends_on: Vec::new(),
                status: SubtaskStatus::Pending,
            }],
        });

        let mut subtasks = plan.subtasks;
        self.emit(AgentEvent::PlanCreated {
            complexity: plan.complexity.clone(),
            reasoning: plan.reasoning.clone(),
            subtasks: subtasks.clone(),
        });
        self.emit(bus.send(
            "PlannerAgent",
            "Human",
            "plan_proposal",
            format!(
                "Proposed {}-step plan ({}): {}",
                subtasks.len(),
                plan.complexity,
                plan.reasoning
            ),
            Some(json!({"subtasks": subtasks})),
        ));

        // Pre-Execution HITL Plan Review Gate (Safe / Strict modes)
        let plan_approval_enabled = self
            .cfg
            .agents
            .plan_approval
            .unwrap_or(matches!(self.cfg.safety_mode, SafetyMode::Safe | SafetyMode::Strict));

        if plan_approval_enabled
            && matches!(self.cfg.safety_mode, SafetyMode::Safe | SafetyMode::Strict)
        {
            let action_id = self.hitl.next_action_id("plan_approval");
            let ev = AgentEvent::PlanApprovalRequired {
                action_id: action_id.clone(),
                complexity: plan.complexity.clone(),
                reasoning: plan.reasoning.clone(),
                subtasks: subtasks.clone(),
            };
            let resp = self
                .hitl
                .await_response(&self.event_tx, action_id, ev, &self.cancel)
                .await;

            let Some(resp) = resp else {
                self.emit(AgentEvent::Interrupted {
                    message: "Plan review cancelled by user.".to_string(),
                });
                return;
            };

            if !resp.approved {
                let fb = resp.feedback.unwrap_or_default().trim().to_string();
                if fb.is_empty() {
                    self.emit(AgentEvent::Interrupted {
                        message: "Plan cancelled by user before execution.".to_string(),
                    });
                    let snap = self.scratchpad.lock().expect("scratchpad mutex").snapshot();
                    self.emit(AgentEvent::Complete {
                        run_id: self.run_id.clone(),
                        session_id: self.session_id.clone(),
                        scratchpad: snap,
                        agent_messages: bus.messages,
                        timestamp: Local::now().to_rfc3339(),
                    });
                    return;
                }
                let sp_view = self
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .build_agent_view(profile.scratchpad_max_chars);
                if let Some(revised) = planner
                    .replan(
                        self.provider.as_ref(),
                        &self.prompt,
                        &snapshot,
                        &[],
                        "User requested plan modification prior to execution.",
                        &fb,
                        &bus.format_recent_log(8),
                        &sp_view,
                        1,
                        &self.cancel,
                    )
                    .await
                {
                    subtasks = revised.subtasks;
                    self.emit(AgentEvent::PlanUpdated {
                        reason: format!("Adapted to user feedback: {fb}"),
                        subtasks: subtasks.clone(),
                    });
                }
            } else if let Some(edited) = resp.edited_subtasks.filter(|v| !v.is_empty()) {
                subtasks = edited;
                self.emit(AgentEvent::PlanUpdated {
                    reason: "User edited plan steps.".to_string(),
                    subtasks: subtasks.clone(),
                });
            } else if let Some(fb) = resp.feedback.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                let sp_view = self
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .build_agent_view(profile.scratchpad_max_chars);
                if let Some(revised) = planner
                    .replan(
                        self.provider.as_ref(),
                        &self.prompt,
                        &snapshot,
                        &[],
                        "User added refinement instructions.",
                        &fb,
                        &bus.format_recent_log(8),
                        &sp_view,
                        1,
                        &self.cancel,
                    )
                    .await
                {
                    subtasks = revised.subtasks;
                    self.emit(AgentEvent::PlanUpdated {
                        reason: format!("Refined per user input: {fb}"),
                        subtasks: subtasks.clone(),
                    });
                }
            }
        }

        {
            self.scratchpad
                .lock()
                .expect("scratchpad mutex")
                .load_or_init(&self.prompt, Some(&subtasks));
        }
        self.emit_scratchpad();

        // Dependency-Aware Adaptive DAG Execution Loop
        let mut task_map: BTreeMap<usize, Subtask> =
            subtasks.into_iter().map(|s| (s.id, s)).collect();
        let mut completed_ids: HashSet<usize> = HashSet::new();
        let mut failed_ids: HashSet<usize> = HashSet::new();
        let mut overall_solution = String::new();
        let max_subtask_retries = self.cfg.agents.max_subtask_retries.min(2);
        let eval_enabled = self.cfg.agents.critic_enabled;
        let max_replans = 2usize;
        let mut replan_count = 0usize;

        while completed_ids.len() + failed_ids.len() < task_map.len() {
            if self.cancel.is_cancelled() {
                self.emit(AgentEvent::Interrupted {
                    message: "Execution halted by user.".to_string(),
                });
                break;
            }

            // Dynamic replanning on mid-run user redirection
            let maybe_redirect = {
                let mut guard = self.redirect_feedback.lock().expect("redirect mutex");
                guard.take()
            };
            if let Some(fb) = maybe_redirect
                && replan_count < max_replans
            {
                replan_count += 1;
                let next_id = task_map.keys().copied().max().unwrap_or(0) + 1;
                self.emit(bus.send("Human", "PlannerAgent", "replan_request", fb.clone(), None));
                let completed: Vec<Subtask> = task_map
                    .iter()
                    .filter(|(id, _)| completed_ids.contains(id))
                    .map(|(_, st)| st.clone())
                    .collect();
                let sp_view = self
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .build_agent_view(profile.scratchpad_max_chars);
                if let Some(revised) = planner
                    .replan(
                        self.provider.as_ref(),
                        &self.prompt,
                        &self.snapshot_workspace(),
                        &completed,
                        "User requested mid-run redirection.",
                        &fb,
                        &bus.format_recent_log(8),
                        &sp_view,
                        next_id,
                        &self.cancel,
                    )
                    .await
                {
                    apply_replan(
                        &mut task_map,
                        &completed_ids,
                        &revised.subtasks,
                        &self.scratchpad,
                    );
                    let updated_list: Vec<Subtask> = task_map.values().cloned().collect();
                    self.emit(AgentEvent::PlanUpdated {
                        reason: format!("Redirected: {fb}"),
                        subtasks: updated_list,
                    });
                    self.emit_scratchpad();
                    continue;
                }
            }

            let pending: Vec<Subtask> = task_map
                .values()
                .filter(|st| !completed_ids.contains(&st.id) && !failed_ids.contains(&st.id))
                .cloned()
                .collect();
            let runnable: Vec<Subtask> = pending
                .iter()
                .filter(|st| st.depends_on.iter().all(|dep| completed_ids.contains(dep)))
                .cloned()
                .collect();

            if runnable.is_empty() {
                if !failed_ids.is_empty() && replan_count < max_replans {
                    replan_count += 1;
                    let next_id = task_map.keys().copied().max().unwrap_or(0) + 1;
                    let mut failed_sorted: Vec<usize> = failed_ids.iter().copied().collect();
                    failed_sorted.sort_unstable();
                    self.emit(bus.send(
                        "ExecutorAgent",
                        "PlannerAgent",
                        "replan_request",
                        format!("Remaining subtasks blocked by failed dependencies {failed_sorted:?}."),
                        None,
                    ));
                    let completed: Vec<Subtask> = task_map
                        .iter()
                        .filter(|(id, _)| completed_ids.contains(id))
                        .map(|(_, st)| st.clone())
                        .collect();
                    let sp_view = self
                        .scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .build_agent_view(profile.scratchpad_max_chars);
                    if let Some(revised) = planner
                        .replan(
                            self.provider.as_ref(),
                            &self.prompt,
                            &self.snapshot_workspace(),
                            &completed,
                            &format!("Subtasks {failed_sorted:?} failed, blocking remaining dependencies."),
                            "Work around failed steps or produce an alternative path.",
                            &bus.format_recent_log(8),
                            &sp_view,
                            next_id,
                            &self.cancel,
                        )
                        .await
                    {
                        apply_replan(
                            &mut task_map,
                            &completed_ids,
                            &revised.subtasks,
                            &self.scratchpad,
                        );
                        let updated_list: Vec<Subtask> = task_map.values().cloned().collect();
                        self.emit(AgentEvent::PlanUpdated {
                            reason: "Replanned around blocked dependency.".to_string(),
                            subtasks: updated_list,
                        });
                        self.emit_scratchpad();
                        continue;
                    }
                }
                for st in pending {
                    self.scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .set_subtask_status(st.id, SubtaskStatus::Failed);
                    self.emit(AgentEvent::SubtaskStatusChanged {
                        subtask_id: st.id,
                        status: SubtaskStatus::Failed,
                    });
                    failed_ids.insert(st.id);
                }
                break;
            }

            let subtask = runnable.into_iter().min_by_key(|s| s.id).unwrap();
            let sid = subtask.id;
            if let Some(entry) = task_map.get_mut(&sid) {
                entry.status = SubtaskStatus::Running;
            }
            self.scratchpad
                .lock()
                .expect("scratchpad mutex")
                .set_subtask_status(sid, SubtaskStatus::Running);
            self.emit(AgentEvent::SubtaskStart {
                subtask: subtask.clone(),
            });
            self.emit(AgentEvent::SubtaskStatusChanged {
                subtask_id: sid,
                status: SubtaskStatus::Running,
            });
            self.emit_scratchpad();
            self.emit(bus.send(
                "PlannerAgent",
                "ExecutorAgent",
                "task_handoff",
                format!("Execute [{sid}] {}", subtask.title),
                Some(json!({"subtask_id": sid, "depends_on": subtask.depends_on})),
            ));

            let mut retry_guidance = String::new();
            let attempts = 1 + if eval_enabled { max_subtask_retries } else { 0 };
            let mut succeeded = false;
            let mut replanned_this_step = false;

            for attempt in 1..=attempts {
                if self.cancel.is_cancelled() {
                    break;
                }

                let sys_prompt = self.build_full_system_prompt(memory_ctx, profile);
                let prior_evidence = self
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .evidence
                    .clone();
                let prior_conv = self
                    .session_history
                    .lock()
                    .expect("session history mutex")
                    .recent_messages(profile);

                let opts = LoopOptions {
                    max_turns: executor.max_turns_subtask,
                    enable_thinking: self.cfg.agents.enable_thinking,
                    context_window: ctx_window,
                    context_label: format!("{ctx_window}-token context"),
                    trigger_pct: profile.trigger_pct,
                    target_pct: profile.target_pct,
                    max_output_tokens: profile.default_max_output,
                    subtask_id: Some(sid),
                    emit_turn_start: true,
                    emit_interrupted_event: false,
                };

                let report = executor
                    .execute_subtask(
                        self.provider.as_ref(),
                        &sys_prompt,
                        &subtask,
                        &prior_evidence,
                        &prior_conv,
                        &retry_guidance,
                        opts,
                        &self.event_tx,
                        &self.cancel,
                        |name, args, _tc| self.run_tool_with_hitl(name, args, false, profile),
                        |_| {},
                    )
                    .await;

                if report.provider_error.is_some() {
                    return;
                }
                if !report.last_response.is_empty() {
                    overall_solution = report.last_response.clone();
                }
                if !report.evidence_snippets.is_empty() {
                    self.scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .add_evidence(&report.evidence_snippets);
                    self.emit_scratchpad();
                }
                if self.cancel.is_cancelled() || report.interrupted {
                    break;
                }

                if !eval_enabled {
                    succeeded = true;
                    break;
                }

                self.emit(bus.send(
                    "ExecutorAgent",
                    "CriticAgent",
                    "execution_report",
                    format!(
                        "Completed attempt {attempt} for [{sid}] with {} tool calls.",
                        report.tool_records.len()
                    ),
                    None,
                ));

                let verdict = critic
                    .evaluate_stream(
                        self.provider.as_ref(),
                        &subtask,
                        &report,
                        &self.prompt,
                        ctx_window,
                        &self.cancel,
                        |name, args, _tc| self.run_tool_with_hitl(name, args, true, profile),
                    )
                    .await;

                self.emit(AgentEvent::SubtaskEvaluated {
                    subtask_id: sid,
                    attempt,
                    satisfied: verdict.satisfied,
                    reason: verdict.reason.clone(),
                    next_action: verdict.next_action.clone(),
                    needs_replan: verdict.needs_replan,
                });

                if verdict.satisfied {
                    succeeded = true;
                    break;
                }

                if verdict.needs_replan || attempt >= attempts {
                    if replan_count < max_replans {
                        replan_count += 1;
                        let next_id = task_map.keys().copied().max().unwrap_or(0) + 1;
                        self.emit(bus.send(
                            "CriticAgent",
                            "PlannerAgent",
                            "replan_request",
                            format!(
                                "[{sid}] failed verification: {} | {}",
                                verdict.reason, verdict.next_action
                            ),
                            None,
                        ));
                        let completed: Vec<Subtask> = task_map
                            .iter()
                            .filter(|(id, _)| completed_ids.contains(id))
                            .map(|(_, st)| st.clone())
                            .collect();
                        let sp_view = self
                            .scratchpad
                            .lock()
                            .expect("scratchpad mutex")
                            .build_agent_view(profile.scratchpad_max_chars);
                        let feedback = if verdict.next_action.is_empty() {
                            verdict.reason.clone()
                        } else {
                            verdict.next_action.clone()
                        };
                        if let Some(revised) = planner
                            .replan(
                                self.provider.as_ref(),
                                &self.prompt,
                                &self.snapshot_workspace(),
                                &completed,
                                &format!("Subtask [{sid}] '{}' failed: {}", subtask.title, verdict.reason),
                                &feedback,
                                &bus.format_recent_log(8),
                                &sp_view,
                                next_id,
                                &self.cancel,
                            )
                            .await
                        {
                            apply_replan(
                                &mut task_map,
                                &completed_ids,
                                &revised.subtasks,
                                &self.scratchpad,
                            );
                            let updated_list: Vec<Subtask> = task_map.values().cloned().collect();
                            self.emit(AgentEvent::PlanUpdated {
                                reason: format!("CriticAgent triggered replan: {}", verdict.reason),
                                subtasks: updated_list,
                            });
                            self.emit_scratchpad();
                            replanned_this_step = true;
                            break;
                        }
                    }
                    break;
                }

                let guidance_summary = if verdict.next_action.is_empty() {
                    verdict.reason.clone()
                } else {
                    verdict.next_action.clone()
                };
                self.emit(bus.send(
                    "CriticAgent",
                    "ExecutorAgent",
                    "retry_guidance",
                    guidance_summary,
                    None,
                ));
                retry_guidance = format!("{}\nNext action: {}", verdict.reason, verdict.next_action);
            }

            if succeeded {
                if let Some(entry) = task_map.get_mut(&sid) {
                    entry.status = SubtaskStatus::Done;
                }
                self.scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .set_subtask_status(sid, SubtaskStatus::Done);
                self.emit(AgentEvent::SubtaskStatusChanged {
                    subtask_id: sid,
                    status: SubtaskStatus::Done,
                });
                completed_ids.insert(sid);
                self.emit_scratchpad();
            } else if !replanned_this_step {
                if let Some(entry) = task_map.get_mut(&sid) {
                    entry.status = SubtaskStatus::Failed;
                }
                self.scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .set_subtask_status(sid, SubtaskStatus::Failed);
                self.emit(AgentEvent::SubtaskStatusChanged {
                    subtask_id: sid,
                    status: SubtaskStatus::Failed,
                });
                failed_ids.insert(sid);
                self.emit_scratchpad();
            }
        }

        if !overall_solution.is_empty() {
            self.persist_session(&overall_solution);
        }

        let (discoveries, notes, snap) = {
            let sp = self.scratchpad.lock().expect("scratchpad mutex");
            (sp.discoveries.clone(), sp.notes.clone(), sp.snapshot())
        };
        harvest_session_memory(
            &self.memory_store,
            project_root,
            &self.session_id,
            &self.prompt,
            &discoveries,
            &notes,
            &overall_solution,
        )
        .await;

        self.emit(AgentEvent::Complete {
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            scratchpad: snap,
            agent_messages: bus.messages,
            timestamp: Local::now().to_rfc3339(),
        });
    }
}

fn apply_replan(
    task_map: &mut BTreeMap<usize, Subtask>,
    completed_ids: &HashSet<usize>,
    new_subtasks: &[Subtask],
    scratchpad: &Mutex<ScratchpadManager>,
) {
    task_map.retain(|id, _| completed_ids.contains(id));
    for st in new_subtasks {
        task_map.insert(st.id, st.clone());
    }
    scratchpad
        .lock()
        .expect("scratchpad mutex")
        .replace_remaining_plan(completed_ids, new_subtasks);
}

fn compute_diff_preview(name: &str, args: &Value, cfg: &AppConfig) -> Option<DiffPreview> {
    let roots = cfg.resolved_workspace_roots();
    let out_dir = cfg.resolved_output_dir();
    match name {
        "write_file" => {
            let path = arg_str(args, &["path", "filename"]);
            let content = arg_str(args, &["content"]);
            let append = arg_bool(args, "append", false);
            preview_write_diff(&path, &content, append, &roots, &out_dir).ok()
        }
        "edit_file_lines" => {
            let path = arg_str(args, &["path"]);
            let start = arg_usize(args, "start_line", 1);
            let end = arg_usize(args, "end_line", start);
            let new_text = arg_str(args, &["new_text"]);
            preview_edit_diff(&path, start, end, &new_text, &roots)
                .ok()
                .flatten()
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_tool_impl(
    name: &str,
    args: &Value,
    cfg: &AppConfig,
    profile: &ContextProfile,
    scratchpad: &Mutex<ScratchpadManager>,
    memory_store: &MemoryStore,
    event_tx: Option<&mpsc::UnboundedSender<AgentEvent>>,
    cancel: CancellationToken,
) -> Value {
    let roots = cfg.resolved_workspace_roots();
    let output_dir = cfg.resolved_output_dir();
    let limits = EffectiveLimits::resolve(cfg, profile);
    let default_root_str = roots
        .first()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());

    let map_guard = |res: Result<Value, GuardError>| -> Value {
        match res {
            Ok(v) => v,
            Err(err) => json!({
                "ok": false,
                "error": err.to_string(),
                "error_type": "PermissionError",
                "allowed_roots": roots.iter().map(|r| r.to_string_lossy().to_string()).collect::<Vec<_>>(),
            }),
        }
    };

    match name {
        "list_dir" => {
            let path = {
                let p = arg_str(args, &["path"]);
                if p.is_empty() { default_root_str } else { p }
            };
            map_guard(list_dir(&path, &roots, limits.max_dir_entries))
        }
        "find_similar_files" => {
            let query = arg_str(args, &["query"]);
            let root = {
                let r = arg_str(args, &["root"]);
                if r.is_empty() { default_root_str } else { r }
            };
            map_guard(find_similar_files(&query, &root, &roots, 10))
        }
        "search_in_files" => {
            let query = arg_str(args, &["query"]);
            let root = {
                let r = arg_str(args, &["root"]);
                if r.is_empty() { default_root_str } else { r }
            };
            let glob_str = arg_str(args, &["file_glob"]);
            let glob_opt = if glob_str.is_empty() {
                None
            } else {
                Some(glob_str.as_str())
            };
            map_guard(search_in_files(
                &query,
                &root,
                &roots,
                glob_opt,
                50,
                limits.max_file_bytes.min(16_000),
            ))
        }
        "read_file" => {
            let path = arg_str(args, &["path"]);
            map_guard(read_file(&path, &roots, limits.max_file_bytes))
        }
        "read_file_lines" => {
            let path = arg_str(args, &["path"]);
            let start = arg_usize(args, "start_line", 1);
            let end = arg_usize(args, "end_line", start + 99);
            map_guard(read_file_lines(
                &path,
                &roots,
                start,
                end,
                limits.max_read_lines,
                limits.max_file_bytes,
            ))
        }
        "stat_file" => {
            let path = arg_str(args, &["path"]);
            map_guard(stat_file(&path, &roots))
        }
        "write_file" => {
            let path = arg_str(args, &["path", "filename"]);
            let content = arg_str(args, &["content"]);
            let append = arg_bool(args, "append", false);
            let val = map_guard(write_file(&path, &content, append, &roots, &output_dir));
            if val.get("ok").and_then(Value::as_bool).unwrap_or(false)
                && let Some(written) = val.get("path").and_then(Value::as_str)
            {
                scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .add_file(Path::new(written));
            }
            val
        }
        "edit_file_lines" => {
            let path = arg_str(args, &["path"]);
            let start = arg_usize(args, "start_line", 1);
            let end = arg_usize(args, "end_line", start);
            let new_text = arg_str(args, &["new_text"]);
            let val = map_guard(edit_file_lines(&path, start, end, &new_text, &roots, true));
            if val.get("ok").and_then(Value::as_bool).unwrap_or(false)
                && let Some(edited) = val.get("path").and_then(Value::as_str)
            {
                scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .add_file(Path::new(edited));
            }
            val
        }
        "run_command" => {
            let cmd = arg_str(args, &["cmd"]);
            let cwd = roots
                .first()
                .cloned()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            run_command(
                &cmd,
                &cwd,
                &cfg.workspace.blocked_commands,
                cfg.workspace.command_timeout_secs,
                limits.max_command_output_chars,
                cancel,
            )
            .await
        }
        "alert_user" => {
            let raw_title = arg_str(args, &["title"]);
            let title = clean_notification_text(
                if raw_title.is_empty() {
                    "Agent Notification"
                } else {
                    &raw_title
                },
                120,
            );
            let message = clean_notification_text(&arg_str(args, &["message"]), 300);
            if let Some(tx) = event_tx {
                let _ = tx.send(AgentEvent::UserNotification {
                    title: title.clone(),
                    message: message.clone(),
                });
            }
            json!({"ok": true, "title": title, "message": message})
        }
        "update_scratchpad" => {
            let disc = arg_str(args, &["key_discoveries"]);
            let note = arg_str(args, &["notes"]);
            {
                let mut sp = scratchpad.lock().expect("scratchpad mutex");
                if !disc.is_empty() {
                    sp.add_discovery(&disc);
                }
                if !note.is_empty() {
                    sp.add_note(&note);
                }
            }
            json!({"ok": true, "message": "Scratchpad updated."})
        }
        "recall_memory" => {
            let query = arg_str(args, &["query"]);
            recall_memory(memory_store, &query, &default_root_str).await
        }
        _ => json!({"ok": false, "error": format!("Unknown tool: {name}")}),
    }
}

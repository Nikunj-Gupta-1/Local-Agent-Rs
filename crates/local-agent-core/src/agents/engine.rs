use crate::agents::bus::CollaborationBus;
use crate::agents::critic::CriticAgent;
use crate::agents::executor::{ExecutorAgent, LoopOptions};
use crate::agents::planner::{PlanResult, PlannerAgent};
use crate::compactor::{should_compact_light_turn, ContextCompactor};
use crate::config::{AppConfig, EffectiveLimits};
use crate::context::ContextProfile;
use crate::hitl::HitlGate;
use crate::memory::hook::get_memory_context;
use crate::memory::indexer::harvest_session_memory;
use crate::memory::store::MemoryStore;
use crate::providers::{build_provider, LlmProvider};
use crate::scratchpad::ScratchpadManager;
use crate::session::{SessionHistory, SessionRecord, SessionStore, SessionSummary};
use crate::skills::{seed_builtin_skills, SkillRegistry};
use crate::tools::editing::{edit_file_lines, preview_edit_diff};
use crate::tools::files::{
    find_similar_files, list_dir, read_file, read_file_lines, search_in_files, stat_file,
};
use crate::tools::guard::GuardError;
use crate::tools::memory::recall_memory;
use crate::tools::notify::clean_notification_text;
use crate::tools::shell::run_command;
use crate::tools::web::{fetch_url, web_search};
use crate::tools::writer::{preview_write_diff, write_file};
use crate::tools::{
    arg_bool, arg_str, arg_usize, tools_schema_for, ToolSubset, CRITIC_TOOL_NAMES,
    PLANNER_SKILL_TOOL_NAMES, PLANNER_TOOL_NAMES, PLANNER_WEB_TOOL_NAMES,
};
use crate::types::{
    AgentEvent, AssistantMode, ChatMessage, ContextMode, DiffPreview, HitlResponse, ProviderKind,
    RouteKind, RunningSessionInfo, SafetyMode, ScratchpadSnapshot, SessionOverrides, Subtask,
    SubtaskStatus,
};
use crate::{DEFAULT_DEEP_SYSTEM_PROMPT, DEFAULT_LIGHT_SYSTEM_PROMPT};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct ActiveRun {
    run_id: String,
    cancel: CancellationToken,
    started_at: Instant,
    provider: ProviderKind,
    model: String,
    assistant_mode: AssistantMode,
    broadcast_tx: broadcast::Sender<AgentEvent>,
    recent_events: Arc<Mutex<Vec<AgentEvent>>>,
}

/// Isolated per-session runtime state so multiple devices/tabs can run concurrently
/// against different folders, models, histories, and working memories.
pub struct SessionRuntime {
    pub session_id: String,
    pub history: Mutex<SessionHistory>,
    pub scratchpad: Arc<Mutex<ScratchpadManager>>,
    pub hitl: Arc<HitlGate>,
    active_run: Arc<Mutex<Option<ActiveRun>>>,
    pub redirect_feedback: Arc<Mutex<Option<String>>>,
    pub overrides: RwLock<SessionOverrides>,
    pub deleted: AtomicBool,
    persist_lock: Mutex<()>,
    run_start_lock: Mutex<()>,
}

impl SessionRuntime {
    fn is_running(&self) -> bool {
        self.active_run.lock().expect("active run mutex").is_some()
    }
}

struct ActiveRunGuard {
    active_run: Arc<Mutex<Option<ActiveRun>>>,
    run_id: String,
    on_finish: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        {
            let mut guard = self.active_run.lock().expect("active run mutex");
            if guard.as_ref().is_some_and(|a| a.run_id == self.run_id) {
                *guard = None;
            }
        }
        if let Ok(mut cb_guard) = self.on_finish.lock()
            && let Some(cb) = cb_guard.take()
        {
            cb();
        }
    }
}

#[derive(Debug, Clone)]
pub struct SessionStateView {
    pub session_id: String,
    pub history: Vec<ChatMessage>,
    pub scratchpad: ScratchpadSnapshot,
    pub overrides: SessionOverrides,
    pub effective_config: AppConfig,
    pub workspace_root: String,
    pub active_model: String,
    pub context_window: usize,
    pub is_running: bool,
}

/// Core decoupled multi-agent orchestrator shared by CLI and local-agent-daemon.
pub struct AgentEngine {
    config: Arc<RwLock<AppConfig>>,
    config_lock: Arc<Mutex<()>>,
    provider_override: Arc<RwLock<Option<Arc<dyn LlmProvider>>>>,
    memory_store: Arc<MemoryStore>,
    session_store: Arc<SessionStore>,
    sessions: Arc<RwLock<HashMap<String, Arc<SessionRuntime>>>>,
    action_to_session: Arc<RwLock<HashMap<String, String>>>,
    active_session_id: Arc<Mutex<String>>,
    light_system_prompt: String,
    deep_system_prompt: String,
}

impl AgentEngine {
    pub fn new(
        config: AppConfig,
        memory_db_path: Option<PathBuf>,
        sessions_db_path: Option<PathBuf>,
        auto_seed_kb: bool,
    ) -> Result<Self, String> {
        let output_dir = config.resolved_output_dir();
        let data_dir = config.resolved_data_dir();
        let log_dir = config.resolved_log_dir();
        let skills_dir = config.resolved_skills_dir();
        let scratchpads_dir = config.resolved_scratchpads_dir();

        let _ = std::fs::create_dir_all(&output_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&log_dir);
        let _ = std::fs::create_dir_all(&scratchpads_dir);
        seed_builtin_skills(&skills_dir);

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

        let initial_session_id = format!("sess_{}", &Uuid::new_v4().simple().to_string()[..12]);

        let light_system_prompt = std::fs::read_to_string(Path::new("prompts/system_light.txt"))
            .unwrap_or_else(|_| DEFAULT_LIGHT_SYSTEM_PROMPT.to_string());
        let deep_system_prompt = std::fs::read_to_string(Path::new("prompts/system_deep.txt"))
            .unwrap_or_else(|_| DEFAULT_DEEP_SYSTEM_PROMPT.to_string());

        let engine = Self {
            config: Arc::new(RwLock::new(config)),
            config_lock: Arc::new(Mutex::new(())),
            provider_override: Arc::new(RwLock::new(None)),
            memory_store: Arc::new(memory_store),
            session_store: Arc::new(session_store),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            action_to_session: Arc::new(RwLock::new(HashMap::new())),
            active_session_id: Arc::new(Mutex::new(initial_session_id.clone())),
            light_system_prompt,
            deep_system_prompt,
        };
        engine.ensure_session_runtime(&initial_session_id);
        Ok(engine)
    }

    pub fn config_lock(&self) -> Arc<Mutex<()>> {
        self.config_lock.clone()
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
        let out_dir = next.resolved_output_dir();
        let _ = std::fs::create_dir_all(&out_dir);
        *self.config.write().expect("config rwlock") = next;
    }

    pub fn set_provider_override(&self, provider: Option<Arc<dyn LlmProvider>>) {
        *self.provider_override.write().expect("provider override lock") = provider;
    }

    pub fn active_provider(&self) -> Arc<dyn LlmProvider> {
        let sid = self.active_session_id();
        self.provider_for_session(&sid)
    }

    pub fn provider_for_session(&self, session_id: &str) -> Arc<dyn LlmProvider> {
        if let Some(ref custom) = *self.provider_override.read().expect("provider override lock") {
            return custom.clone();
        }
        let cfg = self.effective_session_config(session_id);
        build_provider(&cfg, cfg.active_provider)
    }

    /// Ensure a `SessionRuntime` exists in memory, hydrating history, scratchpad, and overrides from SQLite.
    pub fn ensure_session_runtime(&self, session_id: &str) -> Arc<SessionRuntime> {
        if let Some(existing) = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)
            .cloned()
        {
            return existing;
        }

        let cfg = self.config_snapshot();
        let scratchpads_dir = cfg.resolved_scratchpads_dir();
        let mut roots = cfg.resolved_workspace_roots();

        let record = self.session_store.get_session(session_id).ok().flatten();
        let mut overrides = record
            .as_ref()
            .map(|r| r.overrides.clone())
            .unwrap_or_default();

        if overrides.workspace_root.is_none()
            && let Some(ref rec) = record
            && !rec.summary.workspace_root.trim().is_empty()
        {
            let ws = crate::config::expand_tilde(Path::new(rec.summary.workspace_root.trim()));
            if ws.is_dir() {
                let clean = std::fs::canonicalize(&ws)
                    .map(crate::tools::guard::strip_windows_verbatim)
                    .unwrap_or(ws);
                overrides.workspace_root = Some(clean.to_string_lossy().into_owned());
            }
        }
        if let Some(ref ws_str) = overrides.workspace_root {
            let ws = crate::config::expand_tilde(Path::new(ws_str.trim()));
            if ws.is_dir() {
                let clean = std::fs::canonicalize(&ws)
                    .map(crate::tools::guard::strip_windows_verbatim)
                    .unwrap_or(ws);
                roots = vec![clean];
            }
        }

        let mut sp = ScratchpadManager::new_for_session(scratchpads_dir, session_id, roots);
        let mut history = SessionHistory::default();
        if let Some(rec) = record {
            history.messages = rec.history;
            if !rec.scratchpad.goal.is_empty()
                || !rec.scratchpad.rolling_summary.is_empty()
                || !rec.scratchpad.continuity_ledger.is_empty()
                || !rec.scratchpad.pinned_facts.is_empty()
                || !rec.scratchpad.files.is_empty()
                || !rec.scratchpad.plan.is_empty()
            {
                sp.restore_from_snapshot(rec.scratchpad);
            }
        }

        let rt = Arc::new(SessionRuntime {
            session_id: session_id.to_string(),
            history: Mutex::new(history),
            scratchpad: Arc::new(Mutex::new(sp)),
            hitl: Arc::new(HitlGate::new()),
            active_run: Arc::new(Mutex::new(None)),
            redirect_feedback: Arc::new(Mutex::new(None)),
            overrides: RwLock::new(overrides),
            deleted: AtomicBool::new(false),
            persist_lock: Mutex::new(()),
            run_start_lock: Mutex::new(()),
        });

        let mut map = self.sessions.write().expect("sessions rwlock");
        map.entry(session_id.to_string())
            .or_insert_with(|| rt.clone())
            .clone()
    }

    fn existing_session_runtime(&self, session_id: &str) -> Option<Arc<SessionRuntime>> {
        if let Some(existing) = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)
            .cloned()
        {
            return Some(existing);
        }
        // Only hydrate into memory if the session actually exists in SQLite (prevents unbounded growth from bogus IDs)
        if self.session_store.get_session(session_id).ok().flatten().is_some() {
            return Some(self.ensure_session_runtime(session_id));
        }
        None
    }

    fn apply_overrides_to_config(mut cfg: AppConfig, ov: &SessionOverrides) -> AppConfig {
        if let Some(ref ws) = ov.workspace_root {
            let p = crate::config::expand_tilde(Path::new(ws.trim()));
            if p.is_dir() {
                cfg.workspace.roots = vec![p];
            }
        }
        if let Some(provider) = ov.provider {
            cfg.active_provider = provider;
        }
        if let Some(ref model) = ov.model
            && !model.trim().is_empty()
        {
            let active = cfg.active_provider;
            cfg.set_provider_model(active, model, false);
        }
        if let Some(mode) = ov.assistant_mode {
            cfg.assistant_mode = mode;
        }
        if let Some(cm) = ov.context_mode {
            cfg.context_mode = cm;
        }
        if let Some(ce) = ov.critic_enabled {
            cfg.agents.critic_enabled = ce;
        }
        if let Some(we) = ov.web_enabled {
            cfg.web.enabled = we;
        }
        cfg
    }

    /// Merge global `AppConfig` with a session's `SessionOverrides` (without allocating runtimes for unknown IDs).
    pub fn effective_session_config(&self, session_id: &str) -> AppConfig {
        let cfg = self.config_snapshot();
        if let Some(rt) = self.existing_session_runtime(session_id) {
            let ov = rt.overrides.read().expect("overrides rwlock").clone();
            Self::apply_overrides_to_config(cfg, &ov)
        } else {
            cfg
        }
    }

    pub fn update_session_overrides(
        &self,
        session_id: &str,
        patch: SessionOverrides,
    ) -> Result<SessionOverrides, String> {
        // Validate workspace_root on disk BEFORE taking the write lock
        let validated_ws: Option<PathBuf> = if let Some(ref ws) = patch.workspace_root {
            let expanded = crate::config::expand_tilde(Path::new(ws.trim()));
            if !expanded.is_dir() {
                return Err(format!(
                    "Workspace directory does not exist: {}",
                    expanded.display()
                ));
            }
            Some(
                std::fs::canonicalize(&expanded)
                    .map(crate::tools::guard::strip_windows_verbatim)
                    .unwrap_or(expanded),
            )
        } else {
            None
        };

        let rt = self.ensure_session_runtime(session_id);
        let global_provider = self.config_snapshot().active_provider;
        let merged = {
            // Single write lock across read-modify-write prevents concurrent PATCH lost updates
            let mut guard = rt.overrides.write().expect("overrides rwlock");
            if let Some(ref clean) = validated_ws {
                guard.workspace_root = Some(clean.to_string_lossy().into_owned());
            }
            let effective_prev_provider = guard.provider.unwrap_or(global_provider);
            if let Some(p) = patch.provider {
                // Only clear model if effective provider actually changed and no explicit model was supplied
                if effective_prev_provider != p && patch.model.is_none() {
                    guard.model = None;
                }
                guard.provider = Some(p);
            }
            if let Some(m) = patch.model {
                let trimmed = m.trim().to_string();
                if trimmed.is_empty() {
                    guard.model = None;
                } else {
                    // Pin provider when setting a model override so a later global provider switch
                    // cannot apply this model name to the wrong provider.
                    if guard.provider.is_none() {
                        guard.provider = Some(global_provider);
                    }
                    guard.model = Some(trimmed);
                }
            }
            if let Some(am) = patch.assistant_mode {
                guard.assistant_mode = Some(am);
            }
            if let Some(cm) = patch.context_mode {
                guard.context_mode = Some(cm);
            }
            if let Some(ce) = patch.critic_enabled {
                guard.critic_enabled = Some(ce);
            }
            if let Some(we) = patch.web_enabled {
                guard.web_enabled = Some(we);
            }
            guard.clone()
        };

        if let Some(clean) = validated_ws {
            rt.scratchpad
                .lock()
                .expect("scratchpad mutex")
                .set_workspace_roots(vec![clean]);
        }

        let eff_cfg = self.effective_session_config(session_id);
        let ws_root = eff_cfg
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let _ = self
            .session_store
            .save_session_overrides(session_id, &ws_root, &merged);

        Ok(merged)
    }

    pub fn session_state_view(&self, session_id: &str) -> SessionStateView {
        let rt_opt = self.existing_session_runtime(session_id);
        let eff = self.effective_session_config(session_id);
        let profile = eff.active_context_profile();
        let active_model = eff.provider_settings(eff.active_provider).model.clone();
        let workspace_root = eff
            .resolved_workspace_roots()
            .first()
            .map(|p| {
                std::fs::canonicalize(p)
                    .map(crate::tools::guard::strip_windows_verbatim)
                    .unwrap_or_else(|_| p.clone())
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| ".".to_string());

        let (history, scratchpad, overrides, is_running) = match rt_opt {
            Some(rt) => (
                rt.history.lock().expect("history mutex").messages.clone(),
                rt.scratchpad.lock().expect("scratchpad mutex").snapshot(),
                rt.overrides.read().expect("overrides rwlock").clone(),
                rt.is_running(),
            ),
            None => (
                Vec::new(),
                ScratchpadSnapshot::default(),
                SessionOverrides::default(),
                false,
            ),
        };

        SessionStateView {
            session_id: session_id.to_string(),
            history,
            scratchpad,
            overrides,
            effective_config: eff,
            workspace_root,
            active_model,
            context_window: profile.context_window,
            is_running,
        }
    }

    pub fn set_provider(&self, kind: ProviderKind) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.active_provider = kind;
    }

    pub fn set_assistant_mode(&self, mode: AssistantMode) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.assistant_mode = mode;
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

    pub fn set_web_enabled(&self, enabled: bool) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.web.enabled = enabled;
    }

    pub fn set_workspace_root(&self, root: PathBuf) {
        let mut cfg = self.config.write().expect("config rwlock");
        cfg.workspace.roots = vec![root.clone()];
        drop(cfg);
        let sid = self.active_session_id();
        let rt = self.ensure_session_runtime(&sid);
        rt.scratchpad
            .lock()
            .expect("scratchpad mutex")
            .set_workspace_roots(vec![root]);
    }

    pub fn scratchpad_snapshot(&self) -> ScratchpadSnapshot {
        let sid = self.active_session_id();
        self.ensure_session_runtime(&sid)
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .snapshot()
    }

    pub fn scratchpad_markdown(&self) -> String {
        let sid = self.active_session_id();
        self.ensure_session_runtime(&sid)
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .render_markdown()
    }

    pub fn active_session_id(&self) -> String {
        self.active_session_id.lock().expect("session id mutex").clone()
    }

    pub fn set_active_session_id(&self, session_id: &str) {
        *self.active_session_id.lock().expect("session id mutex") = session_id.to_string();
        self.ensure_session_runtime(session_id);
    }

    pub fn active_history(&self) -> Vec<ChatMessage> {
        let sid = self.active_session_id();
        self.ensure_session_runtime(&sid)
            .history
            .lock()
            .expect("session history mutex")
            .messages
            .clone()
    }

    pub fn is_running(&self) -> bool {
        let sid = self.active_session_id();
        self.ensure_session_runtime(&sid).is_running()
    }

    pub fn is_session_running(&self, session_id: &str) -> bool {
        self.sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)
            .is_some_and(|rt| rt.is_running())
    }

    pub fn list_running_sessions(&self) -> Vec<RunningSessionInfo> {
        let map = self.sessions.read().expect("sessions rwlock");
        let mut out = Vec::new();
        for (sid, rt) in map.iter() {
            let active = rt.active_run.lock().expect("active run mutex");
            if let Some(ref run) = *active {
                let title = self
                    .session_store
                    .get_session(sid)
                    .ok()
                    .flatten()
                    .map(|r| r.summary.title)
                    .unwrap_or_else(|| "Active Session".to_string());
                let ws_root = rt
                    .overrides
                    .read()
                    .expect("overrides rwlock")
                    .workspace_root
                    .clone()
                    .unwrap_or_else(|| {
                        self.config_snapshot()
                            .resolved_workspace_roots()
                            .first()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|| ".".to_string())
                    });
                out.push(RunningSessionInfo {
                    session_id: sid.clone(),
                    session_title: title,
                    run_id: run.run_id.clone(),
                    workspace_root: ws_root,
                    provider: run.provider,
                    model: run.model.clone(),
                    assistant_mode: run.assistant_mode,
                    awaiting_hitl: rt.hitl.has_pending(),
                    elapsed_secs: run.started_at.elapsed().as_secs(),
                });
            }
        }
        out
    }

    pub fn subscribe_session_events(
        &self,
        session_id: &str,
    ) -> Option<(String, Vec<AgentEvent>, broadcast::Receiver<AgentEvent>)> {
        let rt = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)?
            .clone();
        let guard = rt.active_run.lock().expect("active run mutex");
        let active = guard.as_ref()?;
        // Hold recent_events lock across BOTH snapshot AND broadcast subscribe so zero events
        // can be lost or duplicated in the handoff window!
        let replay_guard = active.recent_events.lock().expect("recent events mutex");
        let replay = replay_guard.clone();
        let rx = active.broadcast_tx.subscribe();
        drop(replay_guard);
        Some((active.run_id.clone(), replay, rx))
    }

    pub fn list_sessions(&self, limit: usize) -> Vec<SessionSummary> {
        self.session_store.list_sessions(limit).unwrap_or_default()
    }

    /// CLI & Web session loader (supports both SQLite-persisted sessions AND in-memory first-turn running sessions).
    pub fn load_session(&self, session_id: &str) -> Option<SessionRecord> {
        if let Some(record) = self.session_store.get_session(session_id).ok().flatten() {
            *self.active_session_id.lock().expect("session id mutex") = record.summary.id.clone();
            self.ensure_session_runtime(&record.summary.id);
            return Some(record);
        }
        // Fallback for an active in-memory first-turn session not yet persisted to SQLite
        let rt = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)
            .cloned()?;
        *self.active_session_id.lock().expect("session id mutex") = session_id.to_string();
        let history = rt.history.lock().expect("history mutex").messages.clone();
        let scratchpad = rt.scratchpad.lock().expect("scratchpad mutex").snapshot();
        let overrides = rt.overrides.read().expect("overrides rwlock").clone();
        let eff = self.effective_session_config(session_id);
        let ws = eff
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let now = Utc::now().to_rfc3339();
        let title = if !scratchpad.goal.trim().is_empty() {
            scratchpad.goal.chars().take(60).collect()
        } else {
            "Active Session".to_string()
        };
        Some(SessionRecord {
            summary: SessionSummary {
                id: session_id.to_string(),
                title,
                workspace_root: ws,
                created_at: now.clone(),
                updated_at: now,
                message_count: history.len(),
            },
            history,
            timeline_events: Vec::new(),
            scratchpad,
            overrides,
        })
    }

    /// Interrupt ONLY the active CLI session's run.
    pub fn interrupt(&self) {
        let sid = self.active_session_id();
        self.interrupt_session(&sid);
    }

    /// Interrupt ONLY the specified session's run (never affects other devices/sessions).
    pub fn interrupt_session(&self, session_id: &str) {
        if let Some(rt) = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)
            .cloned()
        {
            if let Some(active) = rt.active_run.lock().expect("active run mutex").as_ref() {
                active.cancel.cancel();
            }
            rt.hitl.cancel_all();
        }
    }

    /// Interrupt ALL running sessions (used only during clean daemon shutdown).
    pub fn interrupt_all(&self) {
        let rts: Vec<Arc<SessionRuntime>> = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .values()
            .cloned()
            .collect();
        for rt in rts {
            if let Some(active) = rt.active_run.lock().expect("active run mutex").as_ref() {
                active.cancel.cancel();
            }
            rt.hitl.cancel_all();
        }
    }

    /// Safely interrupt, mark deleted, remove runtime, and delete from SQLite (serialized against persist_session).
    pub fn delete_session_clean(&self, session_id: &str) -> bool {
        let rt_opt = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .get(session_id)
            .cloned();
        let deleted = if let Some(rt) = rt_opt {
            let _plock = rt.persist_lock.lock().expect("persist lock");
            rt.deleted.store(true, Ordering::SeqCst);
            if let Some(active) = rt.active_run.lock().expect("active run mutex").as_ref() {
                active.cancel.cancel();
            }
            rt.hitl.cancel_all();
            self.sessions
                .write()
                .expect("sessions rwlock")
                .remove(session_id);
            self.session_store.delete_session(session_id).unwrap_or(false)
        } else {
            self.session_store.delete_session(session_id).unwrap_or(false)
        };
        if self.active_session_id() == session_id {
            self.reset_session();
        }
        deleted
    }

    /// Queue mid-run redirection feedback for the active CLI session.
    pub fn redirect(&self, feedback: &str) {
        let sid = self.active_session_id();
        self.redirect_session(&sid, feedback);
    }

    pub fn redirect_session(&self, session_id: &str, feedback: &str) {
        let trimmed = feedback.trim();
        if !trimmed.is_empty()
            && let Some(rt) = self
                .sessions
                .read()
                .expect("sessions rwlock")
                .get(session_id)
                .cloned()
        {
            *rt.redirect_feedback.lock().expect("redirect mutex") = Some(trimmed.to_string());
        }
    }

    pub fn submit_hitl_response(&self, action_id: &str, response: HitlResponse) -> bool {
        let sid = self
            .action_to_session
            .write()
            .expect("action_to_session rwlock")
            .remove(action_id);
        if let Some(session_id) = sid
            && let Some(rt) = self
                .sessions
                .read()
                .expect("sessions rwlock")
                .get(&session_id)
                .cloned()
        {
            return rt.hitl.submit_response(action_id, response);
        }
        // Fallback scan in case action_id was registered directly
        let rts: Vec<Arc<SessionRuntime>> = self
            .sessions
            .read()
            .expect("sessions rwlock")
            .values()
            .cloned()
            .collect();
        for rt in rts {
            if rt.hitl.submit_response(action_id, response.clone()) {
                return true;
            }
        }
        false
    }

    /// Cancel the active CLI session and start a fresh empty session.
    pub fn reset_session(&self) -> String {
        let old_sid = self.active_session_id();
        self.interrupt_session(&old_sid);
        let next_id = format!("sess_{}", &Uuid::new_v4().simple().to_string()[..12]);
        *self.active_session_id.lock().expect("session id mutex") = next_id.clone();
        self.ensure_session_runtime(&next_id);
        next_id
    }

    pub fn discover_skills(&self, session_id: Option<&str>) -> SkillRegistry {
        let cfg = match session_id {
            Some(sid) => self.effective_session_config(sid),
            None => self.config_snapshot(),
        };
        let global_dir = cfg.resolved_skills_dir();
        seed_builtin_skills(&global_dir);
        let ws_root = cfg.resolved_workspace_roots().into_iter().next();
        SkillRegistry::discover(&global_dir, ws_root.as_deref(), &cfg.skills)
    }

    /// Direct guarded tool dispatch helper (exposed for programmatic use and tests).
    pub async fn dispatch_tool_direct(&self, name: &str, args: &Value) -> Value {
        let sid = self.active_session_id();
        let rt = self.ensure_session_runtime(&sid);
        let cfg = self.effective_session_config(&sid);
        let profile = cfg.active_context_profile();
        let skills = self.discover_skills(Some(&sid));
        let obs_dir = cfg.resolved_observations_dir(&sid);
        dispatch_tool_impl(
            name,
            args,
            &cfg,
            &profile,
            &rt.scratchpad,
            &self.memory_store,
            &skills,
            &obs_dir,
            None,
            CancellationToken::new(),
        )
        .await
    }

    /// Backward-compatible run starter (CLI & tests).
    pub fn start_run(
        &self,
        user_prompt: impl Into<String>,
        session_id_override: Option<String>,
    ) -> (String, mpsc::UnboundedReceiver<AgentEvent>) {
        let session_id = match session_id_override.filter(|s| !s.trim().is_empty()) {
            Some(s) => {
                *self.active_session_id.lock().expect("session id mutex") = s.clone();
                s
            }
            None => self.active_session_id(),
        };
        self.start_run_for_session(&session_id, user_prompt.into(), None)
    }

    /// Start an isolated asynchronous streaming run for `session_id` with an optional
    /// RAII completion callback (`on_finish`, used by daemon's `LocalGpuLock`).
    pub fn start_run_for_session(
        &self,
        session_id: &str,
        user_prompt: String,
        on_finish: Option<Box<dyn FnOnce() + Send>>,
    ) -> (String, mpsc::UnboundedReceiver<AgentEvent>) {
        let rt = self.ensure_session_runtime(session_id);
        // Serialize concurrent start_run calls on the same session so lock/active_run transitions are atomic
        let _start_guard = rt.run_start_lock.lock().expect("run start mutex");

        // Cancel only any prior in-flight run inside THIS same session (never other sessions!)
        if let Some(prev) = rt.active_run.lock().expect("active run mutex").as_ref() {
            prev.cancel.cancel();
        }
        rt.hitl.cancel_all();

        let cfg = self.effective_session_config(session_id);
        let provider = self.provider_for_session(session_id);
        let run_id = format!("run_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let cancel = CancellationToken::new();
        let (broadcast_tx, _) = broadcast::channel(512);
        let recent_events = Arc::new(Mutex::new(Vec::new()));

        {
            let mut active = rt.active_run.lock().expect("active run mutex");
            *active = Some(ActiveRun {
                run_id: run_id.clone(),
                cancel: cancel.clone(),
                started_at: Instant::now(),
                provider: cfg.active_provider,
                model: provider.model().to_string(),
                assistant_mode: cfg.assistant_mode,
                broadcast_tx: broadcast_tx.clone(),
                recent_events: recent_events.clone(),
            });
        }
        *rt.redirect_feedback.lock().expect("redirect mutex") = None;

        // Single internal event pipeline: ALL events (tokens, thinking, HITL, tools, planner, errors)
        // flow through `internal_tx` -> fan-out task -> coalesced `recent_events` + `broadcast_tx` + `client_tx`.
        let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let (client_tx, client_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let fanout_recent = recent_events.clone();
        let fanout_bcast = broadcast_tx.clone();
        let fanout_handle = tokio::spawn(async move {
            while let Some(ev) = internal_rx.recv().await {
                {
                    let mut buf = fanout_recent.lock().expect("recent events mutex");
                    match (&ev, buf.last_mut()) {
                        (
                            AgentEvent::Token { content },
                            Some(AgentEvent::Token { content: prev }),
                        ) => {
                            prev.push_str(content);
                        }
                        (
                            AgentEvent::Thinking { content },
                            Some(AgentEvent::Thinking { content: prev }),
                        ) => {
                            prev.push_str(content);
                        }
                        _ => {
                            if buf.len() >= 256 {
                                buf.remove(0);
                            }
                            buf.push(ev.clone());
                        }
                    }
                    // Broadcast while holding recent_events lock so subscribe_session_events
                    // never drops or duplicates events in the replay/subscribe handoff!
                    let _ = fanout_bcast.send(ev.clone());
                }
                let _ = client_tx.send(ev);
            }
        });

        let skills = self.discover_skills(Some(session_id));
        let obs_dir = cfg.resolved_observations_dir(session_id);

        let guard = ActiveRunGuard {
            active_run: rt.active_run.clone(),
            run_id: run_id.clone(),
            on_finish: Mutex::new(on_finish),
        };

        let ctx = RunTaskContext {
            run_id: run_id.clone(),
            session_id: session_id.to_string(),
            prompt: user_prompt,
            cfg,
            provider,
            memory_store: self.memory_store.clone(),
            session_store: self.session_store.clone(),
            runtime: rt.clone(),
            action_to_session: self.action_to_session.clone(),
            skills,
            obs_dir,
            light_system_prompt: self.light_system_prompt.clone(),
            deep_system_prompt: self.deep_system_prompt.clone(),
            cancel,
            event_tx: internal_tx,
        };

        tokio::spawn(async move {
            // Keep `_run_guard` alive until both `ctx.execute()` AND the fan-out task finish draining.
            let _run_guard = guard;
            ctx.execute().await;
            let _ = fanout_handle.await;
        });

        (run_id, client_rx)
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
    runtime: Arc<SessionRuntime>,
    action_to_session: Arc<RwLock<HashMap<String, String>>>,
    skills: SkillRegistry,
    obs_dir: PathBuf,
    light_system_prompt: String,
    deep_system_prompt: String,
    cancel: CancellationToken,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
}

impl RunTaskContext {
    fn emit(&self, ev: AgentEvent) {
        let _ = self.event_tx.send(ev);
    }

    fn emit_scratchpad(&self) {
        let snap = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .snapshot();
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
        if prov_ctx > 0
            && ((self.cfg.context_mode == ContextMode::High && prov_ctx > p.context_window)
                || prov_ctx < p.context_window)
        {
            p.context_window = prov_ctx;
        }
        p
    }

    fn effective_max_output(&self, profile: &ContextProfile) -> usize {
        self.cfg
            .agents
            .max_output_tokens_override
            .filter(|&v| v >= 256)
            .unwrap_or(profile.default_max_output)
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
                    format!(
                        "{prefix}{}",
                        e.get("name").and_then(Value::as_str).unwrap_or("")
                    )
                })
                .collect();
            return format!("{first_str}/\n{}", lines.join("\n"));
        }
        "(could not snapshot workspace)".to_string()
    }

    /// 100% STATIC KV-cache-friendly system prompt (no dynamic memory or scratchpad inside!).
    fn build_static_system_prompt(&self, mode: AssistantMode) -> String {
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

        let catalog = self.skills.build_static_catalog(&self.cfg.skills);
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let template = match mode {
            AssistantMode::Light => &self.light_system_prompt,
            AssistantMode::Deep => &self.deep_system_prompt,
        };
        let rendered = template
            .replace("{os_platform}", os_platform)
            .replace(
                "{workspace_roots_list}",
                if roots_block.is_empty() { "- ." } else { &roots_block },
            )
            .replace("{skills_catalog}", &catalog);
        format!("Current date: {today}\n\n{rendered}")
    }

    /// Dynamic tail `<working_memory>` block injected right before the active turn/subtask
    /// so token 0 (`System` + tool schemas) stays 100% KV-cached!
    fn build_tail_working_memory(&self, memory_ctx: &str, profile: &ContextProfile) -> String {
        let pad = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .build_agent_view(profile.scratchpad_max_chars);
        let mut parts = Vec::new();
        if !pad.trim().is_empty() {
            parts.push(pad);
        }
        if !memory_ctx.trim().is_empty() {
            parts.push(memory_ctx.trim().to_string());
        }
        parts.join("\n\n---\n\n")
    }

    fn prior_conversation_for_turn(&self, profile: &ContextProfile) -> Vec<ChatMessage> {
        let has_rolling_summary = !self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .rolling_summary
            .trim()
            .is_empty();
        let hist = self.runtime.history.lock().expect("session history mutex");
        if has_rolling_summary {
            // Hybrid sliding window: last 2 raw turns verbatim + rolling summary in tail <working_memory>
            let cap = match profile.mode {
                ContextMode::Low => 2_400,
                ContextMode::Normal => 6_000,
                ContextMode::High => 10_000,
            };
            hist.recent_turns_window(2, cap)
        } else {
            hist.recent_messages(profile)
        }
    }

    /// Parse optional explicit `/skill <name> <prompt>` prefix in user prompt.
    fn extract_manual_skill_prefix(&self, raw_prompt: &str) -> (String, Option<String>) {
        if !self.cfg.skills.enabled {
            return (raw_prompt.to_string(), None);
        }
        let trimmed = raw_prompt.trim();
        let Some(rest) = trimmed.strip_prefix("/skill ") else {
            return (raw_prompt.to_string(), None);
        };
        let mut parts = rest.trim().splitn(2, char::is_whitespace);
        let skill_name = parts.next().unwrap_or("").trim();
        let actual_prompt = parts.next().unwrap_or("").trim();
        if skill_name.is_empty() {
            return (raw_prompt.to_string(), None);
        }
        if let Some(detail) = self.skills.get_detail(skill_name)
            && detail.summary.enabled
        {
            self.emit(AgentEvent::SkillLoaded {
                name: detail.summary.name.clone(),
                source: detail.summary.source.clone(),
            });
            let block = format!(
                "<activated_skill name=\"{}\">\n{}\n</activated_skill>",
                detail.summary.name, detail.body
            );
            let final_prompt = if actual_prompt.is_empty() {
                format!("Apply the activated skill `{}` to help me.", detail.summary.name)
            } else {
                actual_prompt.to_string()
            };
            return (final_prompt, Some(block));
        }
        (raw_prompt.to_string(), None)
    }

    async fn run_tool_with_hitl(
        &self,
        name: String,
        args: Value,
        allowed_tools: Option<&[&str]>,
        profile: &ContextProfile,
    ) -> Value {
        // Phase 0 Security Fix: strictly enforce subagent tool allowlist BEFORE HITL or dispatch!
        if let Some(allowed) = allowed_tools
            && !allowed.contains(&name.as_str())
        {
            let res = json!({
                "ok": false,
                "error": format!("Tool '{name}' is not permitted for this read-only verification/planning agent."),
            });
            self.emit(AgentEvent::ToolResult {
                name,
                ok: false,
                result: res.clone(),
            });
            return res;
        }

        let action_id = self.runtime.hitl.next_action_id(&name);
        let needs_approval = HitlGate::tool_needs_approval(self.cfg.safety_mode, &name, false);

        if needs_approval {
            self.action_to_session
                .write()
                .expect("action_to_session rwlock")
                .insert(action_id.clone(), self.session_id.clone());

            let diff_preview = compute_diff_preview(&name, &args, &self.cfg);
            let ev = HitlGate::build_approval_event(
                action_id.clone(),
                &name,
                args.clone(),
                diff_preview,
            );
            let resp = self
                .runtime
                .hitl
                .await_response(&self.event_tx, action_id.clone(), ev, &self.cancel)
                .await;

            self.action_to_session
                .write()
                .expect("action_to_session rwlock")
                .remove(&action_id);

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
                    *self.runtime.redirect_feedback.lock().expect("redirect mutex") =
                        Some(fb.clone());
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

            // Phase 0 UI Fix: emit ToolExecuting after approval so timeline keeps exact tool args
            self.emit(AgentEvent::ToolExecuting {
                name: name.clone(),
                args: args.clone(),
            });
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
            &self.runtime.scratchpad,
            &self.memory_store,
            &self.skills,
            &self.obs_dir,
            Some(&self.event_tx),
            self.cancel.clone(),
        )
        .await;

        let mut ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if name == "run_command"
            && ok
            && res.get("exit_code").and_then(Value::as_i64).unwrap_or(0) != 0
        {
            ok = false;
        }
        if name == "load_skill" && ok {
            let sname = res
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ssrc = res
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("global")
                .to_string();
            if !sname.is_empty() {
                self.emit(AgentEvent::SkillLoaded {
                    name: sname,
                    source: ssrc,
                });
            }
        }

        self.emit(AgentEvent::ToolResult {
            name: name.clone(),
            ok,
            result: res.clone(),
        });
        if matches!(
            name.as_str(),
            "write_file" | "edit_file_lines" | "update_scratchpad"
        ) {
            self.emit_scratchpad();
        }
        res
    }

    async fn run_compactor(
        &self,
        turn_label: &str,
        turn_prompt: &str,
        assistant_response: &str,
        evidence_snippets: &[String],
        masked_observations: usize,
    ) {
        if !self.cfg.agents.auto_summarize_turns || self.cancel.is_cancelled() {
            return;
        }
        self.emit(AgentEvent::Status {
            message: "Updating rolling working-memory summary...".to_string(),
        });

        let (prev_summary, prev_ledger, pinned) = {
            let sp = self.runtime.scratchpad.lock().expect("scratchpad mutex");
            (
                sp.rolling_summary.clone(),
                sp.continuity_ledger.clone(),
                sp.pinned_facts.clone(),
            )
        };

        let delta = ContextCompactor::compact_turn(
            self.provider.as_ref(),
            &prev_summary,
            &prev_ledger,
            &pinned,
            turn_label,
            turn_prompt,
            assistant_response,
            evidence_snippets,
            &self.cancel,
        )
        .await;

        if self.cancel.is_cancelled() {
            return;
        }

        let summary_chars = {
            let mut sp = self.runtime.scratchpad.lock().expect("scratchpad mutex");
            if !delta.rolling_summary.is_empty() {
                sp.set_rolling_summary(&delta.rolling_summary);
            }
            if !delta.continuity_ledger.is_empty() {
                sp.update_continuity_ledger(&delta.continuity_ledger, true);
            }
            for fact in &delta.new_pinned_facts {
                sp.add_pinned_fact(fact);
            }
            sp.rolling_summary.chars().count()
        };

        self.emit(AgentEvent::ContextCompacted {
            rolling_summary_chars: summary_chars,
            masked_observations,
        });
        self.emit_scratchpad();
    }

    fn persist_session(&self, user_prompt: &str, assistant_reply: &str) {
        let _plock = self.runtime.persist_lock.lock().expect("persist lock");
        if self.runtime.deleted.load(Ordering::SeqCst) || self.cancel.is_cancelled() {
            return;
        }
        let mut hist = self.runtime.history.lock().expect("session history mutex");
        if !assistant_reply.trim().is_empty() {
            hist.record_turn(user_prompt, assistant_reply);
        }
        let messages_snapshot = hist.messages.clone();
        drop(hist);

        let sp_snap = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .snapshot();
        let ov_snap = self
            .runtime
            .overrides
            .read()
            .expect("overrides rwlock")
            .clone();

        let project_root = self.project_root_str();
        let existing_timeline = self
            .session_store
            .get_session(&self.session_id)
            .ok()
            .flatten()
            .map(|r| r.timeline_events)
            .unwrap_or_default();
        let mut next_tl = existing_timeline;
        next_tl.push(json!({"type": "user_prompt", "content": user_prompt, "timestamp": Utc::now().to_rfc3339()}));
        if !assistant_reply.trim().is_empty() {
            next_tl.push(json!({"type": "assistant_reply", "content": assistant_reply, "timestamp": Utc::now().to_rfc3339()}));
        }

        let _ = self.session_store.save_session_full(
            &self.session_id,
            &project_root,
            Some(user_prompt),
            &messages_snapshot,
            &next_tl,
            Some(&sp_snap),
            Some(&ov_snap),
        );
    }

    /// Checkpoint compacted working memory to SQLite after each Deep subtask so a later Stop/error
    /// never loses completed subtask summaries or pinned facts.
    fn checkpoint_working_memory(&self, title_hint: &str) {
        let _plock = self.runtime.persist_lock.lock().expect("persist lock");
        if self.runtime.deleted.load(Ordering::SeqCst) {
            return;
        }
        let messages_snapshot = self
            .runtime
            .history
            .lock()
            .expect("session history mutex")
            .messages
            .clone();
        let sp_snap = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .snapshot();
        let ov_snap = self
            .runtime
            .overrides
            .read()
            .expect("overrides rwlock")
            .clone();
        let project_root = self.project_root_str();
        let existing_timeline = self
            .session_store
            .get_session(&self.session_id)
            .ok()
            .flatten()
            .map(|r| r.timeline_events)
            .unwrap_or_default();
        let _ = self.session_store.save_session_full(
            &self.session_id,
            &project_root,
            Some(title_hint),
            &messages_snapshot,
            &existing_timeline,
            Some(&sp_snap),
            Some(&ov_snap),
        );
    }

    async fn execute(self) {
        let project_root = self.project_root_str();
        self.emit(AgentEvent::RunStart {
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            prompt: self.prompt.clone(),
            project_root: project_root.clone(),
            timestamp: Utc::now().to_rfc3339(),
        });

        let (effective_prompt, manual_skill_block) = self.extract_manual_skill_prefix(&self.prompt);
        {
            self.runtime
                .scratchpad
                .lock()
                .expect("scratchpad mutex")
                .add_prompt(&effective_prompt);
        }
        self.emit_scratchpad();

        let profile = self.active_profile();
        let ctx_window = profile.context_window;

        // 1. Recall Long-Term Memory (RAG)
        let (memory_ctx, recalled_items) = get_memory_context(
            &self.memory_store,
            &effective_prompt,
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

        // 2. Explicit 2-Mode Routing (Light Assistant vs Deep Assistant — no guesswork classifier)
        let (route, reason) = match self.cfg.assistant_mode {
            AssistantMode::Light => (
                RouteKind::Direct,
                if self.cfg.agents.critic_enabled {
                    "Light Assistant Mode (direct + Critic verification)".to_string()
                } else {
                    "Light Assistant Mode (direct)".to_string()
                },
            ),
            AssistantMode::Deep => (
                RouteKind::Plan,
                "Deep Assistant Mode (full planning + unbounded Critic verification)".to_string(),
            ),
        };
        self.emit(AgentEvent::RouteSelected { route, reason });

        let executor = ExecutorAgent::new(
            self.cfg.agents.max_turns_direct,
            self.cfg.agents.max_turns_subtask,
        );

        // ── LIGHT ASSISTANT MODE ──
        if self.cfg.assistant_mode == AssistantMode::Light {
            self.execute_light_mode(
                &executor,
                &effective_prompt,
                manual_skill_block.as_deref(),
                &memory_ctx,
                &profile,
                ctx_window,
            )
            .await;
            return;
        }

        // ── DEEP ASSISTANT MODE ──
        self.execute_deep_workflow(
            &executor,
            &effective_prompt,
            manual_skill_block.as_deref(),
            &project_root,
            &memory_ctx,
            &profile,
        )
        .await;
    }

    async fn execute_light_mode(
        &self,
        executor: &ExecutorAgent,
        effective_prompt: &str,
        manual_skill_block: Option<&str>,
        memory_ctx: &str,
        profile: &ContextProfile,
        ctx_window: usize,
    ) {
        let static_sys = self.build_static_system_prompt(AssistantMode::Light);
        let tools = tools_schema_for(
            ToolSubset::All,
            self.cfg.web.enabled,
            self.cfg.skills.enabled,
        );
        let max_output = self.effective_max_output(profile);
        let critic_on = self.cfg.agents.critic_enabled;
        let max_retries = self.cfg.agents.light_critic_max_retries; // 0 = unlimited until Stop
        let critic = CriticAgent::new(self.cfg.agents.critic_temperature, 3);

        let prompt_with_skill = match manual_skill_block {
            Some(sb) => format!("{sb}\n\n{effective_prompt}"),
            None => effective_prompt.to_string(),
        };

        let mut attempt = 0usize;
        let mut rejection_log: Vec<String> = Vec::new();
        let mut final_response = String::new();
        let mut all_evidence: Vec<String> = Vec::new();
        let mut total_tools = 0usize;
        let mut total_masked = 0usize;

        loop {
            if self.cancel.is_cancelled() {
                self.emit(AgentEvent::Interrupted {
                    message: "Execution halted by user.".to_string(),
                });
                return;
            }
            attempt += 1;

            // Honor mid-run user redirection feedback in Light Mode as well
            if let Some(fb) = self
                .runtime
                .redirect_feedback
                .lock()
                .expect("redirect mutex")
                .take()
            {
                rejection_log.push(format!("- User redirection feedback: {fb}"));
                if rejection_log.len() > 3 {
                    rejection_log.remove(0);
                }
            }

            let prior_conversation = self.prior_conversation_for_turn(profile);
            let tail_mem = self.build_tail_working_memory(memory_ctx, profile);
            let retry_guidance = if rejection_log.is_empty() {
                None
            } else {
                Some(rejection_log.join("\n"))
            };

            let opts = LoopOptions {
                max_turns: executor.max_turns_direct,
                enable_thinking: self.cfg.agents.enable_thinking,
                context_window: ctx_window,
                context_label: format!("{} context", profile.label),
                trigger_pct: profile.trigger_pct,
                target_pct: profile.target_pct,
                max_output_tokens: max_output,
                subtask_id: None,
                emit_turn_start: false,
                emit_interrupted_event: true,
                tools: tools.clone(),
                offload_dir: Some(self.obs_dir.clone()),
                observation_offload_bytes: self.cfg.agents.observation_offload_bytes,
            };

            let report = executor
                .execute_direct(
                    self.provider.as_ref(),
                    &static_sys,
                    if tail_mem.is_empty() { None } else { Some(&tail_mem) },
                    &prompt_with_skill,
                    retry_guidance.as_deref(),
                    &prior_conversation,
                    opts,
                    &self.event_tx,
                    &self.cancel,
                    |name, args, _tc| self.run_tool_with_hitl(name, args, None, profile),
                    |line| {
                        self.runtime
                            .scratchpad
                            .lock()
                            .expect("scratchpad mutex")
                            .add_evidence([line]);
                    },
                )
                .await;

            if report.provider_error.is_some() || report.interrupted || self.cancel.is_cancelled() {
                return;
            }

            if !report.last_response.is_empty() {
                final_response = report.last_response.clone();
            }
            total_tools += report.tool_records.len();
            total_masked += report.masked_observations;
            all_evidence.extend(report.evidence_snippets.clone());

            if !critic_on {
                break;
            }

            self.emit(AgentEvent::Status {
                message: format!("CriticAgent verifying attempt #{attempt}..."),
            });
            let verdict = match critic
                .evaluate_direct(
                    self.provider.as_ref(),
                    effective_prompt,
                    &report,
                    ctx_window,
                    &self.cancel,
                    |name, args, _tc| {
                        self.run_tool_with_hitl(name, args, Some(CRITIC_TOOL_NAMES), profile)
                    },
                )
                .await
            {
                Ok(Some(v)) => v,
                Ok(None) => {
                    if self.cancel.is_cancelled() {
                        self.emit(AgentEvent::Interrupted {
                            message: "Execution halted by user.".to_string(),
                        });
                    }
                    return;
                }
                Err(err) => {
                    self.emit(AgentEvent::Error {
                        error: format!("CriticAgent provider error: {err}"),
                    });
                    if !final_response.is_empty() {
                        self.persist_session(effective_prompt, &final_response);
                    }
                    return;
                }
            };

            self.emit(AgentEvent::SubtaskEvaluated {
                subtask_id: 0,
                attempt,
                satisfied: verdict.satisfied,
                reason: verdict.reason.clone(),
                next_action: verdict.next_action.clone(),
                needs_replan: false,
            });

            if verdict.satisfied {
                break;
            }
            if max_retries > 0 && attempt > max_retries {
                self.emit(AgentEvent::Status {
                    message: format!(
                        "Reached Light Mode Critic retry limit ({max_retries}). Stopping."
                    ),
                });
                break;
            }

            let entry = format!(
                "- Attempt #{attempt} rejected: {} | Next action: {}",
                verdict.reason, verdict.next_action
            );
            rejection_log.push(entry);
            if rejection_log.len() > 3 {
                rejection_log.remove(0);
            }
        }

        if self.cancel.is_cancelled() {
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

        if should_compact_light_turn(total_tools, effective_prompt, &final_response) {
            self.run_compactor(
                "Turn",
                effective_prompt,
                &final_response,
                &all_evidence,
                total_masked,
            )
            .await;
        }

        if self.cancel.is_cancelled() {
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

        if !final_response.is_empty() {
            self.persist_session(effective_prompt, &final_response);
        }
        let snap = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .snapshot();
        self.emit(AgentEvent::Complete {
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            scratchpad: snap,
            agent_messages: Vec::new(),
            timestamp: Utc::now().to_rfc3339(),
        });
    }

    async fn execute_deep_workflow(
        &self,
        executor: &ExecutorAgent,
        effective_prompt: &str,
        manual_skill_block: Option<&str>,
        project_root: &str,
        memory_ctx: &str,
        profile: &ContextProfile,
    ) {
        let mut bus = CollaborationBus::new();
        let ctx_window = profile.context_window;
        let max_output = self.effective_max_output(profile);
        let snapshot = self.snapshot_workspace();

        let mut scratch_txt = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .build_agent_view(profile.scratchpad_max_chars);
        let recent_chat = self
            .runtime
            .history
            .lock()
            .expect("session history mutex")
            .format_summary(profile);
        if !recent_chat.is_empty() {
            scratch_txt.push_str("\n\n## Recent Conversation History\n");
            scratch_txt.push_str(&recent_chat);
        }

        let planner = PlannerAgent::new(self.cfg.agents.max_subtasks, 3);
        let critic = CriticAgent::new(self.cfg.agents.critic_temperature, 3);

        let mut planner_allowed: Vec<&str> = PLANNER_TOOL_NAMES.to_vec();
        if self.cfg.web.enabled {
            planner_allowed.extend_from_slice(PLANNER_WEB_TOOL_NAMES);
        }
        if self.cfg.skills.enabled {
            planner_allowed.extend_from_slice(PLANNER_SKILL_TOOL_NAMES);
        }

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
                    effective_prompt,
                    &snapshot,
                    &scratch_txt,
                    memory_ctx,
                    discovery,
                    self.cfg.web.enabled,
                    self.cfg.skills.enabled,
                    ctx_window,
                    &self.event_tx,
                    &self.cancel,
                    |name, args, _tc| {
                        self.run_tool_with_hitl(name, args, Some(&planner_allowed), profile)
                    },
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
                title: effective_prompt.to_string(),
                scope: effective_prompt.to_string(),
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

        // Phase 0 Bug #12 Fix: looped HITL Plan Review Gate (never executes rejected plan if replan fails)
        let plan_approval_enabled = self
            .cfg
            .agents
            .plan_approval
            .unwrap_or(matches!(self.cfg.safety_mode, SafetyMode::Safe | SafetyMode::Strict));

        if plan_approval_enabled
            && matches!(self.cfg.safety_mode, SafetyMode::Safe | SafetyMode::Strict)
        {
            loop {
                let action_id = self.runtime.hitl.next_action_id("plan_approval");
                self.action_to_session
                    .write()
                    .expect("action_to_session rwlock")
                    .insert(action_id.clone(), self.session_id.clone());

                let ev = AgentEvent::PlanApprovalRequired {
                    action_id: action_id.clone(),
                    complexity: plan.complexity.clone(),
                    reasoning: plan.reasoning.clone(),
                    subtasks: subtasks.clone(),
                };
                let resp = self
                    .runtime
                    .hitl
                    .await_response(&self.event_tx, action_id.clone(), ev, &self.cancel)
                    .await;

                self.action_to_session
                    .write()
                    .expect("action_to_session rwlock")
                    .remove(&action_id);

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
                        return;
                    }
                    let sp_view = self
                        .runtime
                        .scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .build_agent_view(profile.scratchpad_max_chars);
                    let Some(revised) = planner
                        .replan(
                            self.provider.as_ref(),
                            effective_prompt,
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
                    else {
                        self.emit(AgentEvent::Interrupted {
                            message: "Plan revision failed or was cancelled — aborted instead of running rejected plan.".to_string(),
                        });
                        return;
                    };
                    subtasks = revised.subtasks;
                    self.emit(AgentEvent::PlanUpdated {
                        reason: format!("Adapted to user feedback: {fb}"),
                        subtasks: subtasks.clone(),
                    });
                    // Re-prompt user to approve the revised plan
                    continue;
                }

                if let Some(edited) = resp.edited_subtasks.filter(|v| !v.is_empty()) {
                    subtasks = edited;
                    self.emit(AgentEvent::PlanUpdated {
                        reason: "User edited plan steps.".to_string(),
                        subtasks: subtasks.clone(),
                    });
                } else if let Some(fb) = resp
                    .feedback
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    let sp_view = self
                        .runtime
                        .scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .build_agent_view(profile.scratchpad_max_chars);
                    if let Some(revised) = planner
                        .replan(
                            self.provider.as_ref(),
                            effective_prompt,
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
                break;
            }
        }

        {
            self.runtime
                .scratchpad
                .lock()
                .expect("scratchpad mutex")
                .load_or_init(effective_prompt, Some(&subtasks));
        }
        self.emit_scratchpad();

        let static_sys = self.build_static_system_prompt(AssistantMode::Deep);
        let tools = tools_schema_for(
            ToolSubset::All,
            self.cfg.web.enabled,
            self.cfg.skills.enabled,
        );

        let mut task_map: BTreeMap<usize, Subtask> =
            subtasks.into_iter().map(|s| (s.id, s)).collect();
        let mut completed_ids: HashSet<usize> = HashSet::new();
        let mut failed_ids: HashSet<usize> = HashSet::new();
        let mut overall_solution = String::new();
        let max_replans = 4usize;
        let mut replan_count = 0usize;

        while task_map
            .keys()
            .any(|id| !completed_ids.contains(id) && !failed_ids.contains(id))
        {
            if self.cancel.is_cancelled() {
                self.emit(AgentEvent::Interrupted {
                    message: "Execution halted by user.".to_string(),
                });
                return;
            }

            // Dynamic replanning on mid-run user redirection
            let maybe_redirect = {
                let mut guard = self
                    .runtime
                    .redirect_feedback
                    .lock()
                    .expect("redirect mutex");
                guard.take()
            };
            if let Some(fb) = maybe_redirect
                && replan_count < max_replans
            {
                replan_count += 1;
                let next_id = task_map.keys().copied().max().unwrap_or(0) + 1;
                self.emit(bus.send(
                    "Human",
                    "PlannerAgent",
                    "replan_request",
                    fb.clone(),
                    None,
                ));
                let completed: Vec<Subtask> = task_map
                    .iter()
                    .filter(|(id, _)| completed_ids.contains(id))
                    .map(|(_, st)| st.clone())
                    .collect();
                let sp_view = self
                    .runtime
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .build_agent_view(profile.scratchpad_max_chars);
                if let Some(revised) = planner
                    .replan(
                        self.provider.as_ref(),
                        effective_prompt,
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
                        &mut failed_ids,
                        &revised.subtasks,
                        &self.runtime.scratchpad,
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
                        format!(
                            "Remaining subtasks blocked by failed dependencies {failed_sorted:?}."
                        ),
                        None,
                    ));
                    let completed: Vec<Subtask> = task_map
                        .iter()
                        .filter(|(id, _)| completed_ids.contains(id))
                        .map(|(_, st)| st.clone())
                        .collect();
                    let sp_view = self
                        .runtime
                        .scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .build_agent_view(profile.scratchpad_max_chars);
                    if let Some(revised) = planner
                        .replan(
                            self.provider.as_ref(),
                            effective_prompt,
                            &self.snapshot_workspace(),
                            &completed,
                            &format!(
                                "Subtasks {failed_sorted:?} failed, blocking remaining dependencies."
                            ),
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
                            &mut failed_ids,
                            &revised.subtasks,
                            &self.runtime.scratchpad,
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
                    self.runtime
                        .scratchpad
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
            self.runtime
                .scratchpad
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

            // ── Pure Unbounded Executor <-> Critic Retry Loop (Deep Mode: Critic ALWAYS ON) ──
            let mut attempt = 0usize;
            let mut rejection_log: Vec<String> = Vec::new();
            let mut succeeded = false;
            let mut replanned_this_step = false;
            let mut step_response = String::new();
            let mut step_evidence: Vec<String> = Vec::new();
            let mut step_masked = 0usize;

            loop {
                if self.cancel.is_cancelled() {
                    self.emit(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                    return;
                }
                // Honor mid-run user redirection / HITL rejection feedback immediately instead of looping blindly
                if self
                    .runtime
                    .redirect_feedback
                    .lock()
                    .expect("redirect mutex")
                    .is_some()
                    && replan_count < max_replans
                {
                    replanned_this_step = true;
                    break;
                }
                attempt += 1;

                let tail_mem = self.build_tail_working_memory(memory_ctx, profile);
                let prior_evidence = self
                    .runtime
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .evidence
                    .clone();
                let prior_conv = self.prior_conversation_for_turn(profile);
                let retry_guidance = rejection_log.join("\n");

                let opts = LoopOptions {
                    max_turns: executor.max_turns_subtask,
                    enable_thinking: self.cfg.agents.enable_thinking,
                    context_window: ctx_window,
                    context_label: format!("{ctx_window}-token context"),
                    trigger_pct: profile.trigger_pct,
                    target_pct: profile.target_pct,
                    max_output_tokens: max_output,
                    subtask_id: Some(sid),
                    emit_turn_start: true,
                    emit_interrupted_event: false,
                    tools: tools.clone(),
                    offload_dir: Some(self.obs_dir.clone()),
                    observation_offload_bytes: self.cfg.agents.observation_offload_bytes,
                };

                let report = executor
                    .execute_subtask(
                        self.provider.as_ref(),
                        &static_sys,
                        if tail_mem.is_empty() { None } else { Some(&tail_mem) },
                        manual_skill_block,
                        &subtask,
                        &prior_evidence,
                        &prior_conv,
                        &retry_guidance,
                        opts,
                        &self.event_tx,
                        &self.cancel,
                        |name, args, _tc| self.run_tool_with_hitl(name, args, None, profile),
                        |_| {},
                    )
                    .await;

                if report.provider_error.is_some() {
                    return;
                }
                if self.cancel.is_cancelled() || report.interrupted {
                    self.emit(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                    return;
                }

                if !report.last_response.is_empty() {
                    overall_solution = report.last_response.clone();
                    step_response = report.last_response.clone();
                }
                step_masked += report.masked_observations;
                if !report.evidence_snippets.is_empty() {
                    step_evidence.extend(report.evidence_snippets.clone());
                    self.runtime
                        .scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .add_evidence(&report.evidence_snippets);
                    self.emit_scratchpad();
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

                let verdict = match critic
                    .evaluate_stream(
                        self.provider.as_ref(),
                        &subtask,
                        &report,
                        effective_prompt,
                        ctx_window,
                        &self.cancel,
                        |name, args, _tc| {
                            self.run_tool_with_hitl(name, args, Some(CRITIC_TOOL_NAMES), profile)
                        },
                    )
                    .await
                {
                    Ok(Some(v)) => v,
                    Ok(None) => {
                        if self.cancel.is_cancelled() {
                            self.emit(AgentEvent::Interrupted {
                                message: "Execution halted by user.".to_string(),
                            });
                        }
                        return;
                    }
                    Err(err) => {
                        self.emit(AgentEvent::Error {
                            error: format!("CriticAgent provider error: {err}"),
                        });
                        self.checkpoint_working_memory(effective_prompt);
                        return;
                    }
                };

                self.emit(AgentEvent::SubtaskEvaluated {
                    subtask_id: sid,
                    attempt,
                    satisfied: verdict.satisfied,
                    reason: verdict.reason.clone(),
                    next_action: verdict.next_action.clone(),
                    needs_replan: verdict.needs_replan,
                });

                if verdict.parse_failed {
                    self.emit(AgentEvent::Status {
                        message: format!(
                            "Warning: Critic returned non-JSON for [{sid}] — moving forward cleanly."
                        ),
                    });
                }

                if verdict.satisfied {
                    succeeded = true;
                    break;
                }

                // Pure unbounded loop: only replan if Critic EXPLICITLY requests `needs_replan: true`
                if verdict.needs_replan && replan_count < max_replans {
                    replan_count += 1;
                    let next_id = task_map.keys().copied().max().unwrap_or(0) + 1;
                    self.emit(bus.send(
                        "CriticAgent",
                        "PlannerAgent",
                        "replan_request",
                        format!(
                            "[{sid}] requested replan: {} | {}",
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
                        .runtime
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
                            effective_prompt,
                            &self.snapshot_workspace(),
                            &completed,
                            &format!(
                                "Subtask [{sid}] '{}' failed: {}",
                                subtask.title, verdict.reason
                            ),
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
                            &mut failed_ids,
                            &revised.subtasks,
                            &self.runtime.scratchpad,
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
                rejection_log.push(format!(
                    "- Attempt #{attempt} rejected: {} | Next action: {}",
                    verdict.reason, verdict.next_action
                ));
                if rejection_log.len() > 3 {
                    rejection_log.remove(0);
                }
            }

            if self.cancel.is_cancelled() {
                self.emit(AgentEvent::Interrupted {
                    message: "Execution halted by user.".to_string(),
                });
                return;
            }

            if succeeded {
                if let Some(entry) = task_map.get_mut(&sid) {
                    entry.status = SubtaskStatus::Done;
                }
                self.runtime
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .set_subtask_status(sid, SubtaskStatus::Done);
                self.emit(AgentEvent::SubtaskStatusChanged {
                    subtask_id: sid,
                    status: SubtaskStatus::Done,
                });
                completed_ids.insert(sid);
                self.emit_scratchpad();

                // Post-subtask Rolling Summary & Continuity Ledger compaction + SQLite checkpoint
                self.run_compactor(
                    &format!("Subtask [{sid}] {}", subtask.title),
                    &subtask.scope,
                    &step_response,
                    &step_evidence,
                    step_masked,
                )
                .await;
                self.checkpoint_working_memory(effective_prompt);
            } else if !replanned_this_step {
                if let Some(entry) = task_map.get_mut(&sid) {
                    entry.status = SubtaskStatus::Failed;
                }
                self.runtime
                    .scratchpad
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

        if self.cancel.is_cancelled() {
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

        if !overall_solution.is_empty() {
            self.persist_session(effective_prompt, &overall_solution);
        }

        let (discoveries, notes, snap) = {
            let sp = self.runtime.scratchpad.lock().expect("scratchpad mutex");
            (sp.discoveries.clone(), sp.notes.clone(), sp.snapshot())
        };
        harvest_session_memory(
            &self.memory_store,
            project_root,
            &self.session_id,
            effective_prompt,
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
            timestamp: Utc::now().to_rfc3339(),
        });
    }
}

/// Phase 0 Bug #5 Fix: clear stale `failed_ids` and remap any incoming IDs colliding with `completed_ids`.
fn apply_replan(
    task_map: &mut BTreeMap<usize, Subtask>,
    completed_ids: &HashSet<usize>,
    failed_ids: &mut HashSet<usize>,
    new_subtasks: &[Subtask],
    scratchpad: &Mutex<ScratchpadManager>,
) {
    task_map.retain(|id, _| completed_ids.contains(id));
    failed_ids.clear();

    let mut next_free = task_map.keys().copied().max().unwrap_or(0) + 1;
    let mut id_remap: HashMap<usize, usize> = HashMap::new();
    let mut remapped: Vec<Subtask> = Vec::with_capacity(new_subtasks.len());

    for st in new_subtasks {
        let assigned = if completed_ids.contains(&st.id) || id_remap.values().any(|&v| v == st.id) {
            let id = next_free;
            next_free += 1;
            id
        } else {
            if st.id >= next_free {
                next_free = st.id + 1;
            }
            st.id
        };
        id_remap.insert(st.id, assigned);
        let mut copy = st.clone();
        copy.id = assigned;
        copy.status = SubtaskStatus::Pending;
        remapped.push(copy);
    }

    for st in &mut remapped {
        st.depends_on = st
            .depends_on
            .iter()
            .filter_map(|old| id_remap.get(old).copied().or_else(|| completed_ids.contains(old).then_some(*old)))
            .filter(|&d| d != st.id)
            .collect();
        task_map.insert(st.id, st.clone());
    }

    scratchpad
        .lock()
        .expect("scratchpad mutex")
        .replace_remaining_plan(completed_ids, &remapped);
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
    skills: &SkillRegistry,
    obs_dir: &Path,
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

    // Extra read-only roots for masked session observations & skill `references/`
    let mut read_roots = roots.clone();
    read_roots.push(obs_dir.to_path_buf());
    read_roots.extend(skills.skill_dirs());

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
            map_guard(list_dir(&path, &read_roots, limits.max_dir_entries))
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
            map_guard(read_file(&path, &read_roots, limits.max_file_bytes))
        }
        "read_file_lines" => {
            let path = arg_str(args, &["path"]);
            let start = arg_usize(args, "start_line", 1);
            let end = arg_usize(args, "end_line", start.saturating_add(99));
            map_guard(read_file_lines(
                &path,
                &read_roots,
                start,
                end,
                limits.max_read_lines,
                limits.max_file_bytes,
            ))
        }
        "stat_file" => {
            let path = arg_str(args, &["path"]);
            map_guard(stat_file(&path, &read_roots))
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
            let ledger = arg_str(args, &["continuity_ledger"]);
            let replace_ledger = arg_bool(args, "replace_ledger", false);
            let pinned = arg_str(args, &["pinned_facts"]);
            let disc = arg_str(args, &["key_discoveries"]);
            let note = arg_str(args, &["notes"]);
            {
                let mut sp = scratchpad.lock().expect("scratchpad mutex");
                if !ledger.is_empty() {
                    sp.update_continuity_ledger(&ledger, replace_ledger);
                }
                if !pinned.is_empty() {
                    for line in pinned.lines() {
                        let clean = line.trim().trim_start_matches('-').trim();
                        if !clean.is_empty() {
                            sp.add_pinned_fact(clean);
                        }
                    }
                }
                if !disc.is_empty() {
                    sp.add_discovery(&disc);
                }
                if !note.is_empty() {
                    sp.add_note(&note);
                }
            }
            json!({"ok": true, "message": "Working memory / scratchpad updated."})
        }
        "recall_memory" => {
            let query = arg_str(args, &["query"]);
            recall_memory(memory_store, &query, &default_root_str).await
        }
        "web_search" => {
            let query = arg_str(args, &["query"]);
            let max_results = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let gemini_key = cfg.resolved_api_key(ProviderKind::Gemini);
            web_search(&query, max_results, &cfg.web, &gemini_key, &cancel).await
        }
        "fetch_url" => {
            let url = arg_str(args, &["url"]);
            let focus = arg_str(args, &["focus_query"]);
            let focus_opt = if focus.is_empty() { None } else { Some(focus.as_str()) };
            fetch_url(&url, focus_opt, None, &cfg.web, Some(obs_dir), &cancel).await
        }
        "load_skill" => {
            if !cfg.skills.enabled {
                return json!({"ok": false, "error": "Local skills are currently disabled."});
            }
            let skill_name = arg_str(args, &["name"]);
            skills.load_skill_tool(&skill_name)
        }
        "search_skills" => {
            if !cfg.skills.enabled {
                return json!({"ok": false, "error": "Local skills are currently disabled."});
            }
            let query = arg_str(args, &["query"]);
            skills.search_skills_tool(&query)
        }
        _ => json!({"ok": false, "error": format!("Unknown tool: {name}")}),
    }
}

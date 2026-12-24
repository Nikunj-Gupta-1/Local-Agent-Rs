use crate::agents::bus::CollaborationBus;
use crate::agents::critic::{clip_head_and_tail, CriticAgent, CriticContext};
use crate::agents::executor::{ExecutorAgent, LoopOptions};
use crate::agents::planner::{PlanResult, PlannerAgent};
use crate::agents::router::CapabilityRouter;
use crate::artifacts::ArtifactStore;
use crate::compactor::{should_compact_light_turn, ContextCompactor};
use crate::config::{AppConfig, EffectiveLimits};
use crate::context::ContextProfile;
use crate::hitl::HitlGate;
use crate::memory::hook::get_memory_context;
use crate::memory::indexer::harvest_session_memory;
use crate::memory::store::MemoryStore;
use crate::providers::{build_provider, LlmProvider};
use crate::scheduler::{NewScheduleRequest, ScheduleStore};
use crate::scratchpad::ScratchpadManager;
use crate::session::{SessionHistory, SessionRecord, SessionStore, SessionSummary};
use crate::skills::{sanitize_skill_name, seed_builtin_skills, SkillRegistry};
use crate::tools::documents::{
    clipboard_read, clipboard_write, download_file, is_document_extension, is_image_extension,
    read_document_with_options,
};
use crate::tools::editing::{
    edit_file, edit_file_batch, edit_file_lines, preview_batch_edit_diff, preview_edit_diff,
    preview_search_replace_diff, BatchEdit,
};
use crate::tools::files::{
    copy_file, delete_file, find_similar_files, list_dir, list_tree, make_dir, move_file,
    read_file_lines_with_options, read_file_with_options, search_in_files, stat_file,
};
use crate::tools::guard::{guard_path, GuardError};
use crate::tools::memory::recall_memory;
use crate::tools::net_diff::{diff_files, http_request};
use crate::tools::notify::clean_notification_text;
use crate::tools::process::ProcessRegistry;
use crate::tools::shell::run_command_with_shell;
use crate::tools::skill_script::run_skill_script;
use crate::tools::web::{fetch_url, web_search};
use crate::tools::writer::{preview_write_diff, write_file};
use crate::tools::{
    arg_bool, arg_str, arg_usize, is_mutating_tool_call, tools_schema_with_groups, ToolSubset,
    CRITIC_TOOL_NAMES, PLANNER_SKILL_TOOL_NAMES, PLANNER_TOOL_NAMES, PLANNER_WEB_TOOL_NAMES,
};
use crate::types::{
    AgentEvent, AssistantMode, AttachmentRef, ChatMessage, ContextMode, DiffPreview, HitlResponse,
    ProviderKind, RouteKind, RunningSessionInfo, SafetyMode, ScheduleTriggerKind,
    ScratchpadSnapshot, SessionOverrides, Subtask, SubtaskStatus, ToolGroup,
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
    pub processes: Arc<ProcessRegistry>,
    active_run: Arc<Mutex<Option<ActiveRun>>>,
    pub redirect_queue: Arc<Mutex<Vec<String>>>,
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
    pub timeline_events: Vec<Value>,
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
    artifact_store: Arc<ArtifactStore>,
    schedule_store: Arc<ScheduleStore>,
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
        let artifact_store = ArtifactStore::open(&sess_path)
            .map_err(|e| format!("Failed to open artifact store: {e}"))?;
        let schedule_store = ScheduleStore::open(&sess_path)
            .map_err(|e| format!("Failed to open schedule store: {e}"))?;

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
            artifact_store: Arc::new(artifact_store),
            schedule_store: Arc::new(schedule_store),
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

    pub fn artifact_store(&self) -> Arc<ArtifactStore> {
        self.artifact_store.clone()
    }

    pub fn schedule_store(&self) -> Arc<ScheduleStore> {
        self.schedule_store.clone()
    }

    pub fn uploads_dir_for_session(&self, session_id: &str) -> PathBuf {
        let safe_id: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let folder = if safe_id.is_empty() { "default" } else { &safe_id };
        self.config_snapshot()
            .resolved_data_dir()
            .join("uploads")
            .join(folder)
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
            processes: Arc::new(ProcessRegistry::new()),
            active_run: Arc::new(Mutex::new(None)),
            redirect_queue: Arc::new(Mutex::new(Vec::new())),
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
            if let Some(sr) = patch.skill_router_enabled {
                guard.skill_router_enabled = Some(sr);
            }
            guard.clone()
        };

        if let Some(clean) = validated_ws {
            rt.scratchpad
                .lock()
                .expect("scratchpad mutex")
                .set_workspace_roots(vec![clean]);
        }

        self.persist_session_overrides_snapshot(session_id, &merged);

        Ok(merged)
    }

    fn persist_session_overrides_snapshot(&self, session_id: &str, overrides: &SessionOverrides) {
        let eff_cfg = self.effective_session_config(session_id);
        let ws_root = eff_cfg
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let _ = self
            .session_store
            .save_session_overrides(session_id, &ws_root, overrides);
    }

    /// Manually pin a skill ON, OFF, or back to AUTO for a specific session.
    pub fn pin_session_skill(
        &self,
        session_id: &str,
        skill_name: &str,
        mode: &str,
    ) -> Result<SessionOverrides, String> {
        let key = sanitize_skill_name(skill_name);
        if key.is_empty() {
            return Err("Invalid skill name".to_string());
        }
        let rt = self.ensure_session_runtime(session_id);
        let merged = {
            let mut ov = rt.overrides.write().expect("overrides rwlock");
            ov.pinned_skills_on.retain(|s| s != &key);
            ov.pinned_skills_off.retain(|s| s != &key);
            match mode.trim().to_ascii_lowercase().as_str() {
                "on" | "pin_on" | "enabled" => {
                    ov.pinned_skills_on.push(key.clone());
                }
                "off" | "pin_off" | "disabled" => {
                    ov.pinned_skills_off.push(key.clone());
                    ov.injected_skills.retain(|s| s != &key);
                    if let Some(ref mut active) = ov.active_skills {
                        active.retain(|s| s != &key);
                    }
                }
                "auto" | "reset" | "" => {}
                other => return Err(format!("Unknown pin mode '{other}'; expected on, off, or auto")),
            }
            ov.clone()
        };
        self.persist_session_overrides_snapshot(session_id, &merged);
        Ok(merged)
    }

    /// Toggle an on-demand `ToolGroup` ON, OFF, or AUTO for a specific session.
    pub fn pin_session_tool_group(
        &self,
        session_id: &str,
        group: ToolGroup,
        mode: &str,
    ) -> Result<SessionOverrides, String> {
        let rt = self.ensure_session_runtime(session_id);
        let merged = {
            let mut ov = rt.overrides.write().expect("overrides rwlock");
            ov.pinned_tool_groups_on.retain(|&g| g != group);
            ov.pinned_tool_groups_off.retain(|&g| g != group);
            match mode.trim().to_ascii_lowercase().as_str() {
                "on" | "enabled" => {
                    ov.pinned_tool_groups_on.push(group);
                    if !ov.active_tool_groups.contains(&group) {
                        ov.active_tool_groups.push(group);
                    }
                }
                "off" | "disabled" => {
                    ov.pinned_tool_groups_off.push(group);
                    ov.active_tool_groups.retain(|&g| g != group);
                }
                "auto" | "reset" | "" => {}
                other => return Err(format!("Unknown tool group mode '{other}'")),
            }
            ov.clone()
        };
        self.persist_session_overrides_snapshot(session_id, &merged);
        Ok(merged)
    }

    /// Reset all manual skill & tool-group pins back to Router auto mode for a session.
    pub fn reset_session_capabilities(&self, session_id: &str) -> Result<SessionOverrides, String> {
        let rt = self.ensure_session_runtime(session_id);
        let merged = {
            let mut ov = rt.overrides.write().expect("overrides rwlock");
            ov.pinned_skills_on.clear();
            ov.pinned_skills_off.clear();
            ov.pinned_tool_groups_on.clear();
            ov.pinned_tool_groups_off.clear();
            ov.clone()
        };
        self.persist_session_overrides_snapshot(session_id, &merged);
        Ok(merged)
    }

    /// Dismiss a Router missing-skill suggestion for this session.
    pub fn dismiss_skill_suggestion(
        &self,
        session_id: &str,
        suggested_name: &str,
    ) -> Result<SessionOverrides, String> {
        let key = sanitize_skill_name(suggested_name);
        let rt = self.ensure_session_runtime(session_id);
        let merged = {
            let mut ov = rt.overrides.write().expect("overrides rwlock");
            for item in &mut ov.missing_skill_suggestions {
                if sanitize_skill_name(&item.suggested_name) == key {
                    item.dismissed = true;
                }
            }
            ov.clone()
        };
        self.persist_session_overrides_snapshot(session_id, &merged);
        Ok(merged)
    }

    /// Resolve optional fast Helper Model for background agents (CapabilityRouter + Compactor).
    fn helper_provider_for(&self, cfg: &AppConfig, primary: &Arc<dyn LlmProvider>) -> Arc<dyn LlmProvider> {
        if let Some(ref custom) = *self.provider_override.read().expect("provider override lock") {
            return custom.clone();
        }
        let Some(helper_kind) = cfg.agents.helper_provider else {
            return primary.clone();
        };
        let mut hcfg = cfg.clone();
        hcfg.active_provider = helper_kind;
        if let Some(ref m) = cfg.agents.helper_model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                hcfg.provider_settings_mut(helper_kind).model = trimmed.to_string();
            }
        }
        build_provider(&hcfg, helper_kind)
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

        let timeline_events = self
            .session_store
            .get_session(session_id)
            .ok()
            .flatten()
            .map(|r| r.timeline_events)
            .unwrap_or_default();

        SessionStateView {
            session_id: session_id.to_string(),
            history,
            timeline_events,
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
        let _ = self.artifact_store.delete_for_session(session_id);
        let uploads_dir = self.uploads_dir_for_session(session_id);
        if uploads_dir.exists() {
            let _ = std::fs::remove_dir_all(&uploads_dir);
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
            let mut q = rt.redirect_queue.lock().expect("redirect mutex");
            if q.len() < 16 {
                q.push(trimmed.to_string());
            }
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
        let uploads_dir = self.uploads_dir_for_session(&sid);
        dispatch_tool_impl(
            name,
            args,
            &cfg,
            &profile,
            &rt.scratchpad,
            &rt.history,
            &self.session_store,
            &self.artifact_store,
            &self.schedule_store,
            &sid,
            &rt.processes,
            &self.memory_store,
            &skills,
            &obs_dir,
            &uploads_dir,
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
        self.start_run_for_session_with_options(
            session_id,
            user_prompt,
            Vec::new(),
            false,
            on_finish,
        )
    }

    /// Full v2.0 run starter supporting uploaded image/document attachments and unattended
    /// read-only execution mode (for 24/7 Cron schedules).
    pub fn start_run_for_session_with_options(
        &self,
        session_id: &str,
        user_prompt: String,
        attachments: Vec<AttachmentRef>,
        readonly_unattended: bool,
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
        rt.redirect_queue.lock().expect("redirect mutex").clear();

        let base_timeline = self
            .session_store
            .get_session(session_id)
            .ok()
            .flatten()
            .map(|r| r.timeline_events)
            .unwrap_or_default();
        let run_timeline: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let final_reply: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let history_recorded = Arc::new(AtomicBool::new(false));

        // Single internal event pipeline: ALL events (tokens, thinking, HITL, tools, planner, errors)
        // flow through `internal_tx` -> fan-out task -> coalesced `recent_events` + `run_timeline` + `broadcast_tx` + `client_tx`.
        let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let (client_tx, client_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let fanout_recent = recent_events.clone();
        let fanout_timeline = run_timeline.clone();
        let fanout_bcast = broadcast_tx.clone();
        let fanout_handle = tokio::spawn(async move {
            while let Some(ev) = internal_rx.recv().await {
                {
                    let mut tl = fanout_timeline.lock().expect("run timeline mutex");
                    record_persistable_timeline_event(&mut tl, &ev);
                }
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
        let uploads_dir = self.uploads_dir_for_session(session_id);
        let helper_provider = self.helper_provider_for(&cfg, &provider);

        let guard = ActiveRunGuard {
            active_run: rt.active_run.clone(),
            run_id: run_id.clone(),
            on_finish: Mutex::new(on_finish),
        };

        let post_session_store = self.session_store.clone();
        let post_rt = rt.clone();
        let post_session_id = session_id.to_string();
        let post_project_root = cfg
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string());
        let post_prompt = user_prompt.clone();
        let post_base_timeline = base_timeline.clone();
        let post_run_timeline = run_timeline.clone();
        let post_final_reply = final_reply.clone();
        let post_history_recorded = history_recorded.clone();

        let ctx = RunTaskContext {
            run_id: run_id.clone(),
            session_id: session_id.to_string(),
            prompt: user_prompt,
            attachments,
            readonly_unattended,
            cfg,
            provider,
            helper_provider,
            memory_store: self.memory_store.clone(),
            session_store: self.session_store.clone(),
            artifact_store: self.artifact_store.clone(),
            schedule_store: self.schedule_store.clone(),
            runtime: rt.clone(),
            action_to_session: self.action_to_session.clone(),
            skills,
            obs_dir,
            uploads_dir,
            light_system_prompt: self.light_system_prompt.clone(),
            deep_system_prompt: self.deep_system_prompt.clone(),
            base_timeline,
            run_timeline,
            final_reply,
            history_recorded,
            cancel,
            event_tx: internal_tx,
        };

        tokio::spawn(async move {
            // Keep `_run_guard` alive until both `ctx.execute()` AND the fan-out task finish draining.
            let _run_guard = guard;
            ctx.execute().await;
            let _ = fanout_handle.await;

            // Unconditional post-drain persistence: guarantees EVERY prompt, thought, tool call,
            // plan, steer, and Interrupted/Error event is saved even when stopped mid-run!
            flush_session_state(
                &post_rt,
                &post_session_store,
                &post_session_id,
                &post_project_root,
                &post_prompt,
                &post_final_reply,
                &post_history_recorded,
                &post_base_timeline,
                &post_run_timeline,
                true,
            );
        });

        (run_id, client_rx)
    }
}

struct RunTaskContext {
    run_id: String,
    session_id: String,
    prompt: String,
    attachments: Vec<AttachmentRef>,
    readonly_unattended: bool,
    cfg: AppConfig,
    provider: Arc<dyn LlmProvider>,
    helper_provider: Arc<dyn LlmProvider>,
    memory_store: Arc<MemoryStore>,
    session_store: Arc<SessionStore>,
    artifact_store: Arc<ArtifactStore>,
    schedule_store: Arc<ScheduleStore>,
    runtime: Arc<SessionRuntime>,
    action_to_session: Arc<RwLock<HashMap<String, String>>>,
    skills: SkillRegistry,
    obs_dir: PathBuf,
    uploads_dir: PathBuf,
    light_system_prompt: String,
    deep_system_prompt: String,
    base_timeline: Vec<Value>,
    run_timeline: Arc<Mutex<Vec<Value>>>,
    final_reply: Arc<Mutex<String>>,
    history_recorded: Arc<AtomicBool>,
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

    fn session_overrides_snapshot(&self) -> SessionOverrides {
        self.runtime
            .overrides
            .read()
            .expect("overrides rwlock")
            .clone()
    }

    fn effective_tool_groups(&self, mode: AssistantMode) -> Vec<ToolGroup> {
        let ov = self.session_overrides_snapshot();
        let mut out = Vec::new();
        for &g in &ov.pinned_tool_groups_on {
            if !ov.pinned_tool_groups_off.contains(&g) && !out.contains(&g) {
                out.push(g);
            }
        }
        if mode == AssistantMode::Deep {
            for &g in &ov.active_tool_groups {
                if !ov.pinned_tool_groups_off.contains(&g) && !out.contains(&g) {
                    out.push(g);
                }
            }
        }
        out
    }

    /// Static KV-cache-friendly system prompt for the active turn/subtask, incorporating
    /// session-scoped skills and auto-injected Router playbooks.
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

        let ov = self.session_overrides_snapshot();
        let injected_block = if mode == AssistantMode::Deep {
            self.skills
                .build_injected_skills_block(&ov.injected_skills, &self.cfg.skills)
        } else {
            String::new()
        };
        let catalog = self
            .skills
            .build_session_catalog(mode, &self.cfg.skills, &ov);
        let skills_section = if injected_block.is_empty() {
            catalog
        } else if catalog.is_empty() {
            injected_block
        } else {
            format!("{injected_block}\n{catalog}")
        };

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
            .replace("{skills_catalog}", &skills_section);
        format!("Current date: {today}\n\n{rendered}")
    }

    /// Deep Mode ONLY Capability Router: inspects ALL installed skills + 4 on-demand tool groups,
    /// updates per-session state, persists it, and emits `CapabilitiesRouted`.
    async fn run_capability_router(
        &self,
        phase: &str,
        focus_prompt: &str,
        recent_evidence: &[String],
    ) {
        if self.cfg.assistant_mode != AssistantMode::Deep
            || !self.cfg.skills.enabled
            || self.cancel.is_cancelled()
        {
            return;
        }
        let overrides = self.session_overrides_snapshot();
        if !overrides
            .skill_router_enabled
            .unwrap_or(self.cfg.skills.router_enabled)
        {
            return;
        }

        self.emit(AgentEvent::Status {
            message: if phase == "pre_plan" {
                "Capability Router selecting skills & tools for prompt...".to_string()
            } else {
                "Capability Router reviewing skills & tools after compaction...".to_string()
            },
        });

        let (rolling_summary, continuity_ledger, pinned_facts, pending_plan) = {
            let sp = self.runtime.scratchpad.lock().expect("scratchpad mutex");
            let pending_str = sp
                .plan
                .iter()
                .filter(|st| matches!(st.status, SubtaskStatus::Pending | SubtaskStatus::Running))
                .map(|st| {
                    format!(
                        "- [{}] {}: {}",
                        st.id,
                        st.title,
                        st.scope.chars().take(160).collect::<String>()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            (
                sp.rolling_summary.clone(),
                sp.continuity_ledger.clone(),
                sp.pinned_facts.clone(),
                pending_str,
            )
        };
        let recent_conversation = {
            let hist = self.runtime.history.lock().expect("session history mutex");
            hist.recent_turns_window(3, 1_800)
                .into_iter()
                .map(|m| {
                    let role = if m.role == crate::types::Role::User {
                        "User"
                    } else {
                        "Assistant"
                    };
                    let snippet: String = m.content.trim().chars().take(360).collect();
                    format!("{role}: {snippet}")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let ctx_window = self.active_profile().context_window;
        let Some(decision) = CapabilityRouter::route(
            self.helper_provider.as_ref(),
            phase,
            focus_prompt,
            &recent_conversation,
            &pending_plan,
            &pinned_facts,
            &rolling_summary,
            &continuity_ledger,
            recent_evidence,
            &self.skills,
            &overrides,
            self.cfg.skills.max_injected_skills,
            ctx_window,
            &self.cancel,
        )
        .await
        else {
            if !self.cancel.is_cancelled() {
                self.emit(AgentEvent::Status {
                    message: "Capability Router returned no valid update — keeping current skills/tools.".to_string(),
                });
            }
            return;
        };

        if self.cancel.is_cancelled() {
            return;
        }

        let updated_overrides = {
            let mut ov = self.runtime.overrides.write().expect("overrides rwlock");
            ov.active_skills = Some(decision.active_skills.clone());
            ov.injected_skills = decision.injected_skills.clone();
            ov.active_tool_groups = decision.active_tool_groups.clone();
            for sug in &decision.missing_suggestions {
                let exists = ov
                    .missing_skill_suggestions
                    .iter()
                    .any(|e| sanitize_skill_name(&e.suggested_name) == sanitize_skill_name(&sug.suggested_name));
                if !exists {
                    ov.missing_skill_suggestions.push(sug.clone());
                }
            }
            if ov.missing_skill_suggestions.len() > 8 {
                let start = ov.missing_skill_suggestions.len() - 8;
                ov.missing_skill_suggestions = ov.missing_skill_suggestions.split_off(start);
            }
            ov.clone()
        };

        let ws_root = self.project_root_str();
        let _ = self
            .session_store
            .save_session_overrides(&self.session_id, &ws_root, &updated_overrides);

        self.emit(AgentEvent::CapabilitiesRouted {
            phase: phase.to_string(),
            active_skills: decision.active_skills,
            injected_skills: decision.injected_skills,
            active_tool_groups: decision.active_tool_groups,
            reasoning: decision.reasoning,
            missing_suggestions: decision.missing_suggestions,
        });
    }

    fn reset_running_on_interrupt(&self) {
        let changed = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .reset_running_subtasks();
        if changed {
            self.emit_scratchpad();
        }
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

    fn build_critic_context(&self, extra_steers: &[String]) -> CriticContext {
        let recent_conversation = {
            let hist = self.runtime.history.lock().expect("session history mutex");
            hist.recent_turns_window(3, 3_600)
                .into_iter()
                .map(|m| {
                    let role = if m.role == crate::types::Role::User {
                        "User"
                    } else {
                        "Assistant"
                    };
                    let snippet = clip_head_and_tail(m.content.trim(), 900);
                    format!("{role}: {snippet}")
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let rolling_summary = self
            .runtime
            .scratchpad
            .lock()
            .expect("scratchpad mutex")
            .rolling_summary
            .clone();
        CriticContext {
            recent_conversation,
            rolling_summary,
            user_steers: extra_steers.to_vec(),
        }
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

        // Unattended scheduled read-only guard: never stall on HITL when running background cron jobs
        if self.readonly_unattended && (name == "ask_user" || is_mutating_tool_call(&name, &args)) {
            let res = json!({
                "ok": false,
                "error": format!("Tool '{name}' is disabled in read-only unattended scheduled runs. Proceed using read-only tools and deliver your final report/artifact."),
            });
            self.emit(AgentEvent::ToolResult {
                name,
                ok: false,
                result: res.clone(),
            });
            return res;
        }

        let action_id = self.runtime.hitl.next_action_id(&name);
        let needs_approval =
            HitlGate::tool_needs_approval_with_args(self.cfg.safety_mode, &name, &args);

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
                    // Feedback is delivered directly inside the tool_result JSON to ExecutorAgent
                    // AND captured in ToolRecord.error for CriticAgent — do NOT duplicate it into
                    // `redirect_queue` (which caused spurious duplicate UserSteered events).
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
                let answer_txt = resp.answer.unwrap_or_default();
                {
                    let mut tl = self.run_timeline.lock().expect("run timeline mutex");
                    tl.push(json!({
                        "type": "hitl_resolved",
                        "action_id": action_id,
                        "approved": true,
                        "answer": answer_txt,
                    }));
                }
                let res = json!({"ok": true, "user_answer": answer_txt});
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
            &self.runtime.history,
            &self.session_store,
            &self.artifact_store,
            &self.schedule_store,
            &self.session_id,
            &self.runtime.processes,
            &self.memory_store,
            &self.skills,
            &self.obs_dir,
            &self.uploads_dir,
            Some(&self.event_tx),
            self.cancel.clone(),
        )
        .await;

        let mut ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if (name == "run_command" || name == "run_skill_script")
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
            "write_file" | "edit_file" | "edit_file_lines" | "update_scratchpad"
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

        let ctx_window = self.active_profile().context_window;
        let delta = ContextCompactor::compact_turn(
            self.helper_provider.as_ref(),
            &prev_summary,
            &prev_ledger,
            &pinned,
            turn_label,
            turn_prompt,
            assistant_response,
            evidence_snippets,
            ctx_window,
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
        if !assistant_reply.trim().is_empty() {
            *self.final_reply.lock().expect("final reply mutex") = assistant_reply.to_string();
        }
        let project_root = self.project_root_str();
        flush_session_state(
            &self.runtime,
            &self.session_store,
            &self.session_id,
            &project_root,
            user_prompt,
            &self.final_reply,
            &self.history_recorded,
            &self.base_timeline,
            &self.run_timeline,
            true,
        );
    }

    /// Checkpoint compacted working memory & rich timeline to SQLite after each Deep subtask
    /// so a later Stop/error never loses completed work, prompts, thoughts, or tool cards.
    fn checkpoint_working_memory(&self, title_hint: &str) {
        let project_root = self.project_root_str();
        flush_session_state(
            &self.runtime,
            &self.session_store,
            &self.session_id,
            &project_root,
            title_hint,
            &self.final_reply,
            &self.history_recorded,
            &self.base_timeline,
            &self.run_timeline,
            false,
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

        let (mut effective_prompt, manual_skill_block) = self.extract_manual_skill_prefix(&self.prompt);
        if !self.attachments.is_empty() {
            let mut lines = vec!["<attached_files>".to_string()];
            for att in &self.attachments {
                let kind_lbl = match att.kind {
                    crate::types::AttachmentKind::Image => "image (also attached visually)",
                    crate::types::AttachmentKind::Document => "document (use read_file on path)",
                    crate::types::AttachmentKind::Text => "text/code (use read_file on path)",
                    crate::types::AttachmentKind::Binary => "binary file",
                };
                lines.push(format!(
                    "- `{}` [{} · {} bytes] -> path: `{}`",
                    att.filename, kind_lbl, att.size_bytes, att.path
                ));
            }
            lines.push("</attached_files>".to_string());
            effective_prompt = format!("{}\n\n{}", lines.join("\n"), effective_prompt);
        }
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
        let light_groups = self.effective_tool_groups(AssistantMode::Light);
        let tools = tools_schema_with_groups(
            ToolSubset::All,
            self.cfg.web.enabled,
            self.cfg.skills.enabled,
            &light_groups,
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
        let mut prior_attempt_context: Option<String> = None;
        let mut run_steers: Vec<String> = Vec::new();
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

            // Honor mid-run user redirection feedback queued between attempts in Light Mode
            let queued_steers: Vec<String> = {
                let mut q = self.runtime.redirect_queue.lock().expect("redirect mutex");
                q.drain(..).collect()
            };
            for fb in queued_steers {
                run_steers.push(fb.clone());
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
                redirect_queue: Some(self.runtime.redirect_queue.clone()),
                user_attachments: self.attachments.clone(),
            };

            let report = executor
                .execute_direct(
                    self.provider.as_ref(),
                    &static_sys,
                    if tail_mem.is_empty() { None } else { Some(&tail_mem) },
                    &prompt_with_skill,
                    prior_attempt_context.as_deref(),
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

            for s in &report.user_steers {
                if !run_steers.contains(s) {
                    run_steers.push(s.clone());
                }
            }

            let deliverable = report.deliverable_response();
            if !deliverable.is_empty() {
                final_response = deliverable.clone();
                *self.final_reply.lock().expect("final reply mutex") = final_response.clone();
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
            let critic_ctx = self.build_critic_context(&run_steers);
            let verdict = match critic
                .evaluate_direct(
                    self.provider.as_ref(),
                    effective_prompt,
                    &report,
                    &critic_ctx,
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

            if verdict.parse_failed {
                self.emit(AgentEvent::Status {
                    message: "Warning: Critic returned non-JSON — stopping verification cleanly."
                        .to_string(),
                });
            }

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

            prior_attempt_context = build_prior_attempt_context(&deliverable, &report.evidence_snippets);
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

        // Deep Mode Pre-Plan Capability Router: select optimal skills + on-demand tool groups for this prompt
        self.run_capability_router("pre_plan", effective_prompt, &[])
            .await;
        if self.cancel.is_cancelled() {
            self.reset_running_on_interrupt();
            self.emit(AgentEvent::Interrupted {
                message: "Execution halted by user.".to_string(),
            });
            return;
        }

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

        // Compute Router-injected skills block so PlannerAgent sees active domain playbooks
        let injected_skills_block = {
            let ov = self.session_overrides_snapshot();
            self.skills
                .build_injected_skills_block(&ov.injected_skills, &self.cfg.skills)
        };

        // Smart "Continue" / "Resume": if an unfinished Deep Mode plan already exists,
        // show our understanding and ask the user for confirmation via AskUser before continuing!
        let existing_unfinished = {
            let mut sp = self.runtime.scratchpad.lock().expect("scratchpad mutex");
            sp.reset_running_subtasks();
            let has_pending = sp.plan.iter().any(|s| s.status == SubtaskStatus::Pending);
            if is_continuation_prompt(effective_prompt) && has_pending {
                Some((
                    sp.goal.clone(),
                    sp.rolling_summary.clone(),
                    sp.plan.clone(),
                ))
            } else {
                None
            }
        };

        let mut resumed_goal: Option<String> = None;
        let mut resumed_completed_ids: HashSet<usize> = HashSet::new();
        let mut subtasks: Vec<Subtask> = Vec::new();
        let mut resumed_from_existing = false;

        if let Some((prev_goal, prev_summary, prev_plan)) = existing_unfinished {
            let done_list: Vec<Subtask> = prev_plan
                .iter()
                .filter(|s| s.status == SubtaskStatus::Done)
                .cloned()
                .collect();
            let pending_list: Vec<Subtask> = prev_plan
                .iter()
                .filter(|s| s.status != SubtaskStatus::Done)
                .cloned()
                .collect();

            let done_txt = if done_list.is_empty() {
                "- (none completed yet)".to_string()
            } else {
                done_list
                    .iter()
                    .map(|s| format!("- [{}] {} (done)", s.id, s.title))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let pending_txt = pending_list
                .iter()
                .map(|s| format!("- [{}] {}", s.id, s.title))
                .collect::<Vec<_>>()
                .join("\n");
            let summary_clip: String = prev_summary.trim().chars().take(420).collect();

            let question = format!(
                "Before resuming, please confirm my understanding of where we left off:\n\n\
                 **Goal:** {}\n\
                 **Completed so far:**\n{done_txt}\n\
                 **Next remaining steps:**\n{pending_txt}{}\n\n\
                 Reply `yes` / `continue` (or click **You decide**) to proceed, or type any corrections/adjustments first:",
                if prev_goal.trim().is_empty() {
                    effective_prompt
                } else {
                    prev_goal.trim()
                },
                if summary_clip.is_empty() {
                    String::new()
                } else {
                    format!("\n**Current summary:** {summary_clip}")
                }
            );

            let action_id = self.runtime.hitl.next_action_id("ask_user");
            self.action_to_session
                .write()
                .expect("action_to_session rwlock")
                .insert(action_id.clone(), self.session_id.clone());

            let ev = AgentEvent::AskUser {
                action_id: action_id.clone(),
                question,
                options: vec![
                    "Approve and continue".to_string(),
                    "Replan with changes".to_string(),
                ],
                multi_select: false,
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
                self.reset_running_on_interrupt();
                self.emit(AgentEvent::Interrupted {
                    message: "Resume confirmation cancelled by user.".to_string(),
                });
                return;
            };

            let user_answer = resp
                .answer
                .as_deref()
                .or(resp.feedback.as_deref())
                .unwrap_or("")
                .trim()
                .to_string();
            {
                let mut tl = self.run_timeline.lock().expect("run timeline mutex");
                tl.push(json!({
                    "type": "hitl_resolved",
                    "action_id": action_id,
                    "approved": resp.approved,
                    "answer": user_answer,
                }));
            }

            if !resp.approved {
                self.emit(AgentEvent::Interrupted {
                    message: "Resume declined by user.".to_string(),
                });
                return;
            }

            for d in &done_list {
                resumed_completed_ids.insert(d.id);
            }
            let effective_goal = if prev_goal.trim().is_empty() {
                effective_prompt.to_string()
            } else {
                prev_goal.clone()
            };
            resumed_goal = Some(effective_goal.clone());
            resumed_from_existing = true;

            if is_resume_confirmation(&user_answer) {
                subtasks = prev_plan;
                self.emit(AgentEvent::PlanUpdated {
                    reason: "Resuming unfinished plan after user confirmation.".to_string(),
                    subtasks: subtasks.clone(),
                });
            } else {
                // User provided corrections/adjustments — adapt remaining pending steps cleanly!
                let next_id = prev_plan.iter().map(|s| s.id).max().unwrap_or(0) + 1;
                let sp_view = self
                    .runtime
                    .scratchpad
                    .lock()
                    .expect("scratchpad mutex")
                    .build_agent_view(profile.scratchpad_max_chars);
                if let Some(revised) = planner
                    .replan(
                        self.provider.as_ref(),
                        &effective_goal,
                        &snapshot,
                        &done_list,
                        &pending_list,
                        "User provided corrections/adjustments before resuming unfinished plan.",
                        &user_answer,
                        &bus.format_recent_log(8),
                        &sp_view,
                        next_id,
                        ctx_window,
                        &self.cancel,
                    )
                    .await
                {
                    let mut combined = done_list.clone();
                    combined.extend(revised.subtasks);
                    subtasks = combined;
                    self.runtime
                        .scratchpad
                        .lock()
                        .expect("scratchpad mutex")
                        .replace_remaining_plan(&resumed_completed_ids, &subtasks);
                    self.emit(AgentEvent::PlanUpdated {
                        reason: format!("Adjusted plan per user correction: {user_answer}"),
                        subtasks: subtasks.clone(),
                    });
                    self.emit_scratchpad();
                } else {
                    subtasks = prev_plan;
                    self.emit(AgentEvent::PlanUpdated {
                        reason: "Resuming unfinished plan.".to_string(),
                        subtasks: subtasks.clone(),
                    });
                }
            }
        }

        if !resumed_from_existing {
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
                        &injected_skills_block,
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

            subtasks = plan.subtasks;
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
                                &subtasks,
                                "User requested plan modification prior to execution.",
                                &fb,
                                &bus.format_recent_log(8),
                                &sp_view,
                                1,
                                ctx_window,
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
                                &subtasks,
                                "User added refinement instructions.",
                                &fb,
                                &bus.format_recent_log(8),
                                &sp_view,
                                1,
                                ctx_window,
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
        }

        let active_goal_str = resumed_goal.as_deref().unwrap_or(effective_prompt);

        let mut task_map: BTreeMap<usize, Subtask> =
            subtasks.into_iter().map(|s| (s.id, s)).collect();
        let mut completed_ids: HashSet<usize> = resumed_completed_ids;
        let mut failed_ids: HashSet<usize> = HashSet::new();
        let mut overall_solution = String::new();
        let max_replans = 4usize;
        let mut replan_count = 0usize;

        while task_map
            .keys()
            .any(|id| !completed_ids.contains(id) && !failed_ids.contains(id))
        {
            if self.cancel.is_cancelled() {
                self.reset_running_on_interrupt();
                self.emit(AgentEvent::Interrupted {
                    message: "Execution halted by user.".to_string(),
                });
                return;
            }

            // Refresh system prompt & routed on-demand tool groups for each subtask
            let static_sys = self.build_static_system_prompt(AssistantMode::Deep);
            let deep_groups = self.effective_tool_groups(AssistantMode::Deep);
            let tools = tools_schema_with_groups(
                ToolSubset::All,
                self.cfg.web.enabled,
                self.cfg.skills.enabled,
                &deep_groups,
            );

            // Dynamic replanning on mid-run user redirection queued between subtasks
            let maybe_redirect = {
                let mut q = self
                    .runtime
                    .redirect_queue
                    .lock()
                    .expect("redirect mutex");
                if q.is_empty() {
                    None
                } else {
                    Some(q.drain(..).collect::<Vec<_>>().join("\n"))
                }
            };
            if let Some(fb) = maybe_redirect
                && replan_count < max_replans
            {
                replan_count += 1;
                let next_id = task_map.keys().copied().max().unwrap_or(0) + 1;
                self.emit(AgentEvent::UserSteered {
                    message: fb.clone(),
                    timestamp: Utc::now().to_rfc3339(),
                });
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
                let remaining_pending: Vec<Subtask> = task_map
                    .iter()
                    .filter(|(id, _)| !completed_ids.contains(id) && !failed_ids.contains(id))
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
                        active_goal_str,
                        &self.snapshot_workspace(),
                        &completed,
                        &remaining_pending,
                        "User requested mid-run redirection.",
                        &fb,
                        &bus.format_recent_log(8),
                        &sp_view,
                        next_id,
                        ctx_window,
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
                            &pending,
                            &format!(
                                "Subtasks {failed_sorted:?} failed, blocking remaining dependencies."
                            ),
                            "Work around failed steps or produce an alternative path.",
                            &bus.format_recent_log(8),
                            &sp_view,
                            next_id,
                            ctx_window,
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
            let mut prior_attempt_context: Option<String> = None;
            let mut step_steers: Vec<String> = Vec::new();
            let mut succeeded = false;
            let mut replanned_this_step = false;
            let mut step_response = String::new();
            let mut step_evidence: Vec<String> = Vec::new();
            let mut step_masked = 0usize;

            loop {
                if self.cancel.is_cancelled() {
                    self.reset_running_on_interrupt();
                    self.emit(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                    return;
                }
                // Honor mid-run user redirection feedback queued before retry
                if !self
                    .runtime
                    .redirect_queue
                    .lock()
                    .expect("redirect mutex")
                    .is_empty()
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
                    redirect_queue: Some(self.runtime.redirect_queue.clone()),
                    user_attachments: self.attachments.clone(),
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
                        prior_attempt_context.as_deref(),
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
                    self.reset_running_on_interrupt();
                    self.emit(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                    return;
                }

                for s in &report.user_steers {
                    if !step_steers.contains(s) {
                        step_steers.push(s.clone());
                    }
                }

                let deliverable = report.deliverable_response();
                if !deliverable.is_empty() {
                    overall_solution = deliverable.clone();
                    step_response = deliverable.clone();
                    *self.final_reply.lock().expect("final reply mutex") = overall_solution.clone();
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

                let critic_ctx = self.build_critic_context(&step_steers);
                let verdict = match critic
                    .evaluate_stream(
                        self.provider.as_ref(),
                        &subtask,
                        &report,
                        active_goal_str,
                        &critic_ctx,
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
                    let remaining_pending: Vec<Subtask> = task_map
                        .iter()
                        .filter(|(id, _)| !completed_ids.contains(id) && !failed_ids.contains(id))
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
                            &remaining_pending,
                            &format!(
                                "Subtask [{sid}] '{}' failed: {}",
                                subtask.title, verdict.reason
                            ),
                            &feedback,
                            &bus.format_recent_log(8),
                            &sp_view,
                            next_id,
                            ctx_window,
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

                prior_attempt_context =
                    build_prior_attempt_context(&deliverable, &report.evidence_snippets);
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

                // Post-subtask Rolling Summary & Continuity Ledger compaction + Post-Compaction Router + SQLite checkpoint
                self.run_compactor(
                    &format!("Subtask [{sid}] {}", subtask.title),
                    &subtask.scope,
                    &step_response,
                    &step_evidence,
                    step_masked,
                )
                .await;
                self.run_capability_router(
                    "post_compaction",
                    &format!(
                        "Completed [{sid}] {}. Original goal: {effective_prompt}",
                        subtask.title
                    ),
                    &step_evidence,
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
        "edit_file" => {
            let path = arg_str(args, &["path"]);
            if let Some(batch) = parse_batch_edits_arg(args) {
                preview_batch_edit_diff(&path, &batch, &roots).ok().flatten()
            } else if args.get("start_line").is_some() && arg_str(args, &["target"]).is_empty() {
                let start = arg_usize(args, "start_line", 1);
                let end = arg_usize(args, "end_line", start);
                let new_text = arg_str(args, &["new_text", "replacement"]);
                preview_edit_diff(&path, start, end, &new_text, &roots)
                    .ok()
                    .flatten()
            } else {
                let target = arg_str(args, &["target"]);
                let replacement = arg_str(args, &["replacement"]);
                let replace_all = arg_bool(args, "replace_all", false);
                preview_search_replace_diff(&path, &target, &replacement, replace_all, &roots)
                    .ok()
                    .flatten()
            }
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

fn parse_batch_edits_arg(args: &Value) -> Option<Vec<BatchEdit>> {
    let arr = args.get("edits").and_then(Value::as_array)?;
    if arr.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let target = arg_str(item, &["target", "old_text", "search"]);
        let replacement = arg_str(item, &["replacement", "new_text", "replace"]);
        let replace_all = arg_bool(item, "replace_all", false);
        out.push(BatchEdit {
            target,
            replacement,
            replace_all,
        });
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_tool_impl(
    name: &str,
    args: &Value,
    cfg: &AppConfig,
    profile: &ContextProfile,
    scratchpad: &Mutex<ScratchpadManager>,
    session_history: &Mutex<SessionHistory>,
    session_store: &SessionStore,
    artifact_store: &ArtifactStore,
    schedule_store: &ScheduleStore,
    session_id: &str,
    processes: &ProcessRegistry,
    memory_store: &MemoryStore,
    skills: &SkillRegistry,
    obs_dir: &Path,
    uploads_dir: &Path,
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

    // Extra read-only roots for masked session observations, per-session uploads, & ALL installed skill dirs
    let mut read_roots = roots.clone();
    read_roots.push(obs_dir.to_path_buf());
    read_roots.push(uploads_dir.to_path_buf());
    read_roots.extend(skills.all_skill_dirs());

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
        "list_tree" => {
            let path = {
                let p = arg_str(args, &["path"]);
                if p.is_empty() { default_root_str } else { p }
            };
            let max_depth = arg_usize(args, "max_depth", 3);
            let max_entries = arg_usize(args, "max_entries", 150);
            map_guard(list_tree(&path, &read_roots, max_depth, max_entries))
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
            let context_lines = arg_usize(args, "context_lines", 0);
            map_guard(search_in_files(
                &query,
                &root,
                &roots,
                glob_opt,
                context_lines,
                50,
                limits.max_file_bytes.min(16_000),
            ))
        }
        "read_file" => {
            let path = arg_str(args, &["path"]);
            let ext = Path::new(&path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if is_image_extension(&ext) {
                match guard_path(&path, &read_roots) {
                    Ok(p) if p.is_file() => {
                        let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                        let mime = crate::vision::mime_from_extension(&p);
                        let (w, h) = image::image_dimensions(&p).unwrap_or((0, 0));
                        json!({
                            "ok": true,
                            "format": "image",
                            "path": p.to_string_lossy(),
                            "mime_type": mime,
                            "size_bytes": size,
                            "width": w,
                            "height": h,
                            "vision_image_path": p.to_string_lossy(),
                            "note": "Image attached visually to the next turn for Vision-capable models.",
                        })
                    }
                    Ok(_) => json!({"ok": false, "error": format!("Image file does not exist: {path}")}),
                    Err(err) => map_guard(Err(err)),
                }
            } else if is_document_extension(&ext) {
                let max_chars = arg_usize(args, "max_chars", 12_000);
                let start_char = arg_usize(args, "start_char", 0);
                let page_start = args.get("page_start").map(|_| arg_usize(args, "page_start", 1));
                let page_end = args.get("page_end").map(|_| arg_usize(args, "page_end", 1));
                map_guard(read_document_with_options(
                    &path,
                    &read_roots,
                    max_chars,
                    start_char,
                    page_start,
                    page_end,
                ))
            } else if args.get("start_line").is_some() || args.get("end_line").is_some() {
                let start = arg_usize(args, "start_line", 1);
                let end = arg_usize(args, "end_line", start.saturating_add(199));
                let include_ln = arg_bool(args, "include_line_numbers", true);
                map_guard(read_file_lines_with_options(
                    &path,
                    &read_roots,
                    start,
                    end,
                    limits.max_read_lines,
                    limits.max_file_bytes,
                    include_ln,
                ))
            } else {
                let include_ln = arg_bool(args, "include_line_numbers", true);
                map_guard(read_file_with_options(
                    &path,
                    &read_roots,
                    limits.max_file_bytes,
                    include_ln,
                ))
            }
        }
        "read_file_lines" => {
            let path = arg_str(args, &["path"]);
            let start = arg_usize(args, "start_line", 1);
            let end = arg_usize(args, "end_line", start.saturating_add(99));
            let include_ln = arg_bool(args, "include_line_numbers", true);
            map_guard(read_file_lines_with_options(
                &path,
                &read_roots,
                start,
                end,
                limits.max_read_lines,
                limits.max_file_bytes,
                include_ln,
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
        "edit_file" => {
            let path = arg_str(args, &["path"]);
            let val = if let Some(batch) = parse_batch_edits_arg(args) {
                map_guard(edit_file_batch(&path, &batch, &roots))
            } else if args.get("start_line").is_some() && arg_str(args, &["target"]).is_empty() {
                let start = arg_usize(args, "start_line", 1);
                let end = arg_usize(args, "end_line", start);
                let new_text = arg_str(args, &["new_text", "replacement"]);
                map_guard(edit_file_lines(
                    &path,
                    start,
                    end,
                    &new_text,
                    &roots,
                    cfg.agents.create_edit_backups,
                ))
            } else {
                let target = arg_str(args, &["target"]);
                let replacement = arg_str(args, &["replacement"]);
                let replace_all = arg_bool(args, "replace_all", false);
                map_guard(edit_file(&path, &target, &replacement, replace_all, &roots))
            };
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
        "edit_file_lines" => {
            let path = arg_str(args, &["path"]);
            let start = arg_usize(args, "start_line", 1);
            let end = arg_usize(args, "end_line", start);
            let new_text = arg_str(args, &["new_text"]);
            let val = map_guard(edit_file_lines(
                &path,
                start,
                end,
                &new_text,
                &roots,
                cfg.agents.create_edit_backups,
            ));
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
        "manage_files" => {
            let action = arg_str(args, &["action"]).to_ascii_lowercase();
            match action.as_str() {
                "move" | "rename" => {
                    let from = arg_str(args, &["from", "src", "path"]);
                    let to = arg_str(args, &["to", "dst"]);
                    map_guard(move_file(&from, &to, &roots))
                }
                "copy" => {
                    let from = arg_str(args, &["from", "src", "path"]);
                    let to = arg_str(args, &["to", "dst"]);
                    map_guard(copy_file(&from, &to, &roots))
                }
                "delete" | "remove" | "rm" => {
                    let path = arg_str(args, &["path", "from"]);
                    let recursive = arg_bool(args, "recursive", false);
                    map_guard(delete_file(&path, recursive, &roots))
                }
                "mkdir" | "make_dir" | "create_dir" => {
                    let path = arg_str(args, &["path", "to"]);
                    map_guard(make_dir(&path, &roots))
                }
                other => json!({"ok": false, "error": format!("Unknown manage_files action '{other}'. Use move, copy, delete, or mkdir.")}),
            }
        }
        "move_file" => {
            let from = arg_str(args, &["from", "src"]);
            let to = arg_str(args, &["to", "dst"]);
            map_guard(move_file(&from, &to, &roots))
        }
        "copy_file" => {
            let from = arg_str(args, &["from", "src"]);
            let to = arg_str(args, &["to", "dst"]);
            map_guard(copy_file(&from, &to, &roots))
        }
        "delete_file" => {
            let path = arg_str(args, &["path"]);
            let recursive = arg_bool(args, "recursive", false);
            map_guard(delete_file(&path, recursive, &roots))
        }
        "make_dir" => {
            let path = arg_str(args, &["path"]);
            map_guard(make_dir(&path, &roots))
        }
        "run_command" => {
            let cmd = arg_str(args, &["cmd"]);
            let cwd_arg = arg_str(args, &["cwd"]);
            let shell_arg = arg_str(args, &["shell"]);
            let default_cwd = roots
                .first()
                .cloned()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let target_cwd = if !cwd_arg.trim().is_empty() {
                match guard_path(cwd_arg.trim(), &roots) {
                    Ok(p) if p.is_dir() => p,
                    Ok(_) => {
                        return json!({"ok": false, "error": format!("cwd is not a directory: {cwd_arg}")});
                    }
                    Err(err) => return map_guard(Err(err)),
                }
            } else {
                default_cwd
            };
            let shell_opt = if shell_arg.trim().is_empty() {
                None
            } else {
                Some(shell_arg.as_str())
            };
            run_command_with_shell(
                &cmd,
                &target_cwd,
                shell_opt,
                &cfg.workspace.blocked_commands,
                cfg.workspace.command_timeout_secs,
                limits.max_command_output_chars,
                cancel,
            )
            .await
        }
        "run_skill_script" => {
            if !cfg.skills.enabled {
                return json!({"ok": false, "error": "Local skills are currently disabled."});
            }
            let skill_name = arg_str(args, &["skill_name", "skill"]);
            let script = arg_str(args, &["script"]);
            let cwd_arg = arg_str(args, &["cwd"]);
            let script_args: Vec<String> = args
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from).or_else(|| Some(v.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            let default_cwd = roots
                .first()
                .cloned()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let cwd_opt = if cwd_arg.trim().is_empty() {
                None
            } else {
                Some(cwd_arg.as_str())
            };
            run_skill_script(
                skills,
                &skill_name,
                &script,
                &script_args,
                cwd_opt,
                &default_cwd,
                &roots,
                cfg.workspace.command_timeout_secs,
                limits.max_command_output_chars,
                cancel,
            )
            .await
        }
        "manage_process" => {
            let action = arg_str(args, &["action"]).to_ascii_lowercase();
            match action.as_str() {
                "start" | "run" => {
                    let cmd = arg_str(args, &["cmd", "command"]);
                    let cwd_arg = arg_str(args, &["cwd"]);
                    let shell_arg = arg_str(args, &["shell"]);
                    let default_cwd = roots
                        .first()
                        .cloned()
                        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
                    processes
                        .start_process(
                            &cmd,
                            if cwd_arg.trim().is_empty() { None } else { Some(cwd_arg.as_str()) },
                            if shell_arg.trim().is_empty() { None } else { Some(shell_arg.as_str()) },
                            &default_cwd,
                            &roots,
                            &cfg.workspace.blocked_commands,
                        )
                        .await
                }
                "read" | "output" | "status" => {
                    let pid = arg_str(args, &["process_id", "id"]);
                    let max_chars = arg_usize(args, "max_chars", 4_000);
                    processes.read_process_output(&pid, max_chars)
                }
                "send_input" | "stdin" | "input" | "write" => {
                    let pid = arg_str(args, &["process_id", "id"]);
                    let input = arg_str(args, &["input", "text"]);
                    let append_newline = arg_bool(args, "append_newline", true);
                    let close_stdin = arg_bool(args, "close_stdin", false);
                    processes.send_input(&pid, &input, append_newline, close_stdin).await
                }
                "stop" | "kill" => {
                    let pid = arg_str(args, &["process_id", "id"]);
                    processes.stop_process(&pid)
                }
                "list" => processes.list_processes(),
                other => json!({"ok": false, "error": format!("Unknown manage_process action '{other}'. Use start, read, send_input, stop, or list.")}),
            }
        }
        "send_process_input" => {
            let pid = arg_str(args, &["process_id", "id"]);
            let input = arg_str(args, &["input", "text"]);
            let append_newline = arg_bool(args, "append_newline", true);
            let close_stdin = arg_bool(args, "close_stdin", false);
            processes.send_input(&pid, &input, append_newline, close_stdin).await
        }
        "start_process" => {
            let cmd = arg_str(args, &["cmd"]);
            let cwd_arg = arg_str(args, &["cwd"]);
            let shell_arg = arg_str(args, &["shell"]);
            let default_cwd = roots
                .first()
                .cloned()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            processes
                .start_process(
                    &cmd,
                    if cwd_arg.trim().is_empty() { None } else { Some(cwd_arg.as_str()) },
                    if shell_arg.trim().is_empty() { None } else { Some(shell_arg.as_str()) },
                    &default_cwd,
                    &roots,
                    &cfg.workspace.blocked_commands,
                )
                .await
        }
        "read_process_output" => {
            let pid = arg_str(args, &["process_id"]);
            let max_chars = arg_usize(args, "max_chars", 4_000);
            processes.read_process_output(&pid, max_chars)
        }
        "stop_process" => {
            let pid = arg_str(args, &["process_id"]);
            processes.stop_process(&pid)
        }
        "http_request" => {
            let method = arg_str(args, &["method"]);
            let url = arg_str(args, &["url"]);
            let body_str = arg_str(args, &["body"]);
            let timeout = arg_usize(args, "timeout_secs", 15) as u64;
            let headers_map: Option<BTreeMap<String, String>> = args
                .get("headers")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                });
            http_request(
                &method,
                &url,
                headers_map.as_ref(),
                if body_str.is_empty() { None } else { Some(body_str.as_str()) },
                timeout,
                limits.max_file_bytes.min(16_000),
                cancel,
            )
            .await
        }
        "diff_files" => {
            let path_a = arg_str(args, &["path_a"]);
            let path_b = arg_str(args, &["path_b"]);
            map_guard(diff_files(&path_a, &path_b, &read_roots))
        }
        "read_document" => {
            let path = arg_str(args, &["path"]);
            let max_chars = arg_usize(args, "max_chars", 12_000);
            let start_char = arg_usize(args, "start_char", 0);
            let page_start = args.get("page_start").map(|_| arg_usize(args, "page_start", 1));
            let page_end = args.get("page_end").map(|_| arg_usize(args, "page_end", 1));
            map_guard(read_document_with_options(
                &path,
                &read_roots,
                max_chars,
                start_char,
                page_start,
                page_end,
            ))
        }
        "download_file" => {
            let url = arg_str(args, &["url"]);
            let path = arg_str(args, &["path"]);
            map_guard(download_file(&url, &path, &roots, cancel).await)
        }
        "clipboard" => {
            let action = arg_str(args, &["action"]).to_ascii_lowercase();
            if action == "write" || action == "set" || action == "copy" {
                let text = arg_str(args, &["text", "content"]);
                clipboard_write(&text).await
            } else {
                clipboard_read().await
            }
        }
        "clipboard_read" => clipboard_read().await,
        "clipboard_write" => {
            let text = arg_str(args, &["text"]);
            clipboard_write(&text).await
        }
        "manage_artifact" => {
            let action = arg_str(args, &["action"]).to_ascii_lowercase();
            match action.as_str() {
                "create" => {
                    let title = arg_str(args, &["title"]);
                    let kind = arg_str(args, &["kind"]);
                    let content = arg_str(args, &["content"]);
                    match artifact_store.create(session_id, &title, &kind, &content) {
                        Ok(art) => {
                            if let Some(tx) = event_tx {
                                let _ = tx.send(AgentEvent::ArtifactUpdated {
                                    artifact: art.clone(),
                                });
                            }
                            json!({"ok": true, "artifact": art})
                        }
                        Err(err) => json!({"ok": false, "error": err.to_string()}),
                    }
                }
                "update" => {
                    let aid = arg_str(args, &["artifact_id", "id"]);
                    let title = arg_str(args, &["title"]);
                    let content = args.get("content").and_then(Value::as_str);
                    let status = args.get("status").and_then(Value::as_str);
                    match artifact_store.update(
                        &aid,
                        if title.trim().is_empty() { None } else { Some(title.as_str()) },
                        content,
                        status,
                    ) {
                        Ok(Some(art)) => {
                            if let Some(tx) = event_tx {
                                let _ = tx.send(AgentEvent::ArtifactUpdated {
                                    artifact: art.clone(),
                                });
                            }
                            json!({"ok": true, "artifact": art})
                        }
                        Ok(None) => json!({"ok": false, "error": format!("Artifact '{aid}' not found")}),
                        Err(err) => json!({"ok": false, "error": err.to_string()}),
                    }
                }
                "read" | "get" => {
                    let aid = arg_str(args, &["artifact_id", "id"]);
                    match artifact_store.get(&aid) {
                        Ok(Some(art)) => json!({"ok": true, "artifact": art}),
                        Ok(None) => json!({"ok": false, "error": format!("Artifact '{aid}' not found")}),
                        Err(err) => json!({"ok": false, "error": err.to_string()}),
                    }
                }
                "list" => match artifact_store.list_for_session(session_id) {
                    Ok(items) => json!({
                        "ok": true,
                        "count": items.len(),
                        "artifacts": items.iter().map(|a| json!({
                            "id": a.id,
                            "title": a.title,
                            "kind": a.kind,
                            "version": a.version,
                            "status": a.status,
                            "comments": a.comments.len(),
                            "updated_at": a.updated_at,
                        })).collect::<Vec<_>>(),
                    }),
                    Err(err) => json!({"ok": false, "error": err.to_string()}),
                },
                other => json!({"ok": false, "error": format!("Unknown manage_artifact action '{other}'. Use create, update, read, or list.")}),
            }
        }
        "manage_schedule" => {
            let action = arg_str(args, &["action"]).to_ascii_lowercase();
            match action.as_str() {
                "list" | "" => match schedule_store.list() {
                    Ok(items) => json!({"ok": true, "count": items.len(), "schedules": items}),
                    Err(err) => json!({"ok": false, "error": err.to_string()}),
                },
                "create" => {
                    let name = arg_str(args, &["name"]);
                    let prompt = arg_str(args, &["prompt"]);
                    let kind = match arg_str(args, &["trigger_kind"]).to_ascii_lowercase().as_str() {
                        "once" | "timer" | "one_shot" => ScheduleTriggerKind::Once,
                        _ => ScheduleTriggerKind::Cron,
                    };
                    let cron_expr = arg_str(args, &["cron_expr", "cron"]);
                    let run_at = {
                        let s = arg_str(args, &["run_at", "run_at_utc"]);
                        if s.trim().is_empty() { None } else { Some(s) }
                    };
                    let web_enabled = arg_bool(args, "web_enabled", true);
                    let allow_writes = arg_bool(args, "allow_writes", false);
                    let reuse_session = arg_bool(args, "reuse_session", false);
                    let req = NewScheduleRequest {
                        name,
                        prompt,
                        trigger_kind: kind,
                        cron_expr,
                        run_at_utc: run_at,
                        enabled: true,
                        workspace_root: default_root_str.clone(),
                        provider: Some(cfg.active_provider),
                        model: Some(cfg.provider_settings(cfg.active_provider).model.clone()),
                        assistant_mode: cfg.assistant_mode,
                        web_enabled,
                        allow_writes,
                        reuse_session,
                    };
                    match schedule_store.create(req) {
                        Ok(s) => json!({"ok": true, "schedule": s}),
                        Err(err) => json!({"ok": false, "error": err}),
                    }
                }
                "pause" | "disable" => {
                    let id = arg_str(args, &["schedule_id", "id"]);
                    match schedule_store.set_enabled(&id, false) {
                        Ok(Some(s)) => json!({"ok": true, "schedule": s}),
                        Ok(None) => json!({"ok": false, "error": format!("Schedule '{id}' not found")}),
                        Err(err) => json!({"ok": false, "error": err}),
                    }
                }
                "resume" | "enable" => {
                    let id = arg_str(args, &["schedule_id", "id"]);
                    match schedule_store.set_enabled(&id, true) {
                        Ok(Some(s)) => json!({"ok": true, "schedule": s}),
                        Ok(None) => json!({"ok": false, "error": format!("Schedule '{id}' not found")}),
                        Err(err) => json!({"ok": false, "error": err}),
                    }
                }
                "delete" | "remove" => {
                    let id = arg_str(args, &["schedule_id", "id"]);
                    match schedule_store.delete(&id) {
                        Ok(true) => json!({"ok": true, "deleted": id}),
                        Ok(false) => json!({"ok": false, "error": format!("Schedule '{id}' not found")}),
                        Err(err) => json!({"ok": false, "error": err.to_string()}),
                    }
                }
                other => json!({"ok": false, "error": format!("Unknown manage_schedule action '{other}'. Use list, create, pause, resume, or delete.")}),
            }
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
        "read_scratchpad" => {
            let section = arg_str(args, &["section"]);
            let sec_low = section.trim().to_ascii_lowercase();
            let snap = scratchpad.lock().expect("scratchpad mutex").snapshot();
            match sec_low.as_str() {
                "" | "all" => json!({
                    "ok": true,
                    "section": "all",
                    "scratchpad": snap,
                }),
                "goal" => json!({"ok": true, "section": "goal", "goal": snap.goal}),
                "pinned_facts" => json!({"ok": true, "section": "pinned_facts", "pinned_facts": snap.pinned_facts}),
                "rolling_summary" => json!({"ok": true, "section": "rolling_summary", "rolling_summary": snap.rolling_summary}),
                "continuity_ledger" => json!({"ok": true, "section": "continuity_ledger", "continuity_ledger": snap.continuity_ledger}),
                "plan" => json!({"ok": true, "section": "plan", "plan": snap.plan}),
                "files" => json!({"ok": true, "section": "files", "files": snap.files}),
                "discoveries" => json!({"ok": true, "section": "discoveries", "discoveries": snap.discoveries}),
                "notes" => json!({"ok": true, "section": "notes", "notes": snap.notes}),
                "evidence" => json!({"ok": true, "section": "evidence", "evidence": snap.evidence}),
                "user_prompts" => json!({"ok": true, "section": "user_prompts", "user_prompts": snap.user_prompts}),
                other => json!({
                    "ok": false,
                    "error": format!("Unknown scratchpad section '{other}'. Valid: all, goal, pinned_facts, rolling_summary, continuity_ledger, plan, files, discoveries, notes, evidence, user_prompts."),
                }),
            }
        }
        "read_history" => {
            let last_n = arg_usize(args, "last_n", 8).clamp(1, 30);
            let query = arg_str(args, &["query"]);
            let q_low = query.trim().to_ascii_lowercase();
            let include_tools = arg_bool(args, "include_tools", false);

            let msgs: Vec<Value> = {
                let hist = session_history.lock().expect("session history mutex");
                let iter = hist.messages.iter().enumerate();
                let mut matched: Vec<Value> = iter
                    .filter(|(_, m)| {
                        q_low.is_empty() || m.content.to_ascii_lowercase().contains(&q_low)
                    })
                    .map(|(idx, m)| {
                        let role = match m.role {
                            crate::types::Role::User => "user",
                            crate::types::Role::Assistant => "assistant",
                            crate::types::Role::System => "system",
                            crate::types::Role::Tool => "tool",
                        };
                        let content: String = m.content.chars().take(2_500).collect();
                        json!({
                            "index": idx + 1,
                            "role": role,
                            "content": content,
                            "truncated": m.content.chars().count() > 2_500,
                        })
                    })
                    .collect();
                if matched.len() > last_n {
                    matched = matched.split_off(matched.len() - last_n);
                }
                matched
            };

            let mut out = json!({
                "ok": true,
                "count": msgs.len(),
                "messages": msgs,
            });

            if include_tools {
                let stored_events = session_store
                    .get_session(session_id)
                    .ok()
                    .flatten()
                    .map(|r| r.timeline_events)
                    .unwrap_or_default();
                let mut highlights: Vec<Value> = stored_events
                    .into_iter()
                    .filter(|ev| {
                        let t = ev.get("type").and_then(Value::as_str).unwrap_or("");
                        matches!(
                            t,
                            "run_start"
                                | "plan_created"
                                | "plan_updated"
                                | "tool_executing"
                                | "tool_result"
                                | "subtask_evaluated"
                                | "user_steered"
                                | "ask_user"
                                | "hitl_resolved"
                                | "capabilities_routed"
                        )
                    })
                    .filter(|ev| {
                        q_low.is_empty() || ev.to_string().to_ascii_lowercase().contains(&q_low)
                    })
                    .collect();
                if highlights.len() > last_n * 2 {
                    highlights = highlights.split_off(highlights.len() - last_n * 2);
                }
                out["timeline_highlights"] = json!(highlights);
            }
            out
        }
        "update_scratchpad" => {
            let ledger = arg_str(args, &["continuity_ledger"]);
            let replace_ledger = arg_bool(args, "replace_ledger", true);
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

const MAX_STORED_TIMELINE_EVENTS: usize = 600;
const MAX_STORED_TOOL_RESULT_CHARS: usize = 4_000;

/// Build a bounded summary of the previous attempt's draft & tool evidence so Critic retries
/// can refine existing work instead of re-running searches or drafting from scratch.
fn build_prior_attempt_context(draft: &str, evidence: &[String]) -> Option<String> {
    let mut parts = Vec::new();
    if !evidence.is_empty() {
        let start = evidence.len().saturating_sub(8);
        let ev_lines = evidence[start..]
            .iter()
            .map(|e| format!("- {e}"))
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(format!("Tools already executed in previous attempt:\n{ev_lines}"));
    }
    if !draft.trim().is_empty() {
        let clipped = clip_head_and_tail(draft.trim(), 3_600);
        parts.push(format!("Previous draft response:\n{clipped}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

/// Detect concise continuation prompts like `"Continue"`, `"Resume"`, `"Keep going"`, `"Proceed"`.
pub fn is_continuation_prompt(raw: &str) -> bool {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || c.is_whitespace())
        .collect();
    let norm = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    matches!(
        norm.as_str(),
        "continue"
            | "resume"
            | "proceed"
            | "keep going"
            | "go on"
            | "carry on"
            | "continue please"
            | "resume please"
            | "please continue"
            | "please resume"
            | "continue working"
            | "resume working"
            | "go ahead"
    )
}

/// Detect whether the user's AskUser response confirms resuming as-is (vs. supplying corrections).
pub fn is_resume_confirmation(raw: &str) -> bool {
    let norm: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || c.is_whitespace())
        .collect();
    let norm = norm.split_whitespace().collect::<Vec<_>>().join(" ");
    if norm.is_empty() || norm.starts_with("use your best judgment") {
        return true;
    }
    matches!(
        norm.as_str(),
        "y"
            | "yes"
            | "ok"
            | "okay"
            | "sure"
            | "go"
            | "continue"
            | "resume"
            | "proceed"
            | "approved"
            | "approve"
            | "looks good"
            | "all good"
            | "correct"
            | "yes continue"
            | "yes proceed"
            | "yes resume"
            | "go ahead"
    )
}

/// Coalesce and bound persistable `AgentEvent`s for SQLite `timeline_json` replay.
pub fn record_persistable_timeline_event(buf: &mut Vec<Value>, ev: &AgentEvent) {
    match ev {
        // High-frequency ephemeral telemetry excluded from persistent timeline
        AgentEvent::Status { .. }
        | AgentEvent::UsageMetrics { .. }
        | AgentEvent::ScratchpadUpdated { .. }
        | AgentEvent::TurnStart { .. }
        | AgentEvent::Complete { .. }
        | AgentEvent::AgentMessage { .. } => return,
        // `AskUser` + `hitl_resolved` already represent Q&A cleanly without a duplicate tool card
        AgentEvent::ToolResult { name, .. } if name == "ask_user" => return,
        AgentEvent::Token { content } => {
            if let Some(last) = buf.last_mut()
                && last.get("type").and_then(Value::as_str) == Some("token")
                && let Some(prev) = last.get("content").and_then(Value::as_str)
            {
                let mut merged = prev.to_string();
                merged.push_str(content);
                last["content"] = json!(merged);
                return;
            }
            buf.push(json!({"type": "token", "content": content}));
            return;
        }
        AgentEvent::Thinking { content } => {
            if let Some(last) = buf.last_mut()
                && last.get("type").and_then(Value::as_str) == Some("thinking")
                && let Some(prev) = last.get("content").and_then(Value::as_str)
            {
                let mut merged = prev.to_string();
                merged.push_str(content);
                last["content"] = json!(merged);
                return;
            }
            buf.push(json!({"type": "thinking", "content": content}));
            return;
        }
        AgentEvent::ToolResult { name, ok, result } => {
            let raw_str = result.to_string();
            let capped_result = if raw_str.chars().count() > MAX_STORED_TOOL_RESULT_CHARS {
                let preview: String = raw_str.chars().take(MAX_STORED_TOOL_RESULT_CHARS).collect();
                json!({
                    "ok": ok,
                    "truncated_preview": preview,
                })
            } else {
                result.clone()
            };
            buf.push(json!({
                "type": "tool_result",
                "name": name,
                "ok": ok,
                "result": capped_result,
            }));
            return;
        }
        _ => {}
    }

    if let Ok(val) = serde_json::to_value(ev) {
        buf.push(val);
    }
}

/// Persist history, coalesced rich timeline events, scratchpad, and overrides to SQLite.
/// Safe to call mid-run (incremental checkpoint) and unconditionally after Stop/Error/Complete!
#[allow(clippy::too_many_arguments)]
fn flush_session_state(
    rt: &SessionRuntime,
    session_store: &SessionStore,
    session_id: &str,
    project_root: &str,
    user_prompt: &str,
    final_reply: &Mutex<String>,
    history_recorded: &AtomicBool,
    base_timeline: &[Value],
    run_timeline: &Mutex<Vec<Value>>,
    is_final_flush: bool,
) {
    let _plock = rt.persist_lock.lock().expect("persist lock");
    if rt.deleted.load(Ordering::SeqCst) {
        return;
    }

    let reply_str = final_reply.lock().expect("final reply mutex").clone();
    let messages_snapshot = {
        let mut hist = rt.history.lock().expect("session history mutex");
        if is_final_flush && !user_prompt.trim().is_empty() {
            if !history_recorded.swap(true, Ordering::SeqCst) {
                let effective_reply = if reply_str.trim().is_empty() {
                    "(run stopped before final reply)".to_string()
                } else {
                    reply_str.clone()
                };
                hist.record_turn(user_prompt, &effective_reply);
            } else if !reply_str.trim().is_empty() {
                let max_chars = hist.max_assistant_chars;
                if let Some(last) = hist.messages.last_mut()
                    && last.role == crate::types::Role::Assistant
                {
                    let capped: String = reply_str.trim().chars().take(max_chars).collect();
                    last.content = capped;
                }
            }
        }
        hist.messages.clone()
    };

    let sp_snap = rt.scratchpad.lock().expect("scratchpad mutex").snapshot();
    let ov_snap = rt.overrides.read().expect("overrides rwlock").clone();

    let mut combined_tl = base_timeline.to_vec();
    {
        let rt_events = run_timeline.lock().expect("run timeline mutex");
        combined_tl.extend(rt_events.iter().cloned());
    }
    if combined_tl.len() > MAX_STORED_TIMELINE_EVENTS {
        let keep_from = combined_tl.len() - MAX_STORED_TIMELINE_EVENTS;
        combined_tl = combined_tl.split_off(keep_from);
    }

    let _ = session_store.save_session_full(
        session_id,
        project_root,
        Some(user_prompt),
        &messages_snapshot,
        &combined_tl,
        Some(&sp_snap),
        Some(&ov_snap),
    );
}

#[cfg(test)]
mod v161_tests {
    use super::*;

    #[test]
    fn continuation_and_confirmation_helpers_work() {
        assert!(is_continuation_prompt("Continue"));
        assert!(is_continuation_prompt("  resume please! "));
        assert!(is_continuation_prompt("keep going"));
        assert!(!is_continuation_prompt("continue building the login page with OAuth"));

        assert!(is_resume_confirmation("yes"));
        assert!(is_resume_confirmation("Continue"));
        assert!(is_resume_confirmation("Use your best judgment and choose the most sensible default."));
        assert!(!is_resume_confirmation("Skip Docker and focus only on React frontend"));
    }

    #[test]
    fn timeline_recorder_coalesces_tokens_and_thinking_and_caps_tools() {
        let mut buf = Vec::new();
        record_persistable_timeline_event(&mut buf, &AgentEvent::Thinking { content: "A".into() });
        record_persistable_timeline_event(&mut buf, &AgentEvent::Thinking { content: "B".into() });
        record_persistable_timeline_event(&mut buf, &AgentEvent::Token { content: "Hi ".into() });
        record_persistable_timeline_event(&mut buf, &AgentEvent::Token { content: "there".into() });
        record_persistable_timeline_event(&mut buf, &AgentEvent::Status { message: "noise".into() });
        record_persistable_timeline_event(
            &mut buf,
            &AgentEvent::ToolResult {
                name: "ask_user".into(),
                ok: true,
                result: json!({"ok": true}),
            },
        );
        record_persistable_timeline_event(
            &mut buf,
            &AgentEvent::ToolResult {
                name: "read_file".into(),
                ok: true,
                result: json!({"content": "x".repeat(10_000)}),
            },
        );

        assert_eq!(buf.len(), 3);
        assert_eq!(buf[0]["type"], "thinking");
        assert_eq!(buf[0]["content"], "AB");
        assert_eq!(buf[1]["type"], "token");
        assert_eq!(buf[1]["content"], "Hi there");
        assert_eq!(buf[2]["type"], "tool_result");
        assert!(buf[2]["result"]["truncated_preview"].is_string());
    }
}

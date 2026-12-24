use crate::context::ContextProfile;
use crate::types::{
    AssistantMode, ClassifierMode, ContextMode, LocalLockPolicy, ProviderKind, SafetyMode,
    WebSearchBackend,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use thiserror::Error;
use url::Url;
use uuid::Uuid;

pub const DEFAULT_MAGNITUDE_URL: &str = "http://127.0.0.1:10100/inference/v1";
pub const DEFAULT_OPENROUTER_URL: &str = "https://openrouter.ai/api/v1";
pub const DEFAULT_OPENAI_COMPAT_URL: &str = "http://localhost:1234/v1";
pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_GEMINI_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error reading/writing config: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub roots: Vec<PathBuf>,
    pub output_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub command_timeout_secs: u64,
    pub max_file_bytes: Option<usize>,
    pub max_command_output_chars: Option<usize>,
    pub blocked_commands: Vec<String>,
    pub confirm_commands: Vec<String>,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        let base_data = default_app_data_dir();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self {
            roots: vec![cwd.clone()],
            output_dir: cwd.join("output"),
            data_dir: base_data.clone(),
            log_dir: base_data.join("logs").join("sessions"),
            command_timeout_secs: 30,
            max_file_bytes: None,
            max_command_output_chars: None,
            blocked_commands: vec![
                "rm -rf".to_string(),
                "rm -r /".to_string(),
                "dd if=".to_string(),
                "mkfs".to_string(),
                "remove-item -recurse -force".to_string(),
                "rd /s /q".to_string(),
                "rmdir /s /q".to_string(),
                "del /f /s /q".to_string(),
                "format c:".to_string(),
                "diskpart".to_string(),
            ],
            confirm_commands: vec![
                "mv", "cp", "pip", "npm", "brew", "chmod", "chown", "sudo", "curl", "wget", "rm",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TimeoutConfig {
    pub connect_secs: u64,
    pub read_secs: u64,
    pub overload_max_retries: usize,
    pub overload_retry_delay_secs: f64,
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        Self {
            connect_secs: 15,
            read_secs: 600,
            overload_max_retries: 4,
            overload_retry_delay_secs: 1.5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentLoopConfig {
    pub enable_thinking: bool,
    pub send_thinking_control: bool,
    /// Deprecated v1.0 field retained solely for transparent TOML migration to `assistant_mode`.
    pub classifier_mode: ClassifierMode,
    pub planner_enabled: bool,
    pub planner_discovery_tools: Option<bool>,
    pub max_subtasks: usize,
    pub plan_approval: Option<bool>,
    /// Optional Critic toggle for Light Assistant Mode (Deep Mode ALWAYS auto-enables Critic).
    pub critic_enabled: bool,
    /// Optional retry cap for Light Mode when Critic is ON (`0` = unlimited until satisfied or Stop).
    pub light_critic_max_retries: usize,
    pub max_subtask_retries: usize,
    pub critic_temperature: f32,
    pub max_turns_direct: usize,
    pub max_turns_subtask: usize,
    /// Automatically compact working memory / rolling summary after Deep subtasks and tool/long Light turns.
    pub auto_summarize_turns: bool,
    /// Optional explicit max output token override (uses upgraded context profile default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens_override: Option<usize>,
    /// Minimum byte size for offloading stale tool outputs to disk via reversible observation masking.
    pub observation_offload_bytes: usize,
    pub ollama_embeddings: bool,
    pub debug_level: u8,
    /// Optional secondary provider for fast background agents (Capability Router + Compactor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_provider: Option<ProviderKind>,
    /// Optional model name on `helper_provider` (defaults to provider's configured model if empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_model: Option<String>,
    /// Whether `edit_file_lines` writes `.bak` files next to edited files (default false — clean workspaces).
    #[serde(default)]
    pub create_edit_backups: bool,
}

impl Default for AgentLoopConfig {
    fn default() -> Self {
        Self {
            enable_thinking: true,
            send_thinking_control: true,
            classifier_mode: ClassifierMode::Auto,
            planner_enabled: true,
            planner_discovery_tools: None,
            max_subtasks: 12,
            plan_approval: None,
            critic_enabled: false,
            light_critic_max_retries: 0,
            max_subtask_retries: 0,
            critic_temperature: 0.1,
            max_turns_direct: 20,
            max_turns_subtask: 20,
            auto_summarize_turns: true,
            max_output_tokens_override: None,
            observation_offload_bytes: 2_000,
            ollama_embeddings: true,
            debug_level: 1,
            helper_provider: None,
            helper_model: None,
            create_edit_backups: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WebConfig {
    pub enabled: bool,
    pub backend: WebSearchBackend,
    pub searxng_url: String,
    pub gemini_grounding_model: String,
    pub max_results: usize,
    pub fetch_timeout_secs: u64,
    pub max_fetch_chars: usize,
    pub allow_private_ips: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: WebSearchBackend::DuckDuckGo,
            searxng_url: "http://127.0.0.1:8888".to_string(),
            gemini_grounding_model: "gemini-3.5-flash-lite".to_string(),
            max_results: 6,
            fetch_timeout_secs: 20,
            max_fetch_chars: 12_000,
            allow_private_ips: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SkillsConfig {
    pub enabled: bool,
    pub disabled_skills: Vec<String>,
    pub max_catalog_entries: usize,
    /// Automatically run the Deep Mode Capability Router (skills + on-demand tool groups).
    pub router_enabled: bool,
    /// Maximum number of top Router-selected skills to auto-inject directly into prompt context.
    pub max_injected_skills: usize,
    /// Total character budget for auto-injected skill bodies (~12,000 chars ≈ 3k tokens).
    pub max_injected_chars: usize,
    /// Keep Light Mode lean by exposing only built-in skills unless manually overridden per session.
    pub light_mode_builtin_only: bool,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            disabled_skills: Vec::new(),
            max_catalog_entries: 16,
            router_enabled: true,
            max_injected_skills: 2,
            max_injected_chars: 12_000,
            light_mode_builtin_only: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProviderSettings {
    pub url: String,
    pub api_key: String,
    pub model: String,
    pub recent_models: Vec<String>,
    pub context_window: Option<usize>,
    /// OpenRouter attribution metadata (optional, used only by OpenRouter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProvidersConfig {
    pub magnitude: ProviderSettings,
    pub openrouter: ProviderSettings,
    pub openai_compatible: ProviderSettings,
    pub ollama: ProviderSettings,
    pub gemini: ProviderSettings,
}

impl Default for ProvidersConfig {
    fn default() -> Self {
        Self {
            magnitude: ProviderSettings {
                url: DEFAULT_MAGNITUDE_URL.to_string(),
                api_key: String::new(),
                model: "default".to_string(),
                recent_models: Vec::new(),
                context_window: None,
                site_url: None,
                app_name: None,
            },
            openrouter: ProviderSettings {
                url: DEFAULT_OPENROUTER_URL.to_string(),
                api_key: String::new(),
                model: "openrouter/auto".to_string(),
                recent_models: Vec::new(),
                context_window: Some(131_072),
                site_url: Some("https://github.com/Nikunj-Gupta-1/Local-Agent-Rs".to_string()),
                app_name: Some("Local Agent".to_string()),
            },
            openai_compatible: ProviderSettings {
                url: DEFAULT_OPENAI_COMPAT_URL.to_string(),
                api_key: String::new(),
                model: "local-model".to_string(),
                recent_models: Vec::new(),
                context_window: None,
                site_url: None,
                app_name: None,
            },
            ollama: ProviderSettings {
                url: DEFAULT_OLLAMA_URL.to_string(),
                api_key: String::new(),
                model: "gemma4-e4b-64k:latest".to_string(),
                recent_models: Vec::new(),
                context_window: Some(65_536),
                site_url: None,
                app_name: None,
            },
            gemini: ProviderSettings {
                url: DEFAULT_GEMINI_URL.to_string(),
                api_key: String::new(),
                model: "gemini-3.8-flash".to_string(),
                recent_models: Vec::new(),
                context_window: Some(131_072),
                site_url: None,
                app_name: None,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerConfig {
    /// Interface to bind in `--serve` remote workspace mode (`"0.0.0.0"` exposes localhost + Tailscale).
    pub bind_host: String,
    /// Persistent port in `--serve` mode (default `7860`).
    pub port: u16,
    /// Persistent access token for remote Tailscale Web/API access (auto-generated if empty).
    pub access_token: String,
    /// Allow seamless login from `127.0.0.1` / `::1` loopback without re-entering the token.
    pub auto_auth_localhost: bool,
    /// Local GPU lock policy across concurrent sessions/devices.
    pub local_lock_policy: LocalLockPolicy,
    /// Grace window (seconds) after a local run finishes before another session may acquire the local GPU lock.
    pub local_lock_grace_secs: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_host: "0.0.0.0".to_string(),
            port: 7860,
            access_token: String::new(),
            auto_auth_localhost: true,
            local_lock_policy: LocalLockPolicy::ActiveRunWithGrace,
            local_lock_grace_secs: 120,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceConfig {
    pub enabled: bool,
    /// Native local Whisper + Kokoro-82M worker URL (default `http://127.0.0.1:8178`).
    pub worker_url: String,
    /// `"local"` (faster-whisper on host CPU), `"local_with_gemini_fallback"`, or `"gemini"`.
    pub stt_backend: String,
    /// `"local"` (Kokoro-82M neural TTS streamed to browser) or `"browser"`.
    pub tts_backend: String,
    /// Default Kokoro voice ID (e.g. `"af_heart"`, `"af_bella"`, `"am_adam"`).
    pub tts_voice: String,
    /// Speech rate multiplier (`0.6` - `1.8`, default `1.0`).
    pub tts_speed: f32,
    /// Silence duration (ms) before auto-sending in Hands-Free Voice Mode.
    pub hands_free_silence_ms: u64,
    /// Automatically speak assistant replies aloud when Voice Mode is active.
    pub auto_speak: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            worker_url: "http://127.0.0.1:8178".to_string(),
            stt_backend: "local_with_gemini_fallback".to_string(),
            tts_backend: "local".to_string(),
            tts_voice: "af_heart".to_string(),
            tts_speed: 1.0,
            hands_free_silence_ms: 1500,
            auto_speak: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub active_provider: ProviderKind,
    pub assistant_mode: AssistantMode,
    pub context_mode: ContextMode,
    pub safety_mode: SafetyMode,
    pub workspace: WorkspaceConfig,
    pub timeouts: TimeoutConfig,
    pub agents: AgentLoopConfig,
    pub web: WebConfig,
    pub skills: SkillsConfig,
    pub voice: VoiceConfig,
    pub providers: ProvidersConfig,
    pub server: ServerConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_provider: ProviderKind::Ollama,
            assistant_mode: AssistantMode::Light,
            context_mode: ContextMode::Normal,
            safety_mode: SafetyMode::Safe,
            workspace: WorkspaceConfig::default(),
            timeouts: TimeoutConfig::default(),
            agents: AgentLoopConfig::default(),
            web: WebConfig::default(),
            skills: SkillsConfig::default(),
            voice: VoiceConfig::default(),
            providers: ProvidersConfig::default(),
            server: ServerConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveLimits {
    pub max_file_bytes: usize,
    pub max_command_output_chars: usize,
    pub max_dir_entries: usize,
    pub max_read_lines: usize,
}

impl EffectiveLimits {
    /// Combine active context profile caps with optional config upper-bound overrides.
    pub fn resolve(cfg: &AppConfig, profile: &ContextProfile) -> Self {
        let mut max_file_bytes = profile.max_file_bytes;
        if let Some(cap) = cfg.workspace.max_file_bytes.filter(|&v| v > 0) {
            max_file_bytes = max_file_bytes.min(cap);
        }

        let mut max_command_output_chars = profile.max_command_output_chars;
        if let Some(cap) = cfg.workspace.max_command_output_chars.filter(|&v| v > 0) {
            max_command_output_chars = max_command_output_chars.min(cap);
        }

        Self {
            max_file_bytes,
            max_command_output_chars,
            max_dir_entries: profile.max_dir_entries,
            max_read_lines: profile.max_read_lines,
        }
    }
}

impl AppConfig {
    pub fn default_config_path() -> PathBuf {
        if let Ok(env_path) = std::env::var("LOCAL_AGENT_CONFIG") {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                return expand_tilde(Path::new(trimmed));
            }
        }
        default_app_data_dir().join("config.toml")
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        let raw_table: toml::Value = toml::from_str(&raw)?;
        let has_explicit_assistant_mode = raw_table.get("assistant_mode").is_some();
        let mut cfg: AppConfig = toml::from_str(&raw)?;
        if !has_explicit_assistant_mode && cfg.agents.classifier_mode == ClassifierMode::AlwaysPlan {
            cfg.assistant_mode = AssistantMode::Deep;
        }
        // Auto-migrate discontinued gemini-2.5-flash grounding default to gemini-3.5-flash-lite
        if cfg
            .web
            .gemini_grounding_model
            .trim()
            .eq_ignore_ascii_case("gemini-2.5-flash")
        {
            cfg.web.gemini_grounding_model = "gemini-3.5-flash-lite".to_string();
        }
        cfg.normalize_all_urls();
        Ok(cfg)
    }

    /// Write TOML atomically (unique UUID temp file + rename) with `0600` permissions on Unix.
    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(self)?;
        let tmp_name = format!(
            ".{}.{}.{}.tmp",
            path.file_name().and_then(|s| s.to_str()).unwrap_or("config.toml"),
            std::process::id(),
            &Uuid::new_v4().simple().to_string()[..8],
        );
        let tmp_path = path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, serialized.as_bytes())?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }

        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn provider_settings(&self, kind: ProviderKind) -> &ProviderSettings {
        match kind {
            ProviderKind::Magnitude => &self.providers.magnitude,
            ProviderKind::Openrouter => &self.providers.openrouter,
            ProviderKind::OpenaiCompatible => &self.providers.openai_compatible,
            ProviderKind::Ollama => &self.providers.ollama,
            ProviderKind::Gemini => &self.providers.gemini,
        }
    }

    pub fn provider_settings_mut(&mut self, kind: ProviderKind) -> &mut ProviderSettings {
        match kind {
            ProviderKind::Magnitude => &mut self.providers.magnitude,
            ProviderKind::Openrouter => &mut self.providers.openrouter,
            ProviderKind::OpenaiCompatible => &mut self.providers.openai_compatible,
            ProviderKind::Ollama => &mut self.providers.ollama,
            ProviderKind::Gemini => &mut self.providers.gemini,
        }
    }

    pub fn resolved_api_key(&self, kind: ProviderKind) -> String {
        let configured = self.provider_settings(kind).api_key.trim();
        if !configured.is_empty() {
            return configured.to_string();
        }
        if let Some(env_var) = kind.env_api_key()
            && let Ok(val) = std::env::var(env_var)
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        String::new()
    }

    pub fn set_provider_url(&mut self, kind: ProviderKind, raw: &str) -> String {
        let normalized = match kind {
            ProviderKind::Magnitude => normalize_magnitude_url(raw),
            ProviderKind::Openrouter => normalize_openai_base_url(raw, DEFAULT_OPENROUTER_URL),
            ProviderKind::OpenaiCompatible => {
                normalize_openai_base_url(raw, DEFAULT_OPENAI_COMPAT_URL)
            }
            ProviderKind::Ollama => normalize_ollama_url(raw, DEFAULT_OLLAMA_URL),
            ProviderKind::Gemini => DEFAULT_GEMINI_URL.to_string(),
        };
        self.provider_settings_mut(kind).url = normalized.clone();
        normalized
    }

    pub fn set_provider_model(&mut self, kind: ProviderKind, model: &str, remember: bool) -> String {
        let cleaned = model.trim();
        let final_model = if cleaned.is_empty() {
            default_model_for(kind).to_string()
        } else {
            cleaned.to_string()
        };
        let settings = self.provider_settings_mut(kind);
        settings.model = final_model.clone();
        if remember {
            settings.recent_models.retain(|m| m != &final_model);
            settings.recent_models.insert(0, final_model.clone());
            settings.recent_models.truncate(12);
        }
        final_model
    }

    /// Ordered, deduplicated model list for a single provider (active -> recent -> discovered -> fallbacks).
    pub fn saved_models(&self, kind: ProviderKind, discovered: &[String]) -> Vec<String> {
        let settings = self.provider_settings(kind);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_unique = |val: &str| {
            let trimmed = val.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        };

        push_unique(&settings.model);
        for m in &settings.recent_models {
            push_unique(m);
        }
        for m in discovered {
            push_unique(m);
        }
        for m in kind.fallback_models() {
            push_unique(m);
        }
        out
    }

    pub fn active_context_profile(&self) -> ContextProfile {
        let prov_ctx = self.provider_settings(self.active_provider).context_window;
        ContextProfile::for_mode(self.context_mode, prov_ctx)
    }

    pub fn normalize_all_urls(&mut self) {
        let mag = self.providers.magnitude.url.clone();
        self.set_provider_url(ProviderKind::Magnitude, &mag);
        let or = self.providers.openrouter.url.clone();
        self.set_provider_url(ProviderKind::Openrouter, &or);
        let oai = self.providers.openai_compatible.url.clone();
        self.set_provider_url(ProviderKind::OpenaiCompatible, &oai);
        let oll = self.providers.ollama.url.clone();
        self.set_provider_url(ProviderKind::Ollama, &oll);
    }

    pub fn resolved_workspace_roots(&self) -> Vec<PathBuf> {
        if self.workspace.roots.is_empty() {
            return vec![std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))];
        }
        self.workspace
            .roots
            .iter()
            .map(|p| expand_tilde(p))
            .collect()
    }

    pub fn resolved_output_dir(&self) -> PathBuf {
        expand_tilde(&self.workspace.output_dir)
    }

    pub fn resolved_data_dir(&self) -> PathBuf {
        expand_tilde(&self.workspace.data_dir)
    }

    pub fn resolved_log_dir(&self) -> PathBuf {
        expand_tilde(&self.workspace.log_dir)
    }

    pub fn resolved_skills_dir(&self) -> PathBuf {
        self.resolved_data_dir().join("skills")
    }

    pub fn resolved_observations_dir(&self, session_id: &str) -> PathBuf {
        let safe_id: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(48)
            .collect();
        let leaf = if safe_id.is_empty() {
            "default".to_string()
        } else {
            safe_id
        };
        self.resolved_data_dir().join("observations").join(leaf)
    }

    pub fn resolved_scratchpads_dir(&self) -> PathBuf {
        self.resolved_data_dir().join("scratchpads")
    }
}

pub fn default_model_for(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Magnitude => "default",
        ProviderKind::Openrouter => "openrouter/auto",
        ProviderKind::OpenaiCompatible => "local-model",
        ProviderKind::Ollama => "gemma4-e4b-64k:latest",
        ProviderKind::Gemini => "gemini-3.8-flash",
    }
}

fn home_dir_os() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(profile));
        }
        if let (Some(drive), Some(path)) =
            (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            let mut combined = drive;
            combined.push(path);
            if !combined.is_empty() {
                return Some(PathBuf::from(combined));
            }
        }
    }
    None
}

pub fn default_app_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|v| !v.is_empty()))
        {
            return PathBuf::from(dir).join("LocalAgent");
        }
        if let Some(home) = home_dir_os() {
            return home.join("AppData").join("Local").join("LocalAgent");
        }
        PathBuf::from(".local-agent")
    }

    #[cfg(not(windows))]
    {
        if let Some(home_path) = home_dir_os() {
            #[cfg(target_os = "macos")]
            {
                return home_path
                    .join("Library")
                    .join("Application Support")
                    .join("LocalAgent");
            }
            #[cfg(not(target_os = "macos"))]
            {
                return home_path.join(".local").join("share").join("local-agent");
            }
        }
        PathBuf::from(".local-agent")
    }
}

pub fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~"
        && let Some(home) = home_dir_os()
    {
        return home;
    }
    if let Some(stripped) = raw.strip_prefix("~/")
        && let Some(home) = home_dir_os()
    {
        return home.join(stripped);
    }
    #[cfg(windows)]
    if let Some(stripped) = raw.strip_prefix("~\\")
        && let Some(home) = home_dir_os()
    {
        return home.join(stripped);
    }
    path.to_path_buf()
}

/// Normalize bare IP (`100.64.0.10`), host:port (`100.64.0.10:10100`),
/// or full URL (`http://100.64.0.10:10100/inference/v1/`) cleanly for Magnitude.
pub fn normalize_magnitude_url(raw: &str) -> String {
    let val = raw.trim();
    if val.is_empty() {
        return DEFAULT_MAGNITUDE_URL.to_string();
    }
    let with_scheme = if val.contains("://") {
        val.to_string()
    } else {
        format!("http://{val}")
    };
    let Ok(parsed) = Url::parse(&with_scheme) else {
        return with_scheme.trim_end_matches('/').to_string();
    };

    let scheme = parsed.scheme();
    let host = parsed.host_str().unwrap_or("127.0.0.1");
    let mut port = parsed.port();
    let raw_path = parsed.path().trim_end_matches('/');

    let path = if raw_path.is_empty() {
        if port.is_none() {
            port = Some(10100);
        }
        "/inference/v1".to_string()
    } else if raw_path == "/inference" {
        "/inference/v1".to_string()
    } else {
        raw_path.to_string()
    };

    let authority = match port {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    format!("{scheme}://{authority}{path}")
}

/// Normalize any standard OpenAI-compatible base URL (LM Studio, OpenRouter, vLLM, Groq, etc.).
pub fn normalize_openai_base_url(raw: &str, default_url: &str) -> String {
    let val = raw.trim();
    if val.is_empty() {
        return default_url.trim_end_matches('/').to_string();
    }
    let with_scheme = if val.contains("://") {
        val.to_string()
    } else {
        format!("http://{val}")
    };
    let Ok(parsed) = Url::parse(&with_scheme) else {
        return with_scheme.trim_end_matches('/').to_string();
    };

    let scheme = parsed.scheme();
    let host = parsed.host_str().unwrap_or("localhost");
    let authority = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    let raw_path = parsed.path().trim_end_matches('/');
    let path = if raw_path.is_empty() { "/v1" } else { raw_path };
    format!("{scheme}://{authority}{path}")
}

pub fn normalize_ollama_url(raw: &str, default_url: &str) -> String {
    let val = raw.trim();
    if val.is_empty() {
        return default_url.trim_end_matches('/').to_string();
    }
    let with_scheme = if val.contains("://") {
        val.to_string()
    } else {
        format!("http://{val}")
    };
    with_scheme.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_normalization_matches_expected_formats() {
        assert_eq!(
            normalize_magnitude_url("100.64.0.10"),
            "http://100.64.0.10:10100/inference/v1"
        );
        assert_eq!(
            normalize_magnitude_url("192.0.2.10:10100"),
            "http://192.0.2.10:10100/inference/v1"
        );
        assert_eq!(
            normalize_magnitude_url("http://192.0.2.10:10100/inference/v1/"),
            "http://192.0.2.10:10100/inference/v1"
        );
        assert_eq!(
            normalize_magnitude_url("https://laptop.ts.net/inference/v1"),
            "https://laptop.ts.net/inference/v1"
        );
        assert_eq!(
            normalize_openai_base_url("192.0.2.10:1234", DEFAULT_OPENAI_COMPAT_URL),
            "http://192.0.2.10:1234/v1"
        );
        assert_eq!(
            normalize_openai_base_url("https://openrouter.ai/api/v1/", DEFAULT_OPENROUTER_URL),
            "https://openrouter.ai/api/v1"
        );
    }

    #[test]
    fn config_roundtrip_model_isolation_and_limit_clamping() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        let mut cfg = AppConfig {
            active_provider: ProviderKind::Magnitude,
            context_mode: ContextMode::Low,
            ..Default::default()
        };
        cfg.set_provider_url(ProviderKind::Magnitude, "100.64.0.10");
        cfg.set_provider_model(
            ProviderKind::Magnitude,
            "hf:LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-QAD-Q4_0.gguf",
            true,
        );
        cfg.set_provider_model(ProviderKind::Openrouter, "anthropic/claude-sonnet-4", true);
        cfg.workspace.max_file_bytes = Some(4096);
        cfg.save_atomic(&cfg_path).unwrap();

        let loaded = AppConfig::load(&cfg_path).unwrap();
        assert_eq!(
            loaded.providers.magnitude.url,
            "http://100.64.0.10:10100/inference/v1"
        );
        assert_eq!(
            loaded.providers.ollama.model,
            "gemma4-e4b-64k:latest",
            "Ollama must stay isolated from Magnitude's active model"
        );
        assert_eq!(
            loaded.providers.openrouter.model,
            "anthropic/claude-sonnet-4"
        );

        let low = ContextProfile::for_mode(ContextMode::Low, None);
        let lim = EffectiveLimits::resolve(&loaded, &low);
        assert_eq!(lim.max_file_bytes, 4096);

        let mut huge_cap = loaded.clone();
        huge_cap.workspace.max_file_bytes = Some(999_999);
        let clamped = EffectiveLimits::resolve(&huge_cap, &low);
        assert_eq!(clamped.max_file_bytes, low.max_file_bytes);
    }

    #[test]
    fn platform_app_data_dir_and_tilde_expansion() {
        let data_dir = default_app_data_dir();
        assert!(!data_dir.as_os_str().is_empty());

        #[cfg(windows)]
        {
            assert_eq!(
                data_dir.file_name().and_then(|s| s.to_str()),
                Some("LocalAgent")
            );
            let expanded_slash = expand_tilde(Path::new("~/Documents/demo"));
            let expanded_backslash = expand_tilde(Path::new(r"~\Documents\demo"));
            assert!(!expanded_slash.to_string_lossy().starts_with('~'));
            assert!(!expanded_backslash.to_string_lossy().starts_with('~'));
            assert_eq!(expanded_slash.file_name().and_then(|s| s.to_str()), Some("demo"));
            assert_eq!(expanded_backslash.file_name().and_then(|s| s.to_str()), Some("demo"));
        }

        #[cfg(not(windows))]
        {
            let expanded = expand_tilde(Path::new("~/demo"));
            if std::env::var_os("HOME").is_some() {
                assert!(!expanded.to_string_lossy().starts_with('~'));
            }
        }
    }
}

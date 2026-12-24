use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Canonical AI provider identifiers (aligned with latest Local Agent spec: OpenRouter replaces NVIDIA NIM).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Magnitude,
    Openrouter,
    OpenaiCompatible,
    Ollama,
    Gemini,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 5] = [
        ProviderKind::Magnitude,
        ProviderKind::Openrouter,
        ProviderKind::OpenaiCompatible,
        ProviderKind::Ollama,
        ProviderKind::Gemini,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Magnitude => "magnitude",
            ProviderKind::Openrouter => "openrouter",
            ProviderKind::OpenaiCompatible => "openai_compatible",
            ProviderKind::Ollama => "ollama",
            ProviderKind::Gemini => "gemini",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProviderKind::Magnitude => "Magnitude",
            ProviderKind::Openrouter => "OpenRouter",
            ProviderKind::OpenaiCompatible => "OpenAI-Compatible",
            ProviderKind::Ollama => "Local Ollama",
            ProviderKind::Gemini => "Google Gemini",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "magnitude" => Some(Self::Magnitude),
            "openrouter" | "open_router" => Some(Self::Openrouter),
            "openai_compatible" | "openai-compatible" | "lmstudio" | "lm_studio" | "lm studio" => {
                Some(Self::OpenaiCompatible)
            }
            "ollama" | "local ollama" => Some(Self::Ollama),
            "gemini" | "google gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    pub fn editable_endpoint(self) -> bool {
        !matches!(self, Self::Gemini)
    }

    /// Local providers share local GPU/VRAM and use the mutually exclusive `LocalGpuLock`.
    /// Cloud providers (`Gemini`, `Openrouter`) run concurrently across sessions.
    pub fn is_local(self) -> bool {
        matches!(self, Self::Ollama | Self::OpenaiCompatible | Self::Magnitude)
    }

    pub fn endpoint_label(self) -> &'static str {
        match self {
            Self::Magnitude => "Magnitude URL:",
            Self::Openrouter => "OpenRouter URL:",
            Self::OpenaiCompatible => "API Base URL:",
            Self::Ollama => "Ollama URL:",
            Self::Gemini => "Endpoint:",
        }
    }

    pub fn env_api_key(self) -> Option<&'static str> {
        match self {
            Self::Magnitude => Some("MAGNITUDE_API_KEY"),
            Self::Openrouter => Some("OPENROUTER_API_KEY"),
            Self::OpenaiCompatible => Some("OPENAI_API_KEY"),
            Self::Ollama => None,
            Self::Gemini => Some("GEMINI_API_KEY"),
        }
    }

    pub fn fallback_models(self) -> &'static [&'static str] {
        match self {
            Self::Magnitude => &["default"],
            Self::Openrouter => &[
                "openrouter/auto",
                "anthropic/claude-sonnet-4",
                "openai/gpt-4o-mini",
                "google/gemini-3.5-flash-lite",
                "deepseek/deepseek-chat-v3-0324",
            ],
            Self::OpenaiCompatible => &["local-model"],
            Self::Ollama => &[],
            Self::Gemini => &[
                "gemini-4-neon",
                "gemini-4-hydrogen",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
                "gemini-3.5-flash-lite",
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMode {
    Low,
    Normal,
    High,
}

impl ContextMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low (16k)",
            Self::Normal => "Normal (64k)",
            Self::High => "High (128k+)",
        }
    }

    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" | "low 16k" | "low (16k)" | "16k" => Some(Self::Low),
            "normal" | "normal 64k" | "normal (64k)" | "medium" | "64k" => Some(Self::Normal),
            "high" | "high 128k+" | "high (128k+)" | "128k" | "128k+" | "cloud" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyMode {
    Safe,
    Auto,
    Strict,
}

impl SafetyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Auto => "auto",
            Self::Strict => "strict",
        }
    }

    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "safe" => Some(Self::Safe),
            "auto" => Some(Self::Auto),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantMode {
    #[default]
    Light,
    Deep,
}

impl AssistantMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Deep => "deep",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light Assistant",
            Self::Deep => "Deep Assistant",
        }
    }

    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" | "direct" | "fast" | "direct_only" => Some(Self::Light),
            "deep" | "plan" | "planning" | "always_plan" | "always" => Some(Self::Deep),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchBackend {
    #[default]
    DuckDuckGo,
    Searxng,
    GeminiGrounding,
}

impl WebSearchBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duck_duck_go",
            Self::Searxng => "searxng",
            Self::GeminiGrounding => "gemini_grounding",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo (Free)",
            Self::Searxng => "SearXNG / RustXNG",
            Self::GeminiGrounding => "Gemini Google Grounding",
        }
    }

    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ddg" | "duckduckgo" | "duck_duck_go" => Some(Self::DuckDuckGo),
            "searxng" | "rustxng" | "xng" => Some(Self::Searxng),
            "gemini" | "gemini_grounding" | "google" => Some(Self::GeminiGrounding),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalLockPolicy {
    #[default]
    ActiveRunWithGrace,
    StrictTabLock,
}

impl LocalLockPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ActiveRunWithGrace => "active_run_with_grace",
            Self::StrictTabLock => "strict_tab_lock",
        }
    }

    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active_run_with_grace" | "grace" | "active" => Some(Self::ActiveRunWithGrace),
            "strict_tab_lock" | "strict" | "tab" => Some(Self::StrictTabLock),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGroup {
    FileManagement,
    BackgroundProcesses,
    ApiAndDiff,
    DocumentsAndOs,
}

impl ToolGroup {
    pub const ALL: [ToolGroup; 4] = [
        ToolGroup::FileManagement,
        ToolGroup::BackgroundProcesses,
        ToolGroup::ApiAndDiff,
        ToolGroup::DocumentsAndOs,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FileManagement => "file_management",
            Self::BackgroundProcesses => "background_processes",
            Self::ApiAndDiff => "api_and_diff",
            Self::DocumentsAndOs => "documents_and_os",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FileManagement => "File Management",
            Self::BackgroundProcesses => "Background Processes",
            Self::ApiAndDiff => "API & Diff",
            Self::DocumentsAndOs => "Documents & OS",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::FileManagement => "manage_files(action=move|copy|delete|mkdir) — moving, renaming, copying, deleting, or creating files/folders",
            Self::BackgroundProcesses => "manage_process(action=start|read|send_input|stop|list) — running dev servers, watchers, or interactive background processes",
            Self::ApiAndDiff => "http_request, diff_files — calling local/remote HTTP endpoints and comparing files with unified diffs",
            Self::DocumentsAndOs => "download_file, clipboard(action=read|write) — downloading remote URLs and reading/writing system clipboard",
        }
    }

    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "file_management" | "file-management" | "files" | "file_ops" => {
                Some(Self::FileManagement)
            }
            "background_processes" | "background-processes" | "processes" | "process" => {
                Some(Self::BackgroundProcesses)
            }
            "api_and_diff" | "api-and-diff" | "api" | "http" | "diff" => Some(Self::ApiAndDiff),
            "documents_and_os" | "documents-and-os" | "documents" | "docs" | "os" => {
                Some(Self::DocumentsAndOs)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingSkillSuggestion {
    pub suggested_name: String,
    pub reason: String,
    #[serde(default)]
    pub search_query: String,
    #[serde(default)]
    pub dismissed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillActivationState {
    Builtin,
    RouterInjected,
    RouterReady,
    PinnedOn,
    PinnedOff,
    #[default]
    Off,
}

/// Per-session configuration overrides persisted in `sessions.db` so multiple
/// devices/sessions can work independently on different folders, models, and modes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_mode: Option<AssistantMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_mode: Option<ContextMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critic_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_router_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub injected_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_skills_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_skills_off: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_tool_groups: Vec<ToolGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_tool_groups_on: Vec<ToolGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_tool_groups_off: Vec<ToolGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_skill_suggestions: Vec<MissingSkillSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub source: String,
    #[serde(default)]
    pub category: String,
    pub path: String,
    pub enabled: bool,
    pub has_scripts: bool,
    pub has_references: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDetail {
    pub summary: SkillSummary,
    pub body: String,
    pub references: Vec<String>,
    pub scripts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLockConflict {
    pub session_id: String,
    pub session_title: String,
    pub device_label: String,
    pub provider: ProviderKind,
    pub model: String,
    pub state: String,
    pub running_for_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_remaining_secs: Option<u64>,
    pub policy: LocalLockPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningSessionInfo {
    pub session_id: String,
    pub session_title: String,
    pub run_id: String,
    pub workspace_root: String,
    pub provider: ProviderKind,
    pub model: String,
    pub assistant_mode: AssistantMode,
    pub awaiting_hitl: bool,
    pub elapsed_secs: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassifierMode {
    #[default]
    Auto,
    AlwaysPlan,
    DirectOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RouteKind {
    Direct,
    Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: ToolFunctionCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

impl ToolCall {
    pub fn function(id: impl Into<String>, name: impl Into<String>, arguments: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            call_type: "function".to_string(),
            function: ToolFunctionCall {
                name: name.into(),
                arguments: arguments.into(),
            },
            thought_signature: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Document,
    Text,
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub kind: AttachmentKind,
    pub path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactComment {
    pub id: String,
    #[serde(default)]
    pub quote: String,
    pub comment: String,
    pub created_at: String,
    #[serde(default)]
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub id: String,
    pub session_id: String,
    pub title: String,
    pub kind: String,
    pub content: String,
    pub version: usize,
    pub status: String,
    #[serde(default)]
    pub comments: Vec<ArtifactComment>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleTriggerKind {
    #[default]
    Cron,
    Once,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRecord {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub trigger_kind: ScheduleTriggerKind,
    #[serde(default)]
    pub cron_expr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at_utc: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub workspace_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub assistant_mode: AssistantMode,
    #[serde(default = "default_true")]
    pub web_enabled: bool,
    #[serde(default)]
    pub allow_writes: bool,
    #[serde(default)]
    pub reuse_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default)]
    pub last_status: String,
    #[serde(default)]
    pub last_summary: String,
    #[serde(default)]
    pub run_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRunRecord {
    pub id: String,
    pub schedule_id: String,
    pub session_id: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            attachments: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            attachments: Vec::new(),
        }
    }

    pub fn user_with_attachments(
        content: impl Into<String>,
        attachments: Vec<AttachmentRef>,
    ) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            attachments,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            attachments: Vec::new(),
        }
    }

    pub fn assistant_with_tools(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            name: None,
            attachments: Vec::new(),
        }
    }

    pub fn tool(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
            attachments: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtaskStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subtask {
    pub id: usize,
    pub title: String,
    pub scope: String,
    #[serde(default)]
    pub depends_on: Vec<usize>,
    #[serde(default)]
    pub status: SubtaskStatus,
}

/// Visual before/after diff preview attached to write_file / edit_file_lines HITL approvals (F4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPreview {
    pub path: String,
    pub is_new_file: bool,
    pub start_line: usize,
    pub context_before: Vec<String>,
    pub removed_lines: Vec<String>,
    pub added_lines: Vec<String>,
    pub context_after: Vec<String>,
    pub truncated: bool,
}

/// Live streaming & context utilization telemetry (F5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageMetrics {
    pub estimated_input_tokens: usize,
    pub context_window: usize,
    pub output_tokens_est: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tok_per_sec: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: String,
    pub cite_id: String,
    pub session_id: String,
    pub project_path: String,
    pub timestamp: String,
    pub category: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentBusMessage {
    pub sender: String,
    pub recipient: String,
    pub message_type: String,
    pub summary: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub message: String,
    pub models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normalized_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderChunk {
    Token {
        content: String,
    },
    Thinking {
        content: String,
    },
    ToolCall {
        tool_call: ToolCall,
    },
    Status {
        message: String,
    },
    Done {
        content: String,
        thinking: String,
        tool_calls: Vec<ToolCall>,
        finish_reason: Option<String>,
        ttft_ms: Option<u64>,
        tok_per_sec: Option<f64>,
        output_tokens_est: usize,
    },
    Error {
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitlResponse {
    #[serde(default = "default_true")]
    pub approved: bool,
    #[serde(default)]
    pub feedback: Option<String>,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub edited_subtasks: Option<Vec<Subtask>>,
}

fn default_true() -> bool {
    true
}

impl HitlResponse {
    pub fn approve() -> Self {
        Self {
            approved: true,
            feedback: None,
            answer: None,
            edited_subtasks: None,
        }
    }

    pub fn reject(feedback: Option<String>) -> Self {
        Self {
            approved: false,
            feedback,
            answer: None,
            edited_subtasks: None,
        }
    }

    pub fn answer(answer: impl Into<String>) -> Self {
        Self {
            approved: true,
            feedback: None,
            answer: Some(answer.into()),
            edited_subtasks: None,
        }
    }

    pub fn cancelled() -> Self {
        Self {
            approved: false,
            feedback: Some("Execution cancelled by user.".to_string()),
            answer: None,
            edited_subtasks: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScratchpadSnapshot {
    pub goal: String,
    pub rolling_summary: String,
    pub continuity_ledger: String,
    pub pinned_facts: Vec<String>,
    pub plan: Vec<Subtask>,
    pub files: Vec<String>,
    pub discoveries: Vec<String>,
    pub notes: Vec<String>,
    pub evidence: Vec<String>,
    pub user_prompts: Vec<String>,
}

/// Structured event stream emitted by AgentEngine and consumed by CLI and SwiftUI (via daemon SSE).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    RunStart {
        run_id: String,
        session_id: String,
        prompt: String,
        project_root: String,
        timestamp: String,
    },
    MemoryRecalled {
        items: Vec<MemoryItem>,
    },
    RouteSelected {
        route: RouteKind,
        reason: String,
    },
    Status {
        message: String,
    },
    UsageMetrics {
        metrics: UsageMetrics,
    },
    PlannerStart,
    PlanCreated {
        complexity: String,
        reasoning: String,
        subtasks: Vec<Subtask>,
    },
    PlanApprovalRequired {
        action_id: String,
        complexity: String,
        reasoning: String,
        subtasks: Vec<Subtask>,
    },
    PlanUpdated {
        reason: String,
        subtasks: Vec<Subtask>,
    },
    SubtaskStart {
        subtask: Subtask,
    },
    SubtaskStatusChanged {
        subtask_id: usize,
        status: SubtaskStatus,
    },
    TurnStart {
        round: usize,
    },
    Thinking {
        content: String,
    },
    Token {
        content: String,
    },
    ToolApprovalRequired {
        action_id: String,
        name: String,
        args: serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        diff_preview: Option<DiffPreview>,
    },
    ToolExecuting {
        name: String,
        args: serde_json::Value,
    },
    ToolResult {
        name: String,
        ok: bool,
        result: serde_json::Value,
    },
    AskUser {
        action_id: String,
        question: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
        #[serde(default)]
        multi_select: bool,
    },
    ArtifactUpdated {
        artifact: ArtifactRecord,
    },
    UserSteered {
        message: String,
        timestamp: String,
    },
    UserNotification {
        title: String,
        message: String,
    },
    AgentMessage {
        message: AgentBusMessage,
    },
    SubtaskEvaluated {
        subtask_id: usize,
        attempt: usize,
        satisfied: bool,
        reason: String,
        next_action: String,
        needs_replan: bool,
    },
    ScratchpadUpdated {
        scratchpad: ScratchpadSnapshot,
    },
    ContextCompacted {
        rolling_summary_chars: usize,
        masked_observations: usize,
    },
    SkillLoaded {
        name: String,
        source: String,
    },
    CapabilitiesRouted {
        phase: String,
        active_skills: Vec<String>,
        injected_skills: Vec<String>,
        active_tool_groups: Vec<ToolGroup>,
        reasoning: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missing_suggestions: Vec<MissingSkillSuggestion>,
    },
    Interrupted {
        message: String,
    },
    Error {
        error: String,
    },
    Complete {
        run_id: String,
        session_id: String,
        scratchpad: ScratchpadSnapshot,
        agent_messages: Vec<AgentBusMessage>,
        timestamp: String,
    },
}

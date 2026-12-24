export type ProviderKind =
  | 'magnitude'
  | 'openrouter'
  | 'openai_compatible'
  | 'ollama'
  | 'gemini';

export type ContextMode = 'low' | 'normal' | 'high';
export type SafetyMode = 'safe' | 'auto' | 'strict';
export type ClassifierMode = 'auto' | 'always_plan' | 'direct_only';
export type AssistantMode = 'light' | 'deep';
export type WebSearchBackend = 'duck_duck_go' | 'searxng' | 'gemini_grounding';
export type LocalLockPolicy = 'active_run_with_grace' | 'strict_tab_lock';
export type SubtaskStatus = 'pending' | 'running' | 'done' | 'failed';
export type Role = 'system' | 'user' | 'assistant' | 'tool';
export type ToolGroup =
  | 'file_management'
  | 'background_processes'
  | 'api_and_diff'
  | 'documents_and_os';
export type SkillActivationState =
  | 'builtin'
  | 'router_injected'
  | 'router_ready'
  | 'pinned_on'
  | 'pinned_off'
  | 'off';

export interface MissingSkillSuggestion {
  suggested_name: string;
  reason: string;
  search_query: string;
  dismissed: boolean;
}

export interface ToolGroupView {
  id: ToolGroup;
  label: string;
  description: string;
  state: 'router_on' | 'pinned_on' | 'pinned_off' | 'off';
}

export interface CuratedSkillPack {
  id: string;
  label: string;
  source: string;
  description: string;
}

export const PROVIDER_META: Record<
  ProviderKind,
  {
    label: string;
    short: string;
    editableUrl: boolean;
    urlPlaceholder: string;
    needsKey?: boolean;
    isLocal: boolean;
  }
> = {
  magnitude: {
    label: 'Magnitude',
    short: 'Magnitude',
    editableUrl: true,
    urlPlaceholder: 'http://127.0.0.1:10100/inference/v1',
    isLocal: true,
  },
  openai_compatible: {
    label: 'LM Studio / OpenAI-Compat',
    short: 'LM Studio',
    editableUrl: true,
    urlPlaceholder: 'http://127.0.0.1:1234/v1',
    isLocal: true,
  },
  ollama: {
    label: 'Local Ollama',
    short: 'Ollama',
    editableUrl: true,
    urlPlaceholder: 'http://127.0.0.1:11434',
    isLocal: true,
  },
  openrouter: {
    label: 'OpenRouter',
    short: 'OpenRouter',
    editableUrl: true,
    urlPlaceholder: 'https://openrouter.ai/api/v1',
    needsKey: true,
    isLocal: false,
  },
  gemini: {
    label: 'Google Gemini',
    short: 'Gemini',
    editableUrl: false,
    urlPlaceholder: 'https://generativelanguage.googleapis.com/v1beta',
    needsKey: true,
    isLocal: false,
  },
};

export interface ProviderSettings {
  url: string;
  api_key: string;
  model: string;
  recent_models: string[];
  context_window: number | null;
  site_url?: string | null;
  app_name?: string | null;
}

export interface WebConfig {
  enabled: boolean;
  backend: WebSearchBackend;
  searxng_url: string;
  gemini_grounding_model: string;
  max_results: number;
  fetch_timeout_secs: number;
  max_fetch_chars: number;
}

export interface SkillsConfig {
  enabled: boolean;
  max_catalog_entries: number;
  disabled_skills: string[];
  router_enabled?: boolean;
  max_injected_skills?: number;
  max_injected_chars?: number;
  light_mode_builtin_only?: boolean;
}

export interface AppConfig {
  active_provider: ProviderKind;
  assistant_mode: AssistantMode;
  context_mode: ContextMode;
  safety_mode: SafetyMode;
  workspace: {
    roots: string[];
    output_dir: string;
    data_dir: string;
    log_dir: string;
    command_timeout_secs: number;
    max_file_bytes: number | null;
    max_command_output_chars: number | null;
    blocked_commands: string[];
    confirm_commands: string[];
  };
  timeouts: {
    connect_secs: number;
    read_secs: number;
    overload_max_retries: number;
    overload_retry_delay_secs: number;
  };
  agents: {
    enable_thinking: boolean;
    send_thinking_control: boolean;
    classifier_mode: ClassifierMode;
    planner_enabled: boolean;
    planner_discovery_tools: boolean | null;
    max_subtasks: number;
    plan_approval: boolean | null;
    critic_enabled: boolean;
    light_critic_max_retries: number;
    max_subtask_retries: number;
    critic_temperature: number;
    max_turns_direct: number;
    max_turns_subtask: number;
    auto_summarize_turns: boolean;
    max_output_tokens_override: number | null;
    observation_offload_bytes: number;
    ollama_embeddings: boolean;
    debug_level: number;
    helper_provider?: ProviderKind | null;
    helper_model?: string | null;
    create_edit_backups?: boolean;
  };
  web: WebConfig;
  skills: SkillsConfig;
  voice?: VoiceConfig;
  providers: Record<ProviderKind, ProviderSettings>;
  server: {
    bind_host: string;
    port: number;
    access_token: string;
    auto_auth_localhost: boolean;
    local_lock_policy: LocalLockPolicy;
    local_lock_grace_secs: number;
  };
}

export interface SessionOverrides {
  workspace_root?: string | null;
  provider?: ProviderKind | null;
  model?: string | null;
  assistant_mode?: AssistantMode | null;
  context_mode?: ContextMode | null;
  critic_enabled?: boolean | null;
  web_enabled?: boolean | null;
  skill_router_enabled?: boolean | null;
  active_skills?: string[] | null;
  injected_skills?: string[];
  pinned_skills_on?: string[];
  pinned_skills_off?: string[];
  active_tool_groups?: ToolGroup[];
  pinned_tool_groups_on?: ToolGroup[];
  pinned_tool_groups_off?: ToolGroup[];
  missing_skill_suggestions?: MissingSkillSuggestion[];
}

export interface SkillSummary {
  name: string;
  description: string;
  source: string;
  category?: string;
  path: string;
  enabled: boolean;
  has_scripts: boolean;
  has_references: boolean;
  activation_state?: SkillActivationState;
}

export interface SkillsListPayload {
  ok: boolean;
  session_id?: string;
  assistant_mode?: AssistantMode;
  enabled: boolean;
  router_enabled?: boolean;
  light_mode_builtin_only?: boolean;
  skills_dir: string;
  skills: SkillSummary[];
  tool_groups?: ToolGroupView[];
  missing_skill_suggestions?: MissingSkillSuggestion[];
  curated_packs?: CuratedSkillPack[];
}

export interface SkillDetail {
  summary: SkillSummary;
  body: string;
  references: string[];
  scripts: string[];
}

export interface LocalLockConflict {
  session_id: string;
  session_title: string;
  device_label: string;
  provider: ProviderKind;
  model: string;
  state: 'running' | 'grace_period' | 'tab_locked';
  running_for_secs: number;
  grace_remaining_secs?: number | null;
  policy: LocalLockPolicy;
}

export interface RunningSessionInfo {
  session_id: string;
  session_title: string;
  run_id: string;
  workspace_root: string;
  provider: ProviderKind;
  model: string;
  assistant_mode: AssistantMode;
  awaiting_hitl: boolean;
  elapsed_secs: number;
}

export interface ConnectedDeviceView {
  client_id: string;
  peer_ip: string;
  device_label: string;
  session_id: string;
  session_title: string;
  session_status: string;
  holds_local_lock: boolean;
  last_seen_secs_ago: number;
}

export interface PresenceSnapshot {
  devices: ConnectedDeviceView[];
  running_sessions: RunningSessionInfo[];
  local_lock: LocalLockConflict | null;
  local_lock_policy: LocalLockPolicy;
  local_lock_grace_secs: number;
}

export type AttachmentKind = 'image' | 'document' | 'text' | 'binary';

export interface AttachmentRef {
  id: string;
  filename: string;
  mime_type: string;
  kind: AttachmentKind;
  path: string;
  size_bytes: number;
}

export interface ArtifactComment {
  id: string;
  quote: string;
  comment: string;
  created_at: string;
  resolved?: boolean;
}

export interface ArtifactRecord {
  id: string;
  session_id: string;
  title: string;
  kind: string;
  content: string;
  version: number;
  status: string;
  comments: ArtifactComment[];
  created_at: string;
  updated_at: string;
}

export interface ScheduleRecord {
  id: string;
  name: string;
  prompt: string;
  trigger_kind: 'cron' | 'once';
  cron_expr: string;
  run_at_utc?: string | null;
  enabled: boolean;
  workspace_root: string;
  provider?: ProviderKind | null;
  model?: string | null;
  assistant_mode: AssistantMode;
  web_enabled: boolean;
  allow_writes: boolean;
  reuse_session: boolean;
  session_id?: string | null;
  last_run_at?: string | null;
  next_run_at?: string | null;
  last_status: string;
  last_summary: string;
  run_count: number;
  created_at: string;
  updated_at: string;
}

export interface ScheduleRunRecord {
  id: string;
  schedule_id: string;
  session_id: string;
  started_at: string;
  finished_at?: string | null;
  status: string;
  summary: string;
}

export interface VoiceConfig {
  enabled: boolean;
  worker_url: string;
  stt_backend: string;
  tts_backend: string;
  tts_voice: string;
  tts_speed: number;
  hands_free_silence_ms: number;
  auto_speak: boolean;
}

export interface VoiceStatus {
  enabled: boolean;
  worker_url: string;
  worker_online: boolean;
  stt_backend: string;
  tts_backend: string;
  tts_voice: string;
  tts_speed: number;
  available_voices: string[];
  detail: string;
}

export interface Subtask {
  id: number;
  title: string;
  scope: string;
  depends_on: number[];
  status: SubtaskStatus;
}

export interface DiffPreview {
  path: string;
  is_new_file: boolean;
  start_line: number;
  context_before: string[];
  removed_lines: string[];
  added_lines: string[];
  context_after: string[];
  truncated: boolean;
}

export interface UsageMetrics {
  estimated_input_tokens: number;
  context_window: number;
  output_tokens_est: number;
  ttft_ms?: number;
  tok_per_sec?: number;
}

export interface MemoryItem {
  id: string;
  cite_id: string;
  session_id: string;
  project_path: string;
  timestamp: string;
  category: string;
  content: string;
  score?: number;
  metadata?: Record<string, unknown>;
}

export interface AgentBusMessage {
  sender: string;
  recipient: string;
  message_type: string;
  summary: string;
  payload?: unknown;
  timestamp: string;
}

export interface ScratchpadSnapshot {
  goal: string;
  rolling_summary: string;
  continuity_ledger: string;
  pinned_facts: string[];
  plan: Subtask[];
  files: string[];
  discoveries: string[];
  notes: string[];
  evidence: string[];
  user_prompts: string[];
}

export interface ChatMessage {
  role: Role;
  content: string;
  tool_calls?: Array<{
    id: string;
    type: string;
    function: { name: string; arguments: string };
  }>;
  tool_call_id?: string;
  name?: string;
}

export interface SessionSummary {
  id: string;
  title: string;
  workspace_root: string;
  created_at: string;
  updated_at: string;
  message_count: number;
}

export interface SessionRecord {
  summary: SessionSummary;
  history: ChatMessage[];
  timeline_events: unknown[];
}

export interface TreeNode {
  name: string;
  path: string;
  relative_path: string;
  is_dir: boolean;
  size_bytes?: number;
  children?: TreeNode[];
}

export interface FilePreviewResponse {
  ok: boolean;
  path?: string;
  content?: string;
  truncated?: boolean;
  total_bytes?: number;
  returned_bytes?: number;
  size_bytes?: number;
  modified?: string;
  total_lines?: number | null;
  suffix?: string;
  is_dir?: boolean;
  error?: string;
}

export interface BrowseResponse {
  ok: boolean;
  path: string;
  parent: string | null;
  directories: Array<{ name: string; path: string }>;
  shortcuts: Array<{ label: string; path: string }>;
  error?: string;
}

export interface AuthStatus {
  authenticated: boolean;
  localhost: boolean;
  auto_auth_localhost: boolean;
  hostname: string;
  version: string;
}

export interface ServerInfo {
  hostname: string;
  os: string;
  port: number;
  bind_host: string;
  serve_mode: boolean;
  web_ui_ready: boolean;
  local_url: string;
  tailscale_ip: string | null;
  tailscale_dns: string | null;
  tailscale_url: string | null;
  tailscale_dns_url: string | null;
  pair_url: string;
  access_token: string;
  auto_auth_localhost: boolean;
  version: string;
}

export interface ConnectionTestResult {
  ok: boolean;
  message: string;
  models: string[];
  normalized_url?: string;
}

export interface DaemonStateResponse {
  config: AppConfig;
  config_path: string;
  active_session_id: string;
  active_history: ChatMessage[];
  active_timeline_events?: unknown[];
  is_running: boolean;
  workspace_root: string;
  active_model: string;
  context_window: number;
  saved_models: Record<ProviderKind, string[]>;
  scratchpad: ScratchpadSnapshot;
  session_overrides: SessionOverrides;
  effective_provider: ProviderKind;
  effective_assistant_mode: AssistantMode;
  effective_context_mode: ContextMode;
  effective_critic_enabled: boolean;
  effective_web_enabled: boolean;
  local_lock: LocalLockConflict | null;
  connected_devices_count: number;
  enabled_skills_count: number;
  sessions: SessionSummary[];
  version: string;
}

export interface HitlResponse {
  approved: boolean;
  feedback?: string | null;
  answer?: string | null;
  edited_subtasks?: Subtask[] | null;
}

export type AgentEvent =
  | {
      type: 'run_start';
      run_id: string;
      session_id: string;
      prompt: string;
      project_root: string;
      timestamp: string;
    }
  | { type: 'memory_recalled'; items: MemoryItem[] }
  | { type: 'route_selected'; route: 'DIRECT' | 'PLAN'; reason: string }
  | { type: 'status'; message: string }
  | { type: 'usage_metrics'; metrics: UsageMetrics }
  | { type: 'planner_start' }
  | { type: 'plan_created'; complexity: string; reasoning: string; subtasks: Subtask[] }
  | {
      type: 'plan_approval_required';
      action_id: string;
      complexity: string;
      reasoning: string;
      subtasks: Subtask[];
    }
  | { type: 'plan_updated'; reason: string; subtasks: Subtask[] }
  | { type: 'subtask_start'; subtask: Subtask }
  | { type: 'subtask_status_changed'; subtask_id: number; status: SubtaskStatus }
  | { type: 'turn_start'; round: number }
  | { type: 'thinking'; content: string }
  | { type: 'token'; content: string }
  | {
      type: 'tool_approval_required';
      action_id: string;
      name: string;
      args: Record<string, unknown>;
      diff_preview?: DiffPreview | null;
    }
  | { type: 'tool_executing'; name: string; args: Record<string, unknown> }
  | { type: 'tool_result'; name: string; ok: boolean; result: Record<string, unknown> }
  | {
      type: 'ask_user';
      action_id: string;
      question: string;
      options?: string[];
      multi_select?: boolean;
    }
  | { type: 'artifact_updated'; artifact: ArtifactRecord }
  | { type: 'user_steered'; message: string; timestamp: string }
  | { type: 'user_notification'; title: string; message: string }
  | { type: 'agent_message'; message: AgentBusMessage }
  | {
      type: 'subtask_evaluated';
      subtask_id: number;
      attempt: number;
      satisfied: boolean;
      reason: string;
      next_action: string;
      needs_replan: boolean;
    }
  | { type: 'scratchpad_updated'; scratchpad: ScratchpadSnapshot }
  | { type: 'context_compacted'; rolling_summary_chars: number; masked_observations: number }
  | { type: 'skill_loaded'; name: string; source: string }
  | {
      type: 'capabilities_routed';
      phase: string;
      active_skills: string[];
      injected_skills: string[];
      active_tool_groups: ToolGroup[];
      reasoning: string;
      missing_suggestions?: MissingSkillSuggestion[];
    }
  | { type: 'interrupted'; message: string }
  | { type: 'error'; error: string }
  | {
      type: 'complete';
      run_id: string;
      session_id: string;
      scratchpad: ScratchpadSnapshot;
      agent_messages: AgentBusMessage[];
      timestamp: string;
    };

export type TimelineItem =
  | {
      id: string;
      kind: 'user';
      content: string;
      timestamp?: string;
      attachments?: AttachmentRef[];
    }
  | { id: string; kind: 'assistant'; content: string; streaming: boolean }
  | { id: string; kind: 'thinking'; content: string; streaming: boolean }
  | { id: string; kind: 'memory'; items: MemoryItem[] }
  | { id: string; kind: 'route'; route: 'DIRECT' | 'PLAN'; reason: string }
  | {
      id: string;
      kind: 'plan';
      complexity: string;
      reasoning: string;
      subtasks: Subtask[];
      isReplan?: boolean;
    }
  | {
      id: string;
      kind: 'plan_approval';
      actionId: string;
      complexity: string;
      reasoning: string;
      subtasks: Subtask[];
      status: 'pending' | 'approved' | 'rejected';
      feedback?: string;
    }
  | { id: string; kind: 'subtask'; subtask: Subtask }
  | {
      id: string;
      kind: 'tool_approval';
      actionId: string;
      name: string;
      args: Record<string, unknown>;
      diffPreview?: DiffPreview | null;
      status: 'pending' | 'approved' | 'rejected';
      feedback?: string;
    }
  | {
      id: string;
      kind: 'tool';
      name: string;
      args: Record<string, unknown>;
      status: 'running' | 'ok' | 'error';
      result?: Record<string, unknown>;
    }
  | {
      id: string;
      kind: 'ask_user';
      actionId: string;
      question: string;
      options?: string[];
      multiSelect?: boolean;
      status: 'pending' | 'answered';
      answer?: string;
    }
  | {
      id: string;
      kind: 'artifact';
      artifact: ArtifactRecord;
    }
  | {
      id: string;
      kind: 'user_steered';
      message: string;
      timestamp?: string;
    }
  | {
      id: string;
      kind: 'critic';
      subtaskId: number;
      attempt: number;
      satisfied: boolean;
      reason: string;
      nextAction: string;
      needsReplan: boolean;
    }
  | { id: string; kind: 'notification'; title: string; message: string }
  | {
      id: string;
      kind: 'context_compacted';
      rollingSummaryChars: number;
      maskedObservations: number;
    }
  | { id: string; kind: 'skill_loaded'; name: string; source: string }
  | {
      id: string;
      kind: 'capabilities_routed';
      phase: string;
      activeSkills: string[];
      injectedSkills: string[];
      activeToolGroups: ToolGroup[];
      reasoning: string;
      missingSuggestions: MissingSkillSuggestion[];
    }
  | { id: string; kind: 'banner'; level: 'info' | 'warning' | 'error'; message: string };

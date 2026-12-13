export type ProviderKind =
  | 'magnitude'
  | 'openrouter'
  | 'openai_compatible'
  | 'ollama'
  | 'gemini';

export type ContextMode = 'low' | 'normal' | 'high';
export type SafetyMode = 'safe' | 'auto' | 'strict';
export type ClassifierMode = 'auto' | 'always_plan' | 'direct_only';
export type SubtaskStatus = 'pending' | 'running' | 'done' | 'failed';
export type Role = 'system' | 'user' | 'assistant' | 'tool';

export const PROVIDER_META: Record<
  ProviderKind,
  { label: string; short: string; editableUrl: boolean; urlPlaceholder: string; needsKey?: boolean }
> = {
  magnitude: {
    label: 'Magnitude',
    short: 'Magnitude',
    editableUrl: true,
    urlPlaceholder: 'http://127.0.0.1:10100/inference/v1',
  },
  openai_compatible: {
    label: 'LM Studio / OpenAI-Compat',
    short: 'LM Studio',
    editableUrl: true,
    urlPlaceholder: 'http://127.0.0.1:1234/v1',
  },
  ollama: {
    label: 'Local Ollama',
    short: 'Ollama',
    editableUrl: true,
    urlPlaceholder: 'http://127.0.0.1:11434',
  },
  openrouter: {
    label: 'OpenRouter',
    short: 'OpenRouter',
    editableUrl: true,
    urlPlaceholder: 'https://openrouter.ai/api/v1',
    needsKey: true,
  },
  gemini: {
    label: 'Google Gemini',
    short: 'Gemini',
    editableUrl: false,
    urlPlaceholder: 'https://generativelanguage.googleapis.com/v1beta',
    needsKey: true,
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

export interface AppConfig {
  active_provider: ProviderKind;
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
    max_subtask_retries: number;
    critic_temperature: number;
    max_turns_direct: number;
    max_turns_subtask: number;
    ollama_embeddings: boolean;
    debug_level: number;
  };
  providers: Record<ProviderKind, ProviderSettings>;
  server: {
    bind_host: string;
    port: number;
    access_token: string;
    auto_auth_localhost: boolean;
  };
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
  is_running: boolean;
  workspace_root: string;
  active_model: string;
  context_window: number;
  saved_models: Record<ProviderKind, string[]>;
  scratchpad: ScratchpadSnapshot;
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
  | { type: 'ask_user'; action_id: string; question: string }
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
  | { id: string; kind: 'user'; content: string; timestamp?: string }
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
      status: 'pending' | 'answered';
      answer?: string;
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
  | { id: string; kind: 'banner'; level: 'info' | 'warning' | 'error'; message: string };

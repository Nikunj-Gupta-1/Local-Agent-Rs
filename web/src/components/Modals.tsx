import { useEffect, useMemo, useRef, useState } from 'react';
import QRCode from 'qrcode';
import hljs from 'highlight.js/lib/common';
import powershell from 'highlight.js/lib/languages/powershell';
hljs.registerLanguage('powershell', powershell);
hljs.registerLanguage('ps1', powershell);
import {
  X,
  Check,
  Copy,
  RefreshCw,
  Trash2,
  Search,
  Folder,
  ArrowUp,
  Eye,
  EyeOff,
  Loader2,
  Wifi,
  Smartphone,
  Laptop,
  KeyRound,
  AtSign,
  Database,
  PlugZap,
  Sliders,
  Globe,
} from 'lucide-react';
import { api } from '../api';
import {
  PROVIDER_META,
  type AppConfig,
  type AssistantMode,
  type BrowseResponse,
  type ConnectionTestResult,
  type DaemonStateResponse,
  type FilePreviewResponse,
  type LocalLockPolicy,
  type MemoryItem,
  type ProviderKind,
  type ServerInfo,
  type WebSearchBackend,
} from '../types';

function copyText(text: string): Promise<void> {
  if (navigator.clipboard?.writeText) {
    return navigator.clipboard.writeText(text).catch(() => fallbackCopy(text));
  }
  fallbackCopy(text);
  return Promise.resolve();
}

function fallbackCopy(text: string) {
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  document.execCommand('copy');
  document.body.removeChild(ta);
}

function ModalShell({
  title,
  subtitle,
  icon,
  onClose,
  wide = false,
  children,
}: {
  title: string;
  subtitle?: string;
  icon: React.ReactNode;
  onClose: () => void;
  wide?: boolean;
  children: React.ReactNode;
}) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  return (
    <div
      className="fixed inset-0 z-50 flex items-end sm:items-center justify-center bg-slate-950/75 backdrop-blur-xs p-0 sm:p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className={`w-full ${
          wide ? 'sm:max-w-4xl' : 'sm:max-w-2xl'
        } max-h-[92dvh] sm:max-h-[88dvh] flex flex-col rounded-t-2xl sm:rounded-2xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-slate-900 text-slate-900 dark:text-slate-100 shadow-2xl overflow-hidden`}
      >
        <div className="px-4 sm:px-5 py-3.5 border-b border-slate-200 dark:border-slate-800 flex items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="h-8 w-8 rounded-lg bg-indigo-500/15 text-indigo-500 dark:text-indigo-400 flex items-center justify-center shrink-0">
              {icon}
            </div>
            <div className="min-w-0">
              <h2 className="text-sm font-semibold truncate">{title}</h2>
              {subtitle && <p className="text-[11px] text-slate-500 truncate">{subtitle}</p>}
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="min-h-9 min-w-9 rounded-lg hover:bg-slate-100 dark:hover:bg-slate-800 flex items-center justify-center text-slate-400 hover:text-slate-800 dark:hover:text-white cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
        <div className="flex-1 overflow-y-auto p-4 sm:p-5 safe-pb">{children}</div>
      </div>
    </div>
  );
}

/* ============================================================================
 * 1. 5-Provider Settings Modal
 * ========================================================================== */
const ALL_PROVIDERS: ProviderKind[] = [
  'magnitude',
  'openai_compatible',
  'ollama',
  'openrouter',
  'gemini',
];

export function SettingsModal({
  state,
  onClose,
  onSaved,
}: {
  state: DaemonStateResponse;
  onClose: () => void;
  onSaved: (next: DaemonStateResponse) => void;
}) {
  const [selectedTab, setSelectedTab] = useState<ProviderKind | 'web' | 'agent'>(
    state.effective_provider ?? state.config.active_provider
  );
  const [draft, setDraft] = useState<AppConfig>(() => structuredClone(state.config));
  const [discovered, setDiscovered] = useState<Partial<Record<ProviderKind, string[]>>>({});
  const [testResult, setTestResult] = useState<Partial<Record<ProviderKind, ConnectionTestResult>>>(
    {}
  );
  const [testing, setTesting] = useState(false);
  const [webTesting, setWebTesting] = useState(false);
  const [webTestResult, setWebTestResult] = useState<{
    ok: boolean;
    message: string;
    answer?: string;
    snippets: string[];
  } | null>(null);
  const [saving, setSaving] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Raw string buffers for numeric inputs (prevents jumping/clamping mid-typing)
  const [numInputs, setNumInputs] = useState(() => ({
    command_timeout_secs: String(state.config.workspace.command_timeout_secs),
    max_subtasks: String(state.config.agents.max_subtasks),
    max_turns_direct: String(state.config.agents.max_turns_direct),
    max_turns_subtask: String(state.config.agents.max_turns_subtask),
    light_critic_max_retries: String(state.config.agents.light_critic_max_retries ?? 0),
    max_output_tokens_override:
      state.config.agents.max_output_tokens_override != null
        ? String(state.config.agents.max_output_tokens_override)
        : '',
    local_lock_grace_secs: String(state.config.server.local_lock_grace_secs ?? 120),
    web_max_results: String(state.config.web?.max_results ?? 5),
    web_fetch_timeout_secs: String(state.config.web?.fetch_timeout_secs ?? 15),
    web_max_fetch_chars: String(state.config.web?.max_fetch_chars ?? 12000),
  }));

  function updateProvider(
    kind: ProviderKind,
    patch: Partial<AppConfig['providers'][ProviderKind]>
  ) {
    setDraft((prev) => ({
      ...prev,
      providers: {
        ...prev.providers,
        [kind]: {
          ...prev.providers[kind],
          ...patch,
        },
      },
    }));
  }

  async function handleTest(kind: ProviderKind) {
    setTesting(true);
    setError(null);
    try {
      const p = draft.providers[kind];
      const res = await api.testProvider({
        provider: kind,
        url: p.url,
        api_key: p.api_key,
        model: p.model,
      });
      setTestResult((prev) => ({ ...prev, [kind]: res }));
      if (res.models.length > 0) {
        setDiscovered((prev) => ({ ...prev, [kind]: res.models }));
      }
      if (res.normalized_url) {
        updateProvider(kind, { url: res.normalized_url });
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Test failed');
    } finally {
      setTesting(false);
    }
  }

  async function handleTestWeb() {
    setWebTesting(true);
    setWebTestResult(null);
    setError(null);
    try {
      const res = await api.testWebSearch({
        backend: draft.web.backend,
        searxng_url: draft.web.searxng_url,
        gemini_grounding_model: draft.web.gemini_grounding_model,
        gemini_api_key: draft.providers.gemini.api_key || undefined,
        query: 'Rust programming language',
      });
      if (res.error) {
        setWebTestResult({ ok: false, message: res.error, snippets: [] });
      } else {
        const count = res.results?.length ?? 0;
        const ms = res.latency_ms != null ? ` (${res.latency_ms}ms)` : '';
        const snippets = (res.results ?? [])
          .slice(0, 3)
          .map((r) => `${r.title}${r.snippet ? `: ${r.snippet.slice(0, 90)}` : ''} — ${r.url}`);
        setWebTestResult({
          ok: true,
          message: `Connected via ${res.backend ?? draft.web.backend}: ${count} source(s)${ms}`,
          answer: res.answer ? res.answer.slice(0, 420) : undefined,
          snippets,
        });
      }
    } catch (err) {
      setWebTestResult({
        ok: false,
        message: err instanceof Error ? err.message : 'Web search test failed',
        snippets: [],
      });
    } finally {
      setWebTesting(false);
    }
  }

  async function handleSave() {
    setSaving(true);
    setError(null);
    try {
      const parseNum = (raw: string, label: string, min: number, max: number): number => {
        const n = Number(raw.trim());
        if (!Number.isInteger(n) || n < min || n > max) {
          throw new Error(`${label} must be an integer between ${min} and ${max}.`);
        }
        return n;
      };

      const cmdTimeout = parseNum(numInputs.command_timeout_secs, 'Command timeout', 1, 600);
      const maxSubtasks = parseNum(numInputs.max_subtasks, 'Max subtasks', 1, 30);
      const maxTurnsDirect = parseNum(numInputs.max_turns_direct, 'Max turns (Light)', 1, 50);
      const maxTurnsSubtask = parseNum(numInputs.max_turns_subtask, 'Max turns (Subtask)', 1, 50);
      const lightCriticMax = parseNum(
        numInputs.light_critic_max_retries,
        'Light Critic max retries',
        0,
        50
      );
      const graceSecs = parseNum(numInputs.local_lock_grace_secs, 'Local lock grace (secs)', 0, 3600);
      const webMaxResults = parseNum(numInputs.web_max_results, 'Web max results', 1, 12);
      const webFetchTimeout = parseNum(numInputs.web_fetch_timeout_secs, 'Web fetch timeout', 5, 60);
      const webMaxChars = parseNum(numInputs.web_max_fetch_chars, 'Web max fetch chars', 1000, 60000);

      let maxOutOverride: number | null = null;
      if (numInputs.max_output_tokens_override.trim() !== '') {
        maxOutOverride = parseNum(
          numInputs.max_output_tokens_override,
          'Max output tokens override',
          256,
          65536
        );
      }

      // Build minimal diff patch against initial state.config so concurrent edits are preserved
      const orig = state.config;
      const patch: Record<string, unknown> = {};
      if (draft.active_provider !== orig.active_provider) {
        patch.active_provider = draft.active_provider;
      }
      if (draft.assistant_mode !== orig.assistant_mode) {
        patch.assistant_mode = draft.assistant_mode;
      }
      if (draft.context_mode !== orig.context_mode) {
        patch.context_mode = draft.context_mode;
      }
      if (draft.safety_mode !== orig.safety_mode) {
        patch.safety_mode = draft.safety_mode;
      }
      if (draft.agents.enable_thinking !== orig.agents.enable_thinking) {
        patch.enable_thinking = draft.agents.enable_thinking;
      }
      if (draft.agents.send_thinking_control !== orig.agents.send_thinking_control) {
        patch.send_thinking_control = draft.agents.send_thinking_control;
      }
      if (draft.agents.critic_enabled !== orig.agents.critic_enabled) {
        patch.critic_enabled = draft.agents.critic_enabled;
      }
      if (lightCriticMax !== (orig.agents.light_critic_max_retries ?? 0)) {
        patch.light_critic_max_retries = lightCriticMax;
      }
      if (maxSubtasks !== orig.agents.max_subtasks) {
        patch.max_subtasks = maxSubtasks;
      }
      if (maxTurnsDirect !== orig.agents.max_turns_direct) {
        patch.max_turns_direct = maxTurnsDirect;
      }
      if (maxTurnsSubtask !== orig.agents.max_turns_subtask) {
        patch.max_turns_subtask = maxTurnsSubtask;
      }
      if (draft.agents.auto_summarize_turns !== orig.agents.auto_summarize_turns) {
        patch.auto_summarize_turns = draft.agents.auto_summarize_turns;
      }
      if (maxOutOverride !== (orig.agents.max_output_tokens_override ?? null)) {
        patch.max_output_tokens_override = maxOutOverride;
      }
      if (draft.agents.ollama_embeddings !== orig.agents.ollama_embeddings) {
        patch.ollama_embeddings = draft.agents.ollama_embeddings;
      }
      if ((draft.agents.helper_provider ?? null) !== (orig.agents.helper_provider ?? null)) {
        patch.helper_provider = draft.agents.helper_provider ?? null;
      }
      if ((draft.agents.helper_model ?? '') !== (orig.agents.helper_model ?? '')) {
        patch.helper_model = draft.agents.helper_model?.trim()
          ? draft.agents.helper_model.trim()
          : null;
      }
      const skillsPatch: Record<string, unknown> = {};
      if ((draft.skills.router_enabled ?? true) !== (orig.skills.router_enabled ?? true)) {
        skillsPatch.router_enabled = draft.skills.router_enabled ?? true;
      }
      if (
        (draft.skills.light_mode_builtin_only ?? true) !==
        (orig.skills.light_mode_builtin_only ?? true)
      ) {
        skillsPatch.light_mode_builtin_only = draft.skills.light_mode_builtin_only ?? true;
      }
      if (Object.keys(skillsPatch).length > 0) {
        patch.skills = skillsPatch;
      }
      if (cmdTimeout !== orig.workspace.command_timeout_secs) {
        patch.command_timeout_secs = cmdTimeout;
      }
      if (draft.server.local_lock_policy !== orig.server.local_lock_policy) {
        patch.local_lock_policy = draft.server.local_lock_policy;
      }
      if (graceSecs !== orig.server.local_lock_grace_secs) {
        patch.local_lock_grace_secs = graceSecs;
      }

      // Web search patch
      const webPatch: Record<string, unknown> = {};
      if (draft.web.enabled !== orig.web.enabled) webPatch.enabled = draft.web.enabled;
      if (draft.web.backend !== orig.web.backend) webPatch.backend = draft.web.backend;
      if (draft.web.searxng_url !== orig.web.searxng_url) webPatch.searxng_url = draft.web.searxng_url;
      if (draft.web.gemini_grounding_model !== orig.web.gemini_grounding_model) {
        webPatch.gemini_grounding_model = draft.web.gemini_grounding_model;
      }
      if (webMaxResults !== orig.web.max_results) webPatch.max_results = webMaxResults;
      if (webFetchTimeout !== orig.web.fetch_timeout_secs) webPatch.fetch_timeout_secs = webFetchTimeout;
      if (webMaxChars !== orig.web.max_fetch_chars) webPatch.max_fetch_chars = webMaxChars;
      if (Object.keys(webPatch).length > 0) {
        patch.web = webPatch;
      }

      if (draft.voice) {
        patch.voice = draft.voice;
      }

      // Only send modified providers
      const provider_updates: Record<string, unknown> = {};
      for (const kind of ALL_PROVIDERS) {
        const p = draft.providers[kind];
        const o = orig.providers[kind];
        if (
          p.url !== o.url ||
          p.api_key !== o.api_key ||
          p.model !== o.model ||
          p.context_window !== o.context_window ||
          (p.site_url ?? '') !== (o.site_url ?? '') ||
          (p.app_name ?? '') !== (o.app_name ?? '')
        ) {
          provider_updates[kind] = {
            url: p.url,
            api_key: p.api_key,
            model: p.model,
            context_window: p.context_window,
            site_url: p.site_url ?? '',
            app_name: p.app_name ?? '',
          };
        }
      }
      if (Object.keys(provider_updates).length > 0) {
        patch.provider_updates = provider_updates;
      }

      const next = await api.patchConfig(patch);
      onSaved(next);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to save settings');
    } finally {
      setSaving(false);
    }
  }

  const isProviderTab = selectedTab !== 'agent' && selectedTab !== 'web';
  const curKind: ProviderKind = isProviderTab ? selectedTab : draft.active_provider;
  const curProvider = draft.providers[curKind];
  const curModels = useMemo(() => {
    const merged = new Set<string>();
    if (curProvider.model) merged.add(curProvider.model);
    for (const m of discovered[curKind] ?? []) merged.add(m);
    for (const m of state.saved_models[curKind] ?? []) merged.add(m);
    return Array.from(merged);
  }, [curKind, curProvider.model, discovered, state.saved_models]);

  return (
    <ModalShell
      title="Providers, Web & Agent Settings"
      subtitle={`Config: ${state.config_path}`}
      icon={<Sliders className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      <div className="space-y-4">
        {/* Scrollable provider + web + agent tabs */}
        <div className="flex items-center gap-1.5 overflow-x-auto pb-1">
          {ALL_PROVIDERS.map((kind) => {
            const active = selectedTab === kind;
            const isDefault = draft.active_provider === kind;
            return (
              <button
                key={kind}
                type="button"
                onClick={() => setSelectedTab(kind)}
                className={`min-h-9 px-3 rounded-xl text-xs font-medium whitespace-nowrap flex items-center gap-1.5 border transition cursor-pointer ${
                  active
                    ? 'bg-indigo-600 text-white border-indigo-500'
                    : 'bg-slate-100 dark:bg-slate-950 border-slate-200 dark:border-slate-800 text-slate-600 dark:text-slate-300 hover:border-slate-400'
                }`}
              >
                <span>{PROVIDER_META[kind].short}</span>
                {isDefault && (
                  <span
                    className={`w-2 h-2 rounded-full ${active ? 'bg-emerald-300' : 'bg-emerald-500'}`}
                    title="Default provider"
                  />
                )}
              </button>
            );
          })}
          <button
            type="button"
            onClick={() => setSelectedTab('web')}
            className={`min-h-9 px-3 rounded-xl text-xs font-medium whitespace-nowrap flex items-center gap-1.5 border transition cursor-pointer ${
              selectedTab === 'web'
                ? 'bg-indigo-600 text-white border-indigo-500'
                : 'bg-slate-100 dark:bg-slate-950 border-slate-200 dark:border-slate-800 text-slate-600 dark:text-slate-300 hover:border-slate-400'
            }`}
          >
            <Globe className="w-3.5 h-3.5" />
            Web Search
          </button>
          <button
            type="button"
            onClick={() => setSelectedTab('agent')}
            className={`min-h-9 px-3 rounded-xl text-xs font-medium whitespace-nowrap border transition cursor-pointer ${
              selectedTab === 'agent'
                ? 'bg-indigo-600 text-white border-indigo-500'
                : 'bg-slate-100 dark:bg-slate-950 border-slate-200 dark:border-slate-800 text-slate-600 dark:text-slate-300 hover:border-slate-400'
            }`}
          >
            Agent &amp; Locks
          </button>
        </div>

        {isProviderTab ? (
          <div className="space-y-4">
            <div className="flex items-center justify-between flex-wrap gap-2">
              <div>
                <h3 className="text-sm font-semibold">{PROVIDER_META[curKind].label}</h3>
                <p className="text-xs text-slate-500">
                  Configure endpoint, model, and verify live connectivity.
                </p>
              </div>
              <div className="flex items-center gap-2">
                {draft.active_provider !== curKind ? (
                  <button
                    type="button"
                    onClick={() => setDraft((p) => ({ ...p, active_provider: curKind }))}
                    className="min-h-9 px-3 rounded-xl border border-indigo-500/40 bg-indigo-500/10 text-indigo-600 dark:text-indigo-300 text-xs font-medium cursor-pointer"
                  >
                    Set as Active Provider
                  </button>
                ) : (
                  <span className="px-2.5 py-1 rounded-full bg-emerald-500/15 text-emerald-500 text-xs font-medium">
                    Active Provider
                  </span>
                )}
                <button
                  type="button"
                  disabled={testing}
                  onClick={() => handleTest(curKind)}
                  className="min-h-9 px-3 rounded-xl bg-slate-800 hover:bg-slate-700 text-white text-xs font-medium flex items-center gap-1.5 cursor-pointer disabled:opacity-60"
                >
                  {testing ? (
                    <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  ) : (
                    <PlugZap className="w-3.5 h-3.5 text-sky-400" />
                  )}
                  Test &amp; Fetch Models
                </button>
              </div>
            </div>

            {testResult[curKind] && (
              <div
                className={`rounded-xl border px-3.5 py-2.5 text-xs ${
                  testResult[curKind]?.ok
                    ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-600 dark:text-emerald-300'
                    : 'border-rose-500/35 bg-rose-500/10 text-rose-600 dark:text-rose-300'
                }`}
              >
                {testResult[curKind]?.message}
                {testResult[curKind]?.models.length
                  ? ` — discovered ${testResult[curKind]?.models.length} model(s).`
                  : ''}
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
              <div className="sm:col-span-2">
                <label className="block text-xs font-medium text-slate-500 mb-1">
                  Endpoint URL
                </label>
                <input
                  value={curProvider.url}
                  disabled={!PROVIDER_META[curKind].editableUrl}
                  onChange={(e) => updateProvider(curKind, { url: e.target.value })}
                  placeholder={PROVIDER_META[curKind].urlPlaceholder}
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs font-mono disabled:opacity-60"
                />
              </div>

              <div className="sm:col-span-2">
                <label className="block text-xs font-medium text-slate-500 mb-1">
                  Model Identifier
                </label>
                <div className="flex flex-col sm:flex-row gap-2">
                  <input
                    value={curProvider.model}
                    onChange={(e) => updateProvider(curKind, { model: e.target.value })}
                    placeholder="Enter or pick a model..."
                    className="flex-1 px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs font-mono"
                  />
                  {curModels.length > 0 && (
                    <select
                      value={curProvider.model}
                      onChange={(e) => updateProvider(curKind, { model: e.target.value })}
                      className="sm:max-w-xs px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
                    >
                      {curModels.map((m) => (
                        <option key={m} value={m}>
                          {m}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
              </div>

              <div>
                <label className="block text-xs font-medium text-slate-500 mb-1">
                  API Key (optional for local providers)
                </label>
                <div className="relative">
                  <input
                    type={showKey ? 'text' : 'password'}
                    value={curProvider.api_key}
                    onChange={(e) => updateProvider(curKind, { api_key: e.target.value })}
                    placeholder="Leave blank to use env var"
                    className="w-full pl-3 pr-10 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs font-mono"
                  />
                  <button
                    type="button"
                    onClick={() => setShowKey((s) => !s)}
                    className="absolute right-2.5 top-1/2 -translate-y-1/2 text-slate-400 hover:text-slate-200 cursor-pointer"
                  >
                    {showKey ? <EyeOff className="w-4 h-4" /> : <Eye className="w-4 h-4" />}
                  </button>
                </div>
              </div>

              <div>
                <label className="block text-xs font-medium text-slate-500 mb-1">
                  Context Window Override (tokens)
                </label>
                <input
                  type="number"
                  min={4096}
                  step={4096}
                  value={curProvider.context_window ?? ''}
                  onChange={(e) => {
                    const n = parseInt(e.target.value, 10);
                    updateProvider(curKind, { context_window: Number.isFinite(n) && n > 0 ? n : null });
                  }}
                  placeholder="Auto (from Context Mode)"
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs font-mono"
                />
              </div>

              {curKind === 'openrouter' && (
                <>
                  <div>
                    <label className="block text-xs font-medium text-slate-500 mb-1">
                      OpenRouter Site URL
                    </label>
                    <input
                      value={curProvider.site_url ?? ''}
                      onChange={(e) => updateProvider(curKind, { site_url: e.target.value })}
                      className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
                    />
                  </div>
                  <div>
                    <label className="block text-xs font-medium text-slate-500 mb-1">
                      OpenRouter App Name
                    </label>
                    <input
                      value={curProvider.app_name ?? ''}
                      onChange={(e) => updateProvider(curKind, { app_name: e.target.value })}
                      className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
                    />
                  </div>
                </>
              )}
            </div>
          </div>
        ) : selectedTab === 'web' ? (
          <div className="space-y-4 text-xs">
            <div className="flex items-center justify-between flex-wrap gap-2">
              <div>
                <h3 className="text-sm font-semibold">Two-Stage Internet Search</h3>
                <p className="text-slate-500">
                  Lightweight search snippets + local Rust HTML-to-Markdown `fetch_url`. Zero extra accounts.
                </p>
              </div>
              <button
                type="button"
                disabled={webTesting}
                onClick={handleTestWeb}
                className="min-h-9 px-3 rounded-xl bg-slate-800 hover:bg-slate-700 text-white font-medium flex items-center gap-1.5 cursor-pointer disabled:opacity-60"
              >
                {webTesting ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <Globe className="w-3.5 h-3.5 text-sky-400" />
                )}
                Test Web Search
              </button>
            </div>

            {webTestResult && (
              <div
                className={`rounded-xl border px-3.5 py-2.5 space-y-1 ${
                  webTestResult.ok
                    ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-600 dark:text-emerald-300'
                    : 'border-rose-500/35 bg-rose-500/10 text-rose-600 dark:text-rose-300'
                }`}
              >
                <div className="font-medium">{webTestResult.message}</div>
                {webTestResult.answer && (
                  <div className="text-[11px] opacity-90 whitespace-pre-wrap border-t border-emerald-500/20 pt-1.5 mt-1">
                    {webTestResult.answer}
                    {webTestResult.answer.length >= 420 ? '…' : ''}
                  </div>
                )}
                {webTestResult.snippets.map((s, idx) => (
                  <div key={idx} className="text-[11px] font-mono truncate opacity-90">
                    • {s}
                  </div>
                ))}
              </div>
            )}

            <label className="flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.web.enabled}
                onChange={(e) =>
                  setDraft((p) => ({ ...p, web: { ...p.web, enabled: e.target.checked } }))
                }
                className="rounded"
              />
              <span>Enable Internet Search (`web_search` + `fetch_url`) by default</span>
            </label>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
              <div className="sm:col-span-2">
                <label className="block font-medium text-slate-500 mb-1">Search Backend</label>
                <select
                  value={draft.web.backend}
                  onChange={(e) =>
                    setDraft((p) => ({
                      ...p,
                      web: { ...p.web, backend: e.target.value as WebSearchBackend },
                    }))
                  }
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
                >
                  <option value="duck_duck_go">DuckDuckGo (100% Free, Zero Setup)</option>
                  <option value="searxng">SearXNG / RustXNG (Self-Hosted Local Metasearch)</option>
                  <option value="gemini_grounding">
                    Gemini Google Search Grounding (Reuses your Gemini API Key)
                  </option>
                </select>
              </div>

              {draft.web.backend === 'searxng' && (
                <div className="sm:col-span-2 space-y-1">
                  <label className="block font-medium text-slate-500">
                    SearXNG / RustXNG Base URL
                  </label>
                  <input
                    value={draft.web.searxng_url}
                    onChange={(e) =>
                      setDraft((p) => ({ ...p, web: { ...p.web, searxng_url: e.target.value } }))
                    }
                    placeholder="http://127.0.0.1:8888"
                    className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                  />
                  <p className="text-[11px] text-slate-500">
                    Requires a separate self-hosted SearXNG or RustXNG instance running at that URL (e.g. Docker on port 8888) with `format=json` enabled.
                  </p>
                </div>
              )}

              {draft.web.backend === 'gemini_grounding' && (
                <div className="sm:col-span-2 space-y-1">
                  <label className="block font-medium text-slate-500">
                    Gemini Grounding Model (uses key from Google Gemini tab)
                  </label>
                  <input
                    value={draft.web.gemini_grounding_model}
                    onChange={(e) =>
                      setDraft((p) => ({
                        ...p,
                        web: { ...p.web, gemini_grounding_model: e.target.value },
                      }))
                    }
                    placeholder="gemini-3.5-flash-lite"
                    className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                  />
                  <p className="text-[11px] text-slate-500">
                    Powered by Google Search Grounding (5,000 free queries/mo) using your saved Gemini API key (or `GEMINI_API_KEY`).
                  </p>
                </div>
              )}

              <div>
                <label className="block font-medium text-slate-500 mb-1">Max Search Results</label>
                <input
                  type="number"
                  min={1}
                  max={12}
                  value={numInputs.web_max_results}
                  onChange={(e) =>
                    setNumInputs((p) => ({ ...p, web_max_results: e.target.value }))
                  }
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                />
              </div>

              <div>
                <label className="block font-medium text-slate-500 mb-1">
                  Fetch Timeout (seconds)
                </label>
                <input
                  type="number"
                  min={5}
                  max={60}
                  value={numInputs.web_fetch_timeout_secs}
                  onChange={(e) =>
                    setNumInputs((p) => ({ ...p, web_fetch_timeout_secs: e.target.value }))
                  }
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                />
              </div>

              <div className="sm:col-span-2">
                <label className="block font-medium text-slate-500 mb-1">
                  Max Inline `fetch_url` Characters (larger pages spill to disk)
                </label>
                <input
                  type="number"
                  min={1000}
                  max={60000}
                  step={1000}
                  value={numInputs.web_max_fetch_chars}
                  onChange={(e) =>
                    setNumInputs((p) => ({ ...p, web_max_fetch_chars: e.target.value }))
                  }
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                />
              </div>
            </div>
          </div>
        ) : (
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 text-xs">
            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Default Assistant Mode
              </label>
              <select
                value={draft.assistant_mode}
                onChange={(e) =>
                  setDraft((p) => ({ ...p, assistant_mode: e.target.value as AssistantMode }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
              >
                <option value="light">Light Assistant (Direct + optional Critic)</option>
                <option value="deep">Deep Assistant (Full Plan + Auto Critic ∞)</option>
              </select>
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Local GPU Model Lock Policy
              </label>
              <select
                value={draft.server.local_lock_policy}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    server: { ...p.server, local_lock_policy: e.target.value as LocalLockPolicy },
                  }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
              >
                <option value="active_run_with_grace">
                  Active Run + Grace Window (Recommended)
                </option>
                <option value="strict_tab_lock">Strict Tab Lock (Hold until tab closes)</option>
              </select>
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Local Lock Grace Period (seconds)
              </label>
              <input
                type="number"
                min={0}
                max={3600}
                value={numInputs.local_lock_grace_secs}
                onChange={(e) =>
                  setNumInputs((p) => ({ ...p, local_lock_grace_secs: e.target.value }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Light-Mode Critic Max Retries (0 = unlimited)
              </label>
              <input
                type="number"
                min={0}
                max={50}
                value={numInputs.light_critic_max_retries}
                onChange={(e) =>
                  setNumInputs((p) => ({ ...p, light_critic_max_retries: e.target.value }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Max Output Tokens Override (blank = Auto 4k/8k/16k)
              </label>
              <input
                type="number"
                min={256}
                max={65536}
                step={1024}
                value={numInputs.max_output_tokens_override}
                onChange={(e) =>
                  setNumInputs((p) => ({ ...p, max_output_tokens_override: e.target.value }))
                }
                placeholder="Auto (Low 4k / Normal 8k / High 16k)"
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Shell Command Timeout (seconds)
              </label>
              <input
                type="number"
                min={1}
                max={600}
                value={numInputs.command_timeout_secs}
                onChange={(e) =>
                  setNumInputs((p) => ({ ...p, command_timeout_secs: e.target.value }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">Max Subtasks (Deep)</label>
              <input
                type="number"
                min={1}
                max={30}
                value={numInputs.max_subtasks}
                onChange={(e) => setNumInputs((p) => ({ ...p, max_subtasks: e.target.value }))}
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Max Tool Rounds (Light / Subtask)
              </label>
              <div className="grid grid-cols-2 gap-2">
                <input
                  type="number"
                  min={1}
                  max={50}
                  value={numInputs.max_turns_direct}
                  onChange={(e) =>
                    setNumInputs((p) => ({ ...p, max_turns_direct: e.target.value }))
                  }
                  title="Light mode max tool rounds"
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                />
                <input
                  type="number"
                  min={1}
                  max={50}
                  value={numInputs.max_turns_subtask}
                  onChange={(e) =>
                    setNumInputs((p) => ({ ...p, max_turns_subtask: e.target.value }))
                  }
                  title="Deep subtask max tool rounds"
                  className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                />
              </div>
            </div>

            <label className="flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.agents.auto_summarize_turns}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    agents: { ...p.agents, auto_summarize_turns: e.target.checked },
                  }))
                }
                className="rounded"
              />
              <span>Auto-compact Rolling Summary &amp; Continuity Ledger after turns</span>
            </label>

            <label className="flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.agents.send_thinking_control}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    agents: { ...p.agents, send_thinking_control: e.target.checked },
                  }))
                }
                className="rounded"
              />
              <span>Send `enable_thinking` kwargs when Thinking is toggled OFF</span>
            </label>

            <label className="sm:col-span-2 flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.agents.ollama_embeddings}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    agents: { ...p.agents, ollama_embeddings: e.target.checked },
                  }))
                }
                className="rounded"
              />
              <span>Use local Ollama embeddings for memory search (auto-fallback if offline)</span>
            </label>

            <label className="flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.skills.router_enabled ?? true}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    skills: { ...p.skills, router_enabled: e.target.checked },
                  }))
                }
                className="rounded"
              />
              <span>Deep Mode Capability Router (auto-select skills &amp; tool groups)</span>
            </label>

            <label className="flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.skills.light_mode_builtin_only ?? true}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    skills: { ...p.skills, light_mode_builtin_only: e.target.checked },
                  }))
                }
                className="rounded"
              />
              <span>Light Mode uses built-in skills only by default</span>
            </label>

            <div className="sm:col-span-2 rounded-xl border border-indigo-500/20 bg-indigo-500/5 p-3 space-y-2">
              <div className="font-medium text-slate-700 dark:text-slate-200">
                Optional Helper Model (Capability Router &amp; Rolling Summary Compactor)
              </div>
              <p className="text-[11px] text-slate-500">
                Defaults to your active session model (100% local). Optionally assign a faster
                local or cloud model (e.g. Gemini Flash Lite) to speed up Deep Mode routing and
                memory compaction.
              </p>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                <select
                  value={draft.agents.helper_provider ?? ''}
                  onChange={(e) =>
                    setDraft((p) => ({
                      ...p,
                      agents: {
                        ...p.agents,
                        helper_provider: (e.target.value || null) as ProviderKind | null,
                      },
                    }))
                  }
                  className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
                >
                  <option value="">Same as active session model (default)</option>
                  {ALL_PROVIDERS.map((k) => (
                    <option key={k} value={k}>
                      {PROVIDER_META[k].label}
                    </option>
                  ))}
                </select>
                <input
                  type="text"
                  disabled={!draft.agents.helper_provider}
                  value={draft.agents.helper_model ?? ''}
                  onChange={(e) =>
                    setDraft((p) => ({
                      ...p,
                      agents: { ...p.agents, helper_model: e.target.value },
                    }))
                  }
                  placeholder="Optional model override (blank = provider default)"
                  className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono disabled:opacity-50"
                />
              </div>
            </div>

            {/* v2.0 Local Neural Voice (Whisper STT + Kokoro-82M TTS) */}
            {draft.voice && (
              <div className="sm:col-span-2 rounded-xl border border-indigo-500/25 bg-indigo-500/5 p-3.5 space-y-3">
                <div className="font-semibold text-indigo-700 dark:text-indigo-300">
                  Local Neural Voice (Native CPU Whisper + Kokoro-82M)
                </div>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div>
                    <label className="block text-[11px] text-slate-500 mb-1">
                      Local Voice Worker URL
                    </label>
                    <input
                      value={draft.voice.worker_url}
                      onChange={(e) =>
                        setDraft((p) =>
                          p.voice
                            ? { ...p, voice: { ...p.voice, worker_url: e.target.value } }
                            : p
                        )
                      }
                      className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
                    />
                  </div>
                  <div>
                    <label className="block text-[11px] text-slate-500 mb-1">
                      Speech-to-Text (STT) Backend
                    </label>
                    <select
                      value={draft.voice.stt_backend}
                      onChange={(e) =>
                        setDraft((p) =>
                          p.voice
                            ? { ...p, voice: { ...p.voice, stt_backend: e.target.value } }
                            : p
                        )
                      }
                      className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
                    >
                      <option value="local_with_gemini_fallback">
                        Local Whisper (Gemini Fallback)
                      </option>
                      <option value="local">Local Whisper Only (100% Offline)</option>
                      <option value="gemini">Gemini Audio</option>
                    </select>
                  </div>
                  <div>
                    <label className="block text-[11px] text-slate-500 mb-1">
                      Kokoro Voice
                    </label>
                    <select
                      value={draft.voice.tts_voice}
                      onChange={(e) =>
                        setDraft((p) =>
                          p.voice ? { ...p, voice: { ...p.voice, tts_voice: e.target.value } } : p
                        )
                      }
                      className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
                    >
                      <option value="af_heart">af_heart (Warm Female · Default)</option>
                      <option value="af_bella">af_bella (Expressive Female)</option>
                      <option value="af_nova">af_nova (Clear Female)</option>
                      <option value="am_adam">am_adam (Natural Male)</option>
                      <option value="am_michael">am_michael (Deep Male)</option>
                      <option value="bf_emma">bf_emma (British Female)</option>
                      <option value="bm_george">bm_george (British Male)</option>
                    </select>
                  </div>
                  <div>
                    <label className="block text-[11px] text-slate-500 mb-1">
                      Speech Speed ({draft.voice.tts_speed.toFixed(2)}x)
                    </label>
                    <input
                      type="range"
                      min={0.7}
                      max={1.5}
                      step={0.05}
                      value={draft.voice.tts_speed}
                      onChange={(e) =>
                        setDraft((p) =>
                          p.voice
                            ? { ...p, voice: { ...p.voice, tts_speed: Number(e.target.value) } }
                            : p
                        )
                      }
                      className="w-full mt-1.5"
                    />
                  </div>
                </div>
              </div>
            )}
          </div>
        )}

        {error && (
          <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2 text-xs text-rose-400">
            {error}
          </div>
        )}

        <div className="flex items-center justify-end gap-2 pt-3 border-t border-slate-200 dark:border-slate-800">
          <button
            type="button"
            onClick={onClose}
            className="min-h-10 px-4 rounded-xl border border-slate-300 dark:border-slate-700 text-xs font-medium cursor-pointer"
          >
            Cancel
          </button>
          <button
            type="button"
            disabled={saving}
            onClick={handleSave}
            className="min-h-10 px-5 rounded-xl bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-semibold flex items-center gap-1.5 cursor-pointer disabled:opacity-60"
          >
            {saving ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Check className="w-3.5 h-3.5" />}
            Save Changes
          </button>
        </div>
      </div>
    </ModalShell>
  );
}

/* ============================================================================
 * 2. Searchable Long-Term Memory Browser Modal
 * ========================================================================== */
export function MemoryModal({
  sessionId,
  onClose,
}: {
  sessionId?: string;
  onClose: () => void;
}) {
  const [scope, setScope] = useState<'project' | 'all'>('all');
  const [query, setQuery] = useState('');
  const [items, setItems] = useState<MemoryItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const reqSeqRef = useRef(0);

  async function load(q = query, sc = scope) {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await api.listMemory({
        q: q.trim() || undefined,
        scope: sc,
        sessionId,
        limit: 100,
      });
      if (reqSeqRef.current === seq) {
        setItems(res.items);
      }
    } catch (e) {
      if (reqSeqRef.current === seq) {
        setError(e instanceof Error ? e.message : 'Failed to load memories');
      }
    } finally {
      if (reqSeqRef.current === seq) {
        setLoading(false);
      }
    }
  }

  useEffect(() => {
    load(query, scope);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope, sessionId]);

  async function handleDelete(id: string) {
    try {
      await api.deleteMemory(id);
      setItems((prev) => prev.filter((m) => m.id !== id));
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Delete failed');
    }
  }

  async function handleClear() {
    if (!window.confirm(`Clear all ${scope === 'all' ? 'stored' : 'project'} memories?`)) return;
    try {
      await api.clearMemory(scope, sessionId);
      setItems([]);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Clear failed');
    }
  }

  return (
    <ModalShell
      title="Long-Term RAG Memory"
      subtitle="SQLite FTS5 + Vector memory indexed across sessions"
      icon={<Database className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      <div className="space-y-3.5">
        <div className="flex flex-col sm:flex-row gap-2">
          <div className="relative flex-1">
            <Search className="w-4 h-4 text-slate-400 absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') load(query, scope);
              }}
              placeholder="Search memories by concept or keyword..."
              className="w-full pl-9 pr-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
            />
          </div>
          <div className="flex items-center gap-2">
            <select
              value={scope}
              onChange={(e) => setScope(e.target.value as 'project' | 'all')}
              className="min-h-10 px-3 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
            >
              <option value="all">All Projects</option>
              <option value="project">Current Workspace</option>
            </select>
            <button
              type="button"
              onClick={() => load(query, scope)}
              className="min-h-10 px-3.5 rounded-xl bg-indigo-600 text-white text-xs font-medium cursor-pointer"
            >
              Search
            </button>
            <button
              type="button"
              onClick={handleClear}
              className="min-h-10 px-3 rounded-xl border border-rose-500/40 text-rose-500 hover:bg-rose-500/10 text-xs font-medium cursor-pointer"
            >
              Clear
            </button>
          </div>
        </div>

        {error && (
          <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 p-2.5 text-xs text-rose-400">
            {error}
          </div>
        )}

        {loading ? (
          <div className="py-12 flex items-center justify-center text-slate-500 text-xs gap-2">
            <Loader2 className="w-4 h-4 animate-spin" />
            Loading memory records...
          </div>
        ) : items.length === 0 ? (
          <div className="py-12 text-center text-xs text-slate-500">No matching memories found.</div>
        ) : (
          <div className="space-y-2">
            {items.map((m) => (
              <div
                key={m.id}
                className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/70 p-3 flex items-start justify-between gap-3"
              >
                <div className="min-w-0 space-y-1">
                  <div className="flex items-center flex-wrap gap-1.5 text-[11px]">
                    <span className="font-mono font-semibold text-indigo-500 dark:text-indigo-400">
                      [{m.cite_id}]
                    </span>
                    <span className="px-2 py-0.5 rounded-full bg-slate-200 dark:bg-slate-800 text-slate-700 dark:text-slate-300">
                      {m.category}
                    </span>
                    {m.score != null && (
                      <span className="text-emerald-500 font-mono">
                        score {m.score.toFixed(2)}
                      </span>
                    )}
                    <span className="text-slate-500 truncate">{m.timestamp.slice(0, 16)}</span>
                  </div>
                  <p className="text-xs text-slate-700 dark:text-slate-200 leading-relaxed whitespace-pre-wrap break-words">
                    {m.content}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() => handleDelete(m.id)}
                  className="p-2 rounded-lg text-slate-400 hover:text-rose-500 hover:bg-rose-500/10 shrink-0 cursor-pointer"
                  title="Delete memory"
                >
                  <Trash2 className="w-3.5 h-3.5" />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </ModalShell>
  );
}

/* ============================================================================
 * 3. F6 File Quick-Preview Modal
 * ========================================================================== */
export function FilePreviewModal({
  filePath,
  sessionId,
  onClose,
  onMention,
}: {
  filePath: string;
  sessionId?: string;
  onClose: () => void;
  onMention: (path: string) => void;
}) {
  const [data, setData] = useState<FilePreviewResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let active = true;
    setData(null);
    setError(null);
    api
      .previewFile(filePath, 128_000, sessionId)
      .then((res) => {
        if (!active) return;
        if (!res.ok) setError(res.error || 'Could not preview file');
        else setData(res);
      })
      .catch((err) => {
        if (active) setError(err instanceof Error ? err.message : 'Preview error');
      });
    return () => {
      active = false;
    };
  }, [filePath, sessionId]);

  const highlighted = useMemo(() => {
    const content = data?.content ?? '';
    if (!content) return { html: null as string | null, lineCount: 0, plain: '' };
    const lineCount = content.split('\n').length;
    const ext = (data?.suffix ?? '').replace(/^\./, '').toLowerCase();
    try {
      if (ext && hljs.getLanguage(ext)) {
        return {
          html: hljs.highlight(content, { language: ext }).value,
          lineCount,
          plain: content,
        };
      }
      return { html: null, lineCount, plain: content };
    } catch {
      // Safe fallback: render plain text via React escaping (never unescaped innerHTML)
      return { html: null, lineCount, plain: content };
    }
  }, [data]);

  return (
    <ModalShell
      title={filePath}
      subtitle={
        data
          ? `${data.total_lines ?? '?'} lines · ${data.size_bytes ?? data.total_bytes ?? 0} bytes${
              data.truncated ? ' (truncated)' : ''
            }`
          : 'Loading preview...'
      }
      icon={<Eye className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      {error ? (
        <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 p-4 text-xs text-rose-400">
          {error}
        </div>
      ) : !data ? (
        <div className="py-12 flex items-center justify-center gap-2 text-xs text-slate-500">
          <Loader2 className="w-4 h-4 animate-spin" />
          Reading file...
        </div>
      ) : (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[11px] font-mono text-slate-500 truncate">{data.path}</span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => {
                  onMention(filePath);
                  onClose();
                }}
                className="min-h-9 px-3 rounded-xl bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-medium flex items-center gap-1.5 cursor-pointer"
              >
                <AtSign className="w-3.5 h-3.5" />
                @Mention
              </button>
              <button
                type="button"
                onClick={async () => {
                  await copyText(data.content ?? '');
                  setCopied(true);
                  setTimeout(() => setCopied(false), 1500);
                }}
                className="min-h-9 px-3 rounded-xl border border-slate-300 dark:border-slate-700 text-xs flex items-center gap-1.5 cursor-pointer"
              >
                {copied ? <Check className="w-3.5 h-3.5 text-emerald-500" /> : <Copy className="w-3.5 h-3.5" />}
                {copied ? 'Copied' : 'Copy'}
              </button>
            </div>
          </div>

          <div className="rounded-xl border border-slate-800 bg-slate-950 text-slate-200 overflow-x-auto max-h-[60dvh] overflow-y-auto p-3 text-xs font-mono leading-relaxed flex">
            <div className="pr-3 mr-3 border-r border-slate-800/80 select-none text-slate-600 text-right shrink-0">
              {Array.from({ length: highlighted.lineCount }, (_, idx) => (
                <div key={idx}>{idx + 1}</div>
              ))}
            </div>
            {highlighted.html !== null ? (
              <pre className="m-0 whitespace-pre">
                <code dangerouslySetInnerHTML={{ __html: highlighted.html }} />
              </pre>
            ) : (
              <pre className="m-0 whitespace-pre">
                <code>{highlighted.plain}</code>
              </pre>
            )}
          </div>
        </div>
      )}
    </ModalShell>
  );
}

/* ============================================================================
 * 4. Remote Workspace Folder Browser Modal (usable from iPhone or Mac!)
 * ========================================================================== */
export function FolderBrowserModal({
  currentRoot,
  sessionId,
  onClose,
  onSelected,
}: {
  currentRoot: string;
  sessionId?: string;
  onClose: () => void;
  onSelected: (next: DaemonStateResponse) => void;
}) {
  const [browse, setBrowse] = useState<BrowseResponse | null>(null);
  const [manualPath, setManualPath] = useState(currentRoot);
  const [loading, setLoading] = useState(true);
  const [switching, setSwitching] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function navigate(path?: string) {
    setLoading(true);
    setError(null);
    try {
      const res = await api.browseDirectories(path, sessionId);
      setBrowse(res);
      setManualPath(res.path);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Cannot browse directory');
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    navigate(currentRoot);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function handleSelect(path: string) {
    setSwitching(true);
    setError(null);
    try {
      const next = await api.setWorkspaceRoot(path, sessionId);
      onSelected(next);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to switch workspace');
    } finally {
      setSwitching(false);
    }
  }

  return (
    <ModalShell
      title="Switch Remote Workspace Folder"
      subtitle="Browse folders directly on the host machine from any device"
      icon={<Folder className="w-4 h-4" />}
      onClose={onClose}
    >
      <div className="space-y-3.5">
        <div className="flex gap-2">
          <input
            value={manualPath}
            onChange={(e) => setManualPath(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') navigate(manualPath);
            }}
            className="flex-1 px-3 py-2 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs font-mono"
          />
          <button
            type="button"
            onClick={() => navigate(manualPath)}
            className="min-h-10 px-3 rounded-xl border border-slate-300 dark:border-slate-700 text-xs font-medium cursor-pointer"
          >
            Open
          </button>
        </div>

        {browse?.shortcuts && browse.shortcuts.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {browse.shortcuts.map((s) => (
              <button
                key={s.path}
                type="button"
                onClick={() => navigate(s.path)}
                className="px-2.5 py-1 rounded-lg bg-slate-100 dark:bg-slate-800 hover:bg-indigo-500/20 text-[11px] text-slate-700 dark:text-slate-200 cursor-pointer"
              >
                {s.label}
              </button>
            ))}
          </div>
        )}

        {error && (
          <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 p-2.5 text-xs text-rose-400">
            {error}
          </div>
        )}

        <div className="rounded-xl border border-slate-200 dark:border-slate-800 divide-y divide-slate-200 dark:divide-slate-800 max-h-72 overflow-y-auto">
          {browse?.parent && (
            <button
              type="button"
              onClick={() => navigate(browse.parent!)}
              className="w-full px-3.5 py-2.5 flex items-center gap-2 text-xs text-slate-600 dark:text-slate-300 hover:bg-slate-100 dark:hover:bg-slate-800/70 cursor-pointer"
            >
              <ArrowUp className="w-4 h-4 text-slate-400" />
              <span>.. (Parent Folder)</span>
            </button>
          )}
          {loading ? (
            <div className="py-8 flex items-center justify-center gap-2 text-xs text-slate-500">
              <Loader2 className="w-4 h-4 animate-spin" />
              Listing directories...
            </div>
          ) : browse?.directories.length === 0 ? (
            <div className="py-8 text-center text-xs text-slate-500">No subdirectories here.</div>
          ) : (
            browse?.directories.map((d) => (
              <button
                key={d.path}
                type="button"
                onClick={() => navigate(d.path)}
                className="w-full px-3.5 py-2.5 flex items-center gap-2 text-left text-xs text-slate-800 dark:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800/70 cursor-pointer"
              >
                <Folder className="w-4 h-4 text-amber-400 shrink-0" />
                <span className="truncate">{d.name}</span>
              </button>
            ))
          )}
        </div>

        <div className="flex items-center justify-between gap-2 pt-2 border-t border-slate-200 dark:border-slate-800">
          <span className="text-[11px] font-mono text-slate-500 truncate">{manualPath}</span>
          <button
            type="button"
            disabled={switching || !manualPath.trim()}
            onClick={() => handleSelect(manualPath)}
            className="min-h-10 px-4 rounded-xl bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-semibold shrink-0 cursor-pointer disabled:opacity-60"
          >
            {switching ? 'Switching...' : 'Use This Folder'}
          </button>
        </div>
      </div>
    </ModalShell>
  );
}

/* ============================================================================
 * 5. Tailscale Remote Connect & QR Code Pairing Modal
 * ========================================================================== */
export function ConnectModal({ onClose }: { onClose: () => void }) {
  const [info, setInfo] = useState<ServerInfo | null>(null);
  const [qrUrl, setQrUrl] = useState<string>('');
  const [showToken, setShowToken] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [rotating, setRotating] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function loadInfo() {
    setError(null);
    try {
      const res = await api.getServerInfo();
      setInfo(res);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to load server connection info');
    }
  }

  useEffect(() => {
    loadInfo();
  }, []);

  useEffect(() => {
    if (!info?.pair_url) return;
    QRCode.toDataURL(info.pair_url, {
      width: 240,
      margin: 2,
      color: { dark: '#0f172a', light: '#ffffff' },
    })
      .then(setQrUrl)
      .catch(() => setQrUrl(''));
  }, [info?.pair_url]);

  async function handleCopy(key: string, val: string) {
    await copyText(val);
    setCopiedKey(key);
    setTimeout(() => setCopiedKey(null), 1600);
  }

  async function handleRotate() {
    if (!window.confirm('Generate a new access token? Existing remote phone/laptop sessions will need to re-authenticate.')) {
      return;
    }
    setRotating(true);
    setError(null);
    try {
      const next = await api.rotateToken();
      setInfo(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to rotate token');
    } finally {
      setRotating(false);
    }
  }

  const hostLabel =
    info?.os === 'macos'
      ? 'Mac'
      : info?.os === 'linux'
        ? 'Linux host'
        : 'Windows laptop';
  const localMachineLabel =
    info?.os === 'macos'
      ? 'This Mac'
      : info?.os === 'linux'
        ? 'This Linux Host'
        : 'This Windows 11 Laptop';

  return (
    <ModalShell
      title="Remote Access & Tailscale Pairing"
      subtitle={`Open this workspace on your iPhone, other devices, or this ${hostLabel}`}
      icon={<Wifi className="w-4 h-4" />}
      onClose={onClose}
    >
      {error ? (
        <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 p-4 text-xs text-rose-400 space-y-2">
          <div>{error}</div>
          <button
            type="button"
            onClick={loadInfo}
            className="px-3 py-1.5 rounded-lg border border-rose-500/40 text-xs cursor-pointer"
          >
            Retry
          </button>
        </div>
      ) : !info ? (
        <div className="py-12 flex items-center justify-center gap-2 text-xs text-slate-500">
          <Loader2 className="w-4 h-4 animate-spin" />
          Detecting Tailscale network info...
        </div>
      ) : (
        <div className="space-y-4">
          <div className="grid grid-cols-1 sm:grid-cols-[200px_1fr] gap-4 items-center">
            <div className="flex flex-col items-center justify-center rounded-2xl border border-slate-200 dark:border-slate-800 bg-white p-3">
              {qrUrl ? (
                <img src={qrUrl} alt="Tailscale Pairing QR" className="w-44 h-44 rounded-lg" />
              ) : (
                <div className="w-44 h-44 flex items-center justify-center text-xs text-slate-400">
                  QR unavailable
                </div>
              )}
              <span className="mt-1.5 text-[11px] font-medium text-slate-700 flex items-center gap-1">
                <Smartphone className="w-3.5 h-3.5 text-indigo-600" />
                Scan on Phone to Sign In
              </span>
            </div>

            <div className="space-y-2.5 text-xs">
              <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950 p-3">
                <div className="text-[10px] uppercase tracking-wider text-slate-500 flex items-center gap-1.5 mb-1">
                  <Smartphone className="w-3.5 h-3.5 text-emerald-500" />
                  Tailscale URL (iPhone / MacBook / Remote)
                </div>
                <div className="flex items-center justify-between gap-2">
                  <code className="font-mono text-sky-600 dark:text-sky-300 break-all">
                    {info.tailscale_url || 'Tailscale IP not detected'}
                  </code>
                  {info.tailscale_url && (
                    <button
                      type="button"
                      onClick={() => handleCopy('ts', info.tailscale_url!)}
                      className="p-1.5 rounded-lg hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer shrink-0"
                    >
                      {copiedKey === 'ts' ? (
                        <Check className="w-3.5 h-3.5 text-emerald-500" />
                      ) : (
                        <Copy className="w-3.5 h-3.5" />
                      )}
                    </button>
                  )}
                </div>
                {info.tailscale_dns_url && (
                  <div className="mt-1 text-[11px] text-slate-500 font-mono truncate">
                    MagicDNS: {info.tailscale_dns_url}
                  </div>
                )}
              </div>

              <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950 p-3">
                <div className="text-[10px] uppercase tracking-wider text-slate-500 flex items-center gap-1.5 mb-1">
                  <Laptop className="w-3.5 h-3.5 text-indigo-400" />
                  Local URL ({localMachineLabel})
                </div>
                <div className="flex items-center justify-between gap-2">
                  <code className="font-mono text-slate-700 dark:text-slate-200">
                    {info.local_url}
                  </code>
                  <button
                    type="button"
                    onClick={() => handleCopy('local', info.local_url)}
                    className="p-1.5 rounded-lg hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer shrink-0"
                  >
                    {copiedKey === 'local' ? (
                      <Check className="w-3.5 h-3.5 text-emerald-500" />
                    ) : (
                      <Copy className="w-3.5 h-3.5" />
                    )}
                  </button>
                </div>
              </div>

              <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950 p-3">
                <div className="text-[10px] uppercase tracking-wider text-slate-500 flex items-center justify-between mb-1">
                  <span className="flex items-center gap-1.5">
                    <KeyRound className="w-3.5 h-3.5 text-amber-400" />
                    Remote Access Token
                  </span>
                  <button
                    type="button"
                    disabled={rotating}
                    onClick={handleRotate}
                    className="text-indigo-500 hover:underline flex items-center gap-1 cursor-pointer"
                  >
                    <RefreshCw className={`w-3 h-3 ${rotating ? 'animate-spin' : ''}`} />
                    Rotate
                  </button>
                </div>
                <div className="flex items-center justify-between gap-2">
                  <code className="font-mono text-xs truncate">
                    {showToken ? info.access_token : '••••••••••••••••••••••••'}
                  </code>
                  <div className="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      onClick={() => setShowToken((s) => !s)}
                      className="p-1.5 rounded-lg hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer"
                    >
                      {showToken ? <EyeOff className="w-3.5 h-3.5" /> : <Eye className="w-3.5 h-3.5" />}
                    </button>
                    <button
                      type="button"
                      onClick={() => handleCopy('tok', info.access_token)}
                      className="p-1.5 rounded-lg hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer"
                    >
                      {copiedKey === 'tok' ? (
                        <Check className="w-3.5 h-3.5 text-emerald-500" />
                      ) : (
                        <Copy className="w-3.5 h-3.5" />
                      )}
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </div>

          <div className="rounded-xl border border-indigo-500/25 bg-indigo-500/5 p-3 text-xs text-slate-600 dark:text-slate-300 space-y-1">
            <div className="font-semibold text-indigo-600 dark:text-indigo-300">
              Install as an App on Phone or Laptop (PWA)
            </div>
            <p>
              <strong>iPhone Safari:</strong> Open the Tailscale URL → tap <em>Share</em> →{' '}
              <em>Add to Home Screen</em>.
            </p>
            <p>
              <strong>Optional HTTPS over Tailscale:</strong> Run{' '}
              <code className="px-1 py-0.5 rounded bg-slate-200 dark:bg-slate-800 font-mono">
                tailscale serve --bg {info.port}
              </code>{' '}
              on this laptop for automatic trusted TLS across your Tailnet.
            </p>
          </div>
        </div>
      )}
    </ModalShell>
  );
}

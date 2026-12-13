import { useEffect, useMemo, useState } from 'react';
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
} from 'lucide-react';
import { api } from '../api';
import {
  PROVIDER_META,
  type AppConfig,
  type BrowseResponse,
  type ClassifierMode,
  type ConnectionTestResult,
  type DaemonStateResponse,
  type FilePreviewResponse,
  type MemoryItem,
  type ProviderKind,
  type ServerInfo,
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
  const [selectedTab, setSelectedTab] = useState<ProviderKind | 'agent'>(
    state.config.active_provider
  );
  const [draft, setDraft] = useState<AppConfig>(() => structuredClone(state.config));
  const [discovered, setDiscovered] = useState<Partial<Record<ProviderKind, string[]>>>({});
  const [testResult, setTestResult] = useState<Partial<Record<ProviderKind, ConnectionTestResult>>>(
    {}
  );
  const [testing, setTesting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [error, setError] = useState<string | null>(null);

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

  async function handleSave() {
    setSaving(true);
    setError(null);
    try {
      const provider_updates: Record<string, unknown> = {};
      for (const kind of ALL_PROVIDERS) {
        const p = draft.providers[kind];
        provider_updates[kind] = {
          url: p.url,
          api_key: p.api_key,
          model: p.model,
          context_window: p.context_window,
          site_url: p.site_url ?? '',
          app_name: p.app_name ?? '',
        };
      }
      const next = await api.patchConfig({
        active_provider: draft.active_provider,
        context_mode: draft.context_mode,
        safety_mode: draft.safety_mode,
        enable_thinking: draft.agents.enable_thinking,
        send_thinking_control: draft.agents.send_thinking_control,
        critic_enabled: draft.agents.critic_enabled,
        planner_enabled: draft.agents.planner_enabled,
        classifier_mode: draft.agents.classifier_mode,
        max_subtasks: draft.agents.max_subtasks,
        max_turns_direct: draft.agents.max_turns_direct,
        max_turns_subtask: draft.agents.max_turns_subtask,
        max_subtask_retries: draft.agents.max_subtask_retries,
        ollama_embeddings: draft.agents.ollama_embeddings,
        command_timeout_secs: draft.workspace.command_timeout_secs,
        provider_updates,
      });
      onSaved(next);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to save settings');
    } finally {
      setSaving(false);
    }
  }

  const isProviderTab = selectedTab !== 'agent';
  const curKind = isProviderTab ? selectedTab : draft.active_provider;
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
      title="Providers & Agent Settings"
      subtitle={`Config: ${state.config_path}`}
      icon={<Sliders className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      <div className="space-y-4">
        {/* Scrollable provider + agent tabs */}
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
                    title="Active provider"
                  />
                )}
              </button>
            );
          })}
          <button
            type="button"
            onClick={() => setSelectedTab('agent')}
            className={`min-h-9 px-3 rounded-xl text-xs font-medium whitespace-nowrap border transition cursor-pointer ${
              selectedTab === 'agent'
                ? 'bg-indigo-600 text-white border-indigo-500'
                : 'bg-slate-100 dark:bg-slate-950 border-slate-200 dark:border-slate-800 text-slate-600 dark:text-slate-300 hover:border-slate-400'
            }`}
          >
            Agent &amp; Limits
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
        ) : (
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 text-xs">
            <div>
              <label className="block font-medium text-slate-500 mb-1">Task Router Mode</label>
              <select
                value={draft.agents.classifier_mode}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    agents: { ...p.agents, classifier_mode: e.target.value as ClassifierMode },
                  }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700"
              >
                <option value="auto">Auto (Direct for Q&amp;A, Plan for multi-step)</option>
                <option value="always_plan">Always Plan (Planner + Critic DAG)</option>
                <option value="direct_only">Direct Only (Single-loop fast mode)</option>
              </select>
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">
                Shell Command Timeout (seconds)
              </label>
              <input
                type="number"
                min={5}
                max={600}
                value={draft.workspace.command_timeout_secs}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    workspace: {
                      ...p.workspace,
                      command_timeout_secs: Math.max(5, parseInt(e.target.value, 10) || 30),
                    },
                  }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">Max Subtasks</label>
              <input
                type="number"
                min={1}
                max={30}
                value={draft.agents.max_subtasks}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    agents: { ...p.agents, max_subtasks: parseInt(e.target.value, 10) || 12 },
                  }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

            <div>
              <label className="block font-medium text-slate-500 mb-1">Max Turns (Direct)</label>
              <input
                type="number"
                min={1}
                max={50}
                value={draft.agents.max_turns_direct}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    agents: { ...p.agents, max_turns_direct: parseInt(e.target.value, 10) || 15 },
                  }))
                }
                className="w-full px-3 py-2.5 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono"
              />
            </div>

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

            <label className="flex items-center gap-2.5 p-3 rounded-xl border border-slate-200 dark:border-slate-800 cursor-pointer">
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
              <span>Use local Ollama embeddings for memory search (auto-fallback if empty)</span>
            </label>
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
export function MemoryModal({ onClose }: { onClose: () => void }) {
  const [scope, setScope] = useState<'project' | 'all'>('all');
  const [query, setQuery] = useState('');
  const [items, setItems] = useState<MemoryItem[]>([]);
  const [loading, setLoading] = useState(true);

  async function load(q = query, sc = scope) {
    setLoading(true);
    try {
      const res = await api.listMemory({ q: q.trim() || undefined, scope: sc, limit: 100 });
      setItems(res.items);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    load(query, scope);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope]);

  async function handleDelete(id: string) {
    await api.deleteMemory(id);
    setItems((prev) => prev.filter((m) => m.id !== id));
  }

  async function handleClear() {
    if (!window.confirm(`Clear all ${scope === 'all' ? 'stored' : 'project'} memories?`)) return;
    await api.clearMemory(scope);
    setItems([]);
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
  onClose,
  onMention,
}: {
  filePath: string;
  onClose: () => void;
  onMention: (path: string) => void;
}) {
  const [data, setData] = useState<FilePreviewResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let active = true;
    api
      .previewFile(filePath)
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
  }, [filePath]);

  const highlightedLines = useMemo(() => {
    const content = data?.content ?? '';
    if (!content) return [];
    const ext = (data?.suffix ?? '').replace(/^\./, '').toLowerCase();
    try {
      const html =
        ext && hljs.getLanguage(ext)
          ? hljs.highlight(content, { language: ext }).value
          : content
              .replace(/&/g, '&amp;')
              .replace(/</g, '&lt;')
              .replace(/>/g, '&gt;');
      return html.split('\n');
    } catch {
      return content.split('\n');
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

          <div className="rounded-xl border border-slate-800 bg-slate-950 text-slate-200 overflow-x-auto max-h-[60dvh] overflow-y-auto p-3 text-xs font-mono leading-relaxed">
            {highlightedLines.map((lineHtml, idx) => (
              <div key={idx} className="flex whitespace-pre">
                <span className="w-10 shrink-0 select-none text-slate-600 text-right pr-3">
                  {idx + 1}
                </span>
                <span dangerouslySetInnerHTML={{ __html: lineHtml || ' ' }} />
              </div>
            ))}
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
  onClose,
  onSelected,
}: {
  currentRoot: string;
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
      const res = await api.browseDirectories(path);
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
      const next = await api.setWorkspaceRoot(path);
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

  async function loadInfo() {
    const res = await api.getServerInfo();
    setInfo(res);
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
    try {
      const next = await api.rotateToken();
      setInfo(next);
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
      {!info ? (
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

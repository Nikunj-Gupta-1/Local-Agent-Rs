import { useEffect, useMemo, useState } from 'react';
import {
  X,
  BookOpen,
  Download,
  Trash2,
  Search,
  Loader2,
  Terminal,
  FileText,
  MonitorSmartphone,
  Cpu,
  Square,
  Unlock,
  AlertTriangle,
  Cloud,
  RefreshCw,
  Clock,
  FolderOpen,
  Sparkles,
} from 'lucide-react';
import { api } from '../api';
import {
  PROVIDER_META,
  type AssistantMode,
  type CuratedSkillPack,
  type LocalLockConflict,
  type MissingSkillSuggestion,
  type PresenceSnapshot,
  type ProviderKind,
  type SkillActivationState,
  type SkillDetail,
  type SkillsListPayload,
  type SkillSummary,
  type ToolGroup,
  type ToolGroupView,
} from '../types';

function SimpleModalShell({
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
          wide ? 'sm:max-w-4xl' : 'sm:max-w-xl'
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

function activationBadge(state: SkillActivationState | undefined): {
  label: string;
  cls: string;
} {
  switch (state) {
    case 'router_injected':
      return {
        label: 'Router · Injected ★',
        cls: 'bg-indigo-500/20 text-indigo-700 dark:text-indigo-200 border border-indigo-500/35',
      };
    case 'router_ready':
      return {
        label: 'Router · Ready',
        cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300 border border-emerald-500/30',
      };
    case 'pinned_on':
      return {
        label: 'Pinned ON',
        cls: 'bg-sky-500/20 text-sky-700 dark:text-sky-200 border border-sky-500/35',
      };
    case 'pinned_off':
      return {
        label: 'Pinned OFF',
        cls: 'bg-rose-500/15 text-rose-600 dark:text-rose-300 border border-rose-500/30',
      };
    case 'builtin':
      return {
        label: 'Built-in',
        cls: 'bg-teal-500/15 text-teal-700 dark:text-teal-300 border border-teal-500/30',
      };
    default:
      return {
        label: 'Off',
        cls: 'bg-slate-200/80 dark:bg-slate-800 text-slate-500',
      };
  }
}

/* ============================================================================
 * 1. Local Agent Skills & Capability Router Manager Modal (v1.6)
 * ========================================================================== */
export function SkillsModal({
  sessionId,
  onClose,
  onInsertSkillCommand,
  onDraftMissingSkill,
  onSkillsChanged,
}: {
  sessionId: string;
  onClose: () => void;
  onInsertSkillCommand: (skillName: string) => void;
  onDraftMissingSkill?: (suggestion: MissingSkillSuggestion) => void;
  onSkillsChanged: () => void;
}) {
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [toolGroups, setToolGroups] = useState<ToolGroupView[]>([]);
  const [suggestions, setSuggestions] = useState<MissingSkillSuggestion[]>([]);
  const [curatedPacks, setCuratedPacks] = useState<CuratedSkillPack[]>([]);
  const [assistantMode, setAssistantMode] = useState<AssistantMode>('light');
  const [routerEnabled, setRouterEnabled] = useState(true);
  const [skillsDir, setSkillsDir] = useState('');
  const [loading, setLoading] = useState(true);
  const [filter, setFilter] = useState('');
  const [statusFilter, setStatusFilter] = useState<'all' | 'active' | 'builtin' | 'pinned' | 'off'>('all');
  const [categoryFilter, setCategoryFilter] = useState<string>('all');
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [detail, setDetail] = useState<SkillDetail | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);

  const [importSrc, setImportSrc] = useState('');
  const [importing, setImporting] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  function applyPayload(res: SkillsListPayload) {
    setSkills(res.skills ?? []);
    setSkillsDir(res.skills_dir ?? '');
    if (res.assistant_mode) setAssistantMode(res.assistant_mode);
    if (typeof res.router_enabled === 'boolean') setRouterEnabled(res.router_enabled);
    if (res.tool_groups) setToolGroups(res.tool_groups);
    if (res.missing_skill_suggestions) setSuggestions(res.missing_skill_suggestions);
    if (res.curated_packs) setCuratedPacks(res.curated_packs);
  }

  async function loadSkills() {
    setLoading(true);
    setError(null);
    try {
      const res = await api.listSkills(sessionId);
      applyPayload(res);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to load skills');
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    loadSkills();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId]);

  async function inspectSkill(name: string) {
    setSelectedName(name);
    setLoadingDetail(true);
    setDetail(null);
    try {
      const res = await api.getSkill(name, sessionId);
      setDetail(res.skill);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not load skill body');
    } finally {
      setLoadingDetail(false);
    }
  }

  async function handlePinSkill(name: string, mode: 'on' | 'off' | 'auto') {
    setError(null);
    try {
      const res = await api.pinSessionSkill(sessionId, name, mode);
      applyPayload(res);
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Skill update failed');
    }
  }

  async function handleResetAllPins() {
    setError(null);
    try {
      const res = await api.resetSessionSkills(sessionId);
      applyPayload(res);
      setNotice('Reset all session skill & tool-group pins back to Auto.');
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Reset failed');
    }
  }

  async function handlePinToolGroup(group: ToolGroup, mode: 'on' | 'off' | 'auto') {
    setError(null);
    try {
      const res = await api.pinSessionToolGroup(sessionId, group, mode);
      applyPayload(res);
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Tool group update failed');
    }
  }

  async function handleDismissSuggestion(name: string) {
    try {
      const res = await api.dismissSkillSuggestion(sessionId, name);
      applyPayload(res);
      onSkillsChanged();
    } catch {
      // ignore
    }
  }

  async function handleDelete(name: string) {
    if (!window.confirm(`Delete imported skill "${name}" from your skills folder?`)) return;
    setError(null);
    try {
      const res = await api.deleteSkill(name, sessionId);
      applyPayload(res);
      if (selectedName === name) {
        setSelectedName(null);
        setDetail(null);
      }
      setNotice(`Deleted skill '${name}'.`);
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Delete failed');
    }
  }

  async function handleImport(srcOverride?: string) {
    const src = (srcOverride ?? importSrc).trim();
    if (!src) return;
    setImporting(true);
    setError(null);
    setNotice(null);
    try {
      const res = await api.importSkill(src, sessionId);
      applyPayload(res);
      setImportSrc('');
      setNotice(`Imported ${res.imported_count} skill(s) into your local library.`);
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Import failed');
    } finally {
      setImporting(false);
    }
  }

  const categories = useMemo(() => {
    const set = new Set<string>();
    for (const s of skills) {
      if (s.category) set.add(s.category);
    }
    return ['all', ...Array.from(set).sort()];
  }, [skills]);

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return skills.filter((s) => {
      const st = s.activation_state ?? (s.enabled ? 'router_ready' : 'off');
      if (statusFilter === 'active' && (st === 'off' || st === 'pinned_off')) return false;
      if (statusFilter === 'builtin' && s.source !== 'builtin') return false;
      if (statusFilter === 'pinned' && st !== 'pinned_on' && st !== 'pinned_off') return false;
      if (statusFilter === 'off' && st !== 'off' && st !== 'pinned_off') return false;
      if (categoryFilter !== 'all' && (s.category ?? '') !== categoryFilter) return false;
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.source.toLowerCase().includes(q) ||
        (s.category ?? '').toLowerCase().includes(q)
      );
    });
  }, [skills, filter, statusFilter, categoryFilter]);

  const activeCount = skills.filter((s) => {
    const st = s.activation_state;
    return st && st !== 'off' && st !== 'pinned_off';
  }).length;

  return (
    <SimpleModalShell
      title="Local Agent Skills & Capability Router"
      subtitle={`${activeCount} active in session · ${skills.length} installed · ${skillsDir || '~/.local-agent/skills'}`}
      icon={<BookOpen className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      <div className="space-y-3.5 text-xs">
        {/* Session Mode & Router Status Banner */}
        <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/80 dark:bg-slate-950/70 px-3 py-2.5 flex items-center justify-between gap-2 flex-wrap">
          <div className="text-[11px] text-slate-600 dark:text-slate-300">
            {assistantMode === 'deep' ? (
              <span>
                <span className="font-semibold text-indigo-600 dark:text-indigo-300">
                  Deep Mode {routerEnabled ? 'Capability Router ON' : 'Router Paused'}:
                </span>{' '}
                Automatically selects skills &amp; on-demand tools per prompt and after compaction.
                Manual pins always win.
              </span>
            ) : (
              <span>
                <span className="font-semibold text-teal-600 dark:text-teal-300">Light Mode:</span>{' '}
                Defaults to built-in skills only (including <code>windows-terminal</code>). Pin any
                skill ON below to override for this session.
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={handleResetAllPins}
            className="px-2.5 py-1 rounded-lg border border-slate-300 dark:border-slate-700 hover:border-indigo-400 text-[11px] font-medium flex items-center gap-1 cursor-pointer"
          >
            <RefreshCw className="w-3 h-3" /> Reset Pins to Auto
          </button>
        </div>

        {/* Missing Skill Suggestions (from Post-Compaction Router) */}
        {suggestions.length > 0 && (
          <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 p-3 space-y-2">
            <div className="font-semibold text-amber-700 dark:text-amber-300 flex items-center gap-1.5">
              <Sparkles className="w-3.5 h-3.5" />
              Router Suggested Missing Skill(s)
            </div>
            {suggestions.map((sug) => (
              <div
                key={sug.suggested_name}
                className="flex items-center justify-between gap-2 flex-wrap bg-white/70 dark:bg-slate-950/60 rounded-lg px-2.5 py-2"
              >
                <div className="min-w-0">
                  <span className="font-mono font-semibold">{sug.suggested_name}</span>
                  <span className="text-slate-500 dark:text-slate-400 ml-1.5">— {sug.reason}</span>
                </div>
                <div className="flex items-center gap-1.5 shrink-0">
                  {onDraftMissingSkill && (
                    <button
                      type="button"
                      onClick={() => {
                        onDraftMissingSkill(sug);
                        onClose();
                      }}
                      className="px-2 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white text-[10px] font-semibold cursor-pointer"
                    >
                      Draft Skill
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => handleDismissSuggestion(sug.suggested_name)}
                    className="px-2 py-1 rounded-lg border border-slate-300 dark:border-slate-700 text-[10px] cursor-pointer"
                  >
                    Dismiss
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}

        {/* On-Demand Tool Groups (Session-scoped) */}
        {toolGroups.length > 0 && (
          <div className="rounded-xl border border-slate-200 dark:border-slate-800 p-3 space-y-2">
            <div className="font-semibold text-slate-700 dark:text-slate-200 text-[11px]">
              On-Demand Tool Groups (Core file/edit/search/shell/web/skill tools are always ON)
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              {toolGroups.map((tg) => (
                <div
                  key={tg.id}
                  className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/60 px-2.5 py-2 flex items-center justify-between gap-2"
                >
                  <div className="min-w-0">
                    <div className="font-medium text-[11px] flex items-center gap-1.5">
                      <span>{tg.label}</span>
                      <span
                        className={`px-1.5 py-0.5 rounded text-[9px] font-semibold uppercase ${
                          tg.state === 'router_on'
                            ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300'
                            : tg.state === 'pinned_on'
                              ? 'bg-sky-500/20 text-sky-600 dark:text-sky-300'
                              : tg.state === 'pinned_off'
                                ? 'bg-rose-500/15 text-rose-500'
                                : 'bg-slate-200 dark:bg-slate-800 text-slate-500'
                        }`}
                      >
                        {tg.state.replace('_', ' ')}
                      </span>
                    </div>
                    <div className="text-[10px] text-slate-500 truncate">{tg.description}</div>
                  </div>
                  <div className="flex items-center gap-1 shrink-0">
                    {(['auto', 'on', 'off'] as const).map((m) => (
                      <button
                        key={m}
                        type="button"
                        onClick={() => handlePinToolGroup(tg.id, m)}
                        className={`px-1.5 py-0.5 rounded text-[10px] font-medium cursor-pointer border ${
                          (m === 'on' && tg.state === 'pinned_on') ||
                          (m === 'off' && tg.state === 'pinned_off') ||
                          (m === 'auto' &&
                            tg.state !== 'pinned_on' &&
                            tg.state !== 'pinned_off')
                            ? 'border-indigo-500 bg-indigo-500/15 text-indigo-600 dark:text-indigo-300'
                            : 'border-slate-300 dark:border-slate-700 text-slate-500'
                        }`}
                      >
                        {m === 'auto' ? 'Auto' : m.toUpperCase()}
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* GitHub / Curated Packs Importer */}
        <div className="rounded-xl border border-indigo-500/25 bg-indigo-500/5 p-3 space-y-2.5">
          <div className="flex items-center justify-between flex-wrap gap-2">
            <div className="font-semibold text-indigo-600 dark:text-indigo-300 flex items-center gap-1.5">
              <Download className="w-3.5 h-3.5" />
              Import Curated Packs, GitHub Repo, or Local Folder
            </div>
            <div className="flex flex-wrap gap-1.5">
              {(curatedPacks.length > 0
                ? curatedPacks
                : [
                    {
                      id: 'anthropic',
                      label: 'anthropics/skills',
                      source: 'anthropics/skills',
                      description: '',
                    },
                    {
                      id: 'superpowers',
                      label: 'obra/superpowers',
                      source: 'obra/superpowers',
                      description: '',
                    },
                  ]
              ).map((pk) => (
                <button
                  key={pk.id}
                  type="button"
                  disabled={importing}
                  title={pk.description || pk.source}
                  onClick={() => handleImport(pk.source)}
                  className="px-2 py-1 rounded-lg bg-white/80 dark:bg-slate-900 border border-slate-300 dark:border-slate-700 hover:border-indigo-400 text-[10px] cursor-pointer disabled:opacity-50"
                >
                  + {pk.label}
                </button>
              ))}
            </div>
          </div>
          <div className="flex flex-col sm:flex-row gap-2">
            <input
              value={importSrc}
              onChange={(e) => setImportSrc(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') handleImport();
              }}
              placeholder="owner/repo  or  https://github.com/owner/repo  or  C:\path\to\skill"
              className="flex-1 px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono text-xs"
            />
            <button
              type="button"
              disabled={importing || !importSrc.trim()}
              onClick={() => handleImport()}
              className="min-h-10 px-4 rounded-xl bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white font-semibold flex items-center justify-center gap-1.5 cursor-pointer"
            >
              {importing ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
              ) : (
                <Download className="w-3.5 h-3.5" />
              )}
              {importing ? 'Importing…' : 'Import'}
            </button>
          </div>
        </div>

        {notice && (
          <div className="rounded-xl border border-emerald-500/35 bg-emerald-500/10 px-3 py-2 text-emerald-600 dark:text-emerald-300">
            {notice}
          </div>
        )}
        {error && (
          <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-rose-500 dark:text-rose-300">
            {error}
          </div>
        )}

        {/* Search + Status Pills + Category Filter */}
        <div className="flex flex-col sm:flex-row gap-2">
          <div className="relative flex-1">
            <Search className="w-4 h-4 text-slate-400 absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder={`Search ${skills.length} skills by name, description, or category...`}
              className="w-full pl-9 pr-3 py-2 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
            />
          </div>
          <select
            value={categoryFilter}
            onChange={(e) => setCategoryFilter(e.target.value)}
            className="px-3 py-2 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
          >
            {categories.map((cat) => (
              <option key={cat} value={cat}>
                {cat === 'all' ? 'All Categories' : cat}
              </option>
            ))}
          </select>
        </div>

        <div className="flex flex-wrap gap-1.5">
          {(
            [
              ['all', `All (${skills.length})`],
              ['active', `Active (${activeCount})`],
              ['builtin', 'Built-in'],
              ['pinned', 'Pinned'],
              ['off', 'Off'],
            ] as const
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              onClick={() => setStatusFilter(key)}
              className={`px-2.5 py-1 rounded-lg text-[11px] font-medium cursor-pointer border ${
                statusFilter === key
                  ? 'border-indigo-500 bg-indigo-500/15 text-indigo-600 dark:text-indigo-300'
                  : 'border-slate-200 dark:border-slate-800 text-slate-500 hover:border-slate-400'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-2 gap-3.5">
          {/* Skills list */}
          <div className="space-y-2 max-h-[44dvh] overflow-y-auto pr-1">
            {loading ? (
              <div className="py-10 flex items-center justify-center gap-2 text-slate-500">
                <Loader2 className="w-4 h-4 animate-spin" /> Loading skills...
              </div>
            ) : filtered.length === 0 ? (
              <div className="py-10 text-center text-slate-500">No matching skills found.</div>
            ) : (
              filtered.map((s) => {
                const badge = activationBadge(s.activation_state);
                const isPinnedOn = s.activation_state === 'pinned_on';
                const isPinnedOff = s.activation_state === 'pinned_off';
                return (
                  <div
                    key={`${s.source}:${s.name}`}
                    className={`rounded-xl border p-3 transition ${
                      selectedName === s.name
                        ? 'border-indigo-500 bg-indigo-500/5'
                        : 'border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/60'
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <button
                        type="button"
                        onClick={() => inspectSkill(s.name)}
                        className="flex-1 min-w-0 text-left cursor-pointer"
                      >
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <span className="font-mono font-semibold text-slate-900 dark:text-white">
                            {s.name}
                          </span>
                          <span className={`px-1.5 py-0.5 rounded text-[10px] font-medium ${badge.cls}`}>
                            {badge.label}
                          </span>
                          {s.category && s.category !== 'Built-in' && (
                            <span className="px-1.5 py-0.5 rounded bg-slate-200/70 dark:bg-slate-800 text-[10px] text-slate-600 dark:text-slate-300">
                              {s.category}
                            </span>
                          )}
                          {s.has_scripts && (
                            <span
                              className="px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-600 dark:text-amber-300 text-[10px] flex items-center gap-0.5"
                              title="Runnable via run_skill_script (HITL-gated)"
                            >
                              <Terminal className="w-2.5 h-2.5" /> scripts
                            </span>
                          )}
                          {s.has_references && (
                            <span className="px-1.5 py-0.5 rounded bg-sky-500/15 text-sky-600 dark:text-sky-300 text-[10px] flex items-center gap-0.5">
                              <FileText className="w-2.5 h-2.5" /> refs
                            </span>
                          )}
                        </div>
                        <p className="text-[11px] text-slate-500 dark:text-slate-400 mt-1 line-clamp-2">
                          {s.description}
                        </p>
                      </button>

                      <div className="flex items-center gap-1 shrink-0">
                        <button
                          type="button"
                          onClick={() => {
                            onInsertSkillCommand(s.name);
                            onClose();
                          }}
                          className="px-2 py-1 rounded-lg border border-indigo-500/35 text-indigo-600 dark:text-indigo-300 hover:bg-indigo-500/10 text-[10px] font-medium cursor-pointer"
                          title={`Insert /skill ${s.name} into composer`}
                        >
                          Use
                        </button>
                        <button
                          type="button"
                          onClick={() => handlePinSkill(s.name, isPinnedOn ? 'auto' : 'on')}
                          className={`px-1.5 py-1 rounded-lg text-[10px] font-semibold cursor-pointer ${
                            isPinnedOn
                              ? 'bg-sky-500/25 text-sky-600 dark:text-sky-200'
                              : 'bg-slate-200 dark:bg-slate-800 text-slate-500 hover:text-slate-800 dark:hover:text-white'
                          }`}
                          title={isPinnedOn ? 'Reset to Auto' : 'Pin ON for this session'}
                        >
                          ON
                        </button>
                        <button
                          type="button"
                          onClick={() => handlePinSkill(s.name, isPinnedOff ? 'auto' : 'off')}
                          className={`px-1.5 py-1 rounded-lg text-[10px] font-semibold cursor-pointer ${
                            isPinnedOff
                              ? 'bg-rose-500/25 text-rose-600 dark:text-rose-200'
                              : 'bg-slate-200 dark:bg-slate-800 text-slate-500 hover:text-slate-800 dark:hover:text-white'
                          }`}
                          title={isPinnedOff ? 'Reset to Auto' : 'Pin OFF for this session'}
                        >
                          OFF
                        </button>
                        {s.source === 'global' && (
                          <button
                            type="button"
                            onClick={() => handleDelete(s.name)}
                            className="p-1.5 rounded-lg text-slate-400 hover:text-rose-500 hover:bg-rose-500/10 cursor-pointer"
                            title="Delete skill"
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                          </button>
                        )}
                      </div>
                    </div>
                  </div>
                );
              })
            )}
          </div>

          {/* Skill Detail Inspector */}
          <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/70 p-3.5 max-h-[44dvh] overflow-y-auto">
            {loadingDetail ? (
              <div className="py-10 flex items-center justify-center gap-2 text-slate-500">
                <Loader2 className="w-4 h-4 animate-spin" /> Loading SKILL.md...
              </div>
            ) : !detail ? (
              <div className="py-10 text-center text-slate-500">
                Select any skill on the left to preview its instructions, references, and scripts.
              </div>
            ) : (
              <div className="space-y-3">
                <div>
                  <div className="font-mono font-semibold text-sm text-indigo-600 dark:text-indigo-300">
                    {detail.summary.name}
                  </div>
                  <div className="text-[11px] text-slate-500 font-mono truncate">
                    {detail.summary.path}
                  </div>
                </div>
                {detail.references.length > 0 && (
                  <div className="text-[11px]">
                    <span className="font-semibold text-slate-500">References: </span>
                    <span className="font-mono text-sky-500">{detail.references.join(', ')}</span>
                  </div>
                )}
                {detail.scripts.length > 0 && (
                  <div className="text-[11px] text-amber-500">
                    <span className="font-semibold">Scripts (via run_skill_script): </span>
                    <span className="font-mono">{detail.scripts.join(', ')}</span>
                  </div>
                )}
                <pre className="whitespace-pre-wrap font-mono text-[11px] leading-relaxed text-slate-700 dark:text-slate-300 border-t border-slate-200 dark:border-slate-800 pt-2.5">
                  {detail.body}
                </pre>
              </div>
            )}
          </div>
        </div>
      </div>
    </SimpleModalShell>
  );
}

/* ============================================================================
 * 2. Active Devices, Running Sessions & Local Lock Master Control Modal
 * ========================================================================== */
export function DevicesModal({
  currentClientId,
  onClose,
  onSelectSession,
  onRefreshMainState,
}: {
  currentClientId: string;
  onClose: () => void;
  onSelectSession: (sessionId: string) => void;
  onRefreshMainState: () => void;
}) {
  const [snap, setSnap] = useState<PresenceSnapshot | null>(null);
  const [loading, setLoading] = useState(true);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function refresh() {
    try {
      const res = await api.getPresence();
      setSnap(res.presence);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to fetch device presence');
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    refresh();
    const timer = window.setInterval(refresh, 3000);
    return () => window.clearInterval(timer);
  }, []);

  async function handleStopSession(sessionId: string) {
    setBusyAction(`stop:${sessionId}`);
    try {
      await api.interruptRun(sessionId);
      await refresh();
      onRefreshMainState();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to stop session');
    } finally {
      setBusyAction(null);
    }
  }

  async function handleReleaseLock() {
    setBusyAction('release');
    try {
      await api.releaseLocalLock();
      await refresh();
      onRefreshMainState();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to release lock');
    } finally {
      setBusyAction(null);
    }
  }

  async function handleForceStopLocal() {
    if (
      !window.confirm(
        'Interrupt the session currently using the local GPU model and release the local lock?'
      )
    ) {
      return;
    }
    setBusyAction('force-stop');
    try {
      await api.forceStopLocalLock();
      await refresh();
      onRefreshMainState();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Force stop failed');
    } finally {
      setBusyAction(null);
    }
  }

  return (
    <SimpleModalShell
      title="Active Devices & Local Model Lock"
      subtitle="Live multi-device visibility across localhost and Tailscale"
      icon={<MonitorSmartphone className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      <div className="space-y-4 text-xs">
        {error && (
          <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-rose-400">
            {error}
          </div>
        )}

        {loading || !snap ? (
          <div className="py-10 flex items-center justify-center gap-2 text-slate-500">
            <Loader2 className="w-4 h-4 animate-spin" /> Checking connected devices…
          </div>
        ) : (
          <>
            {/* Local GPU Model Lock Card */}
            <div
              className={`rounded-xl border p-3.5 space-y-2.5 ${
                snap.local_lock
                  ? 'border-amber-500/40 bg-amber-500/10'
                  : 'border-emerald-500/30 bg-emerald-500/5'
              }`}
            >
              <div className="flex items-center justify-between flex-wrap gap-2">
                <div className="flex items-center gap-2 font-semibold">
                  <Cpu className="w-4 h-4 text-amber-500" />
                  <span>
                    Local GPU Model Lock:{' '}
                    {snap.local_lock
                      ? snap.local_lock.state === 'running'
                        ? 'BUSY (Active Run)'
                        : snap.local_lock.state === 'grace_period'
                          ? `GRACE WINDOW (${snap.local_lock.grace_remaining_secs ?? 0}s left)`
                          : 'HELD (Strict Tab Lock)'
                      : 'FREE'}
                  </span>
                </div>
                <span className="text-[11px] text-slate-500">
                  Policy:{' '}
                  {snap.local_lock_policy === 'strict_tab_lock'
                    ? 'Strict Tab Lock'
                    : `Active Run + ${snap.local_lock_grace_secs}s Grace`}
                </span>
              </div>

              {snap.local_lock ? (
                <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
                  <div className="space-y-0.5 text-slate-700 dark:text-slate-300">
                    <div>
                      Holder: <strong>{snap.local_lock.device_label}</strong> · Session{' '}
                      <code className="font-mono">{snap.local_lock.session_title}</code>
                    </div>
                    <div className="text-[11px] text-slate-500">
                      {PROVIDER_META[snap.local_lock.provider].short} ·{' '}
                      <span className="font-mono">{snap.local_lock.model}</span> · held for{' '}
                      {snap.local_lock.running_for_secs}s
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-2 shrink-0">
                    <button
                      type="button"
                      disabled={busyAction !== null}
                      onClick={handleReleaseLock}
                      className="min-h-9 px-3 rounded-xl border border-amber-500/40 bg-white dark:bg-slate-950 hover:bg-amber-500/15 text-amber-700 dark:text-amber-300 font-medium flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
                    >
                      <Unlock className="w-3.5 h-3.5" />
                      Release Lock
                    </button>
                    <button
                      type="button"
                      disabled={busyAction !== null}
                      onClick={handleForceStopLocal}
                      className="min-h-9 px-3 rounded-xl bg-rose-600 hover:bg-rose-500 text-white font-semibold flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
                    >
                      <Square className="w-3.5 h-3.5 fill-current" />
                      Force Stop Local Agent
                    </button>
                  </div>
                </div>
              ) : (
                <p className="text-[11px] text-slate-500">
                  No local GPU model is locked. Cloud providers (Gemini, OpenRouter) always run
                  concurrently without taking this lock.
                </p>
              )}
            </div>

            {/* Running Sessions */}
            <section className="space-y-2">
              <div className="flex items-center justify-between">
                <h3 className="font-semibold text-slate-700 dark:text-slate-200">
                  Running Sessions ({snap.running_sessions.length})
                </h3>
                <button
                  type="button"
                  onClick={refresh}
                  className="text-[11px] text-indigo-500 hover:underline flex items-center gap-1 cursor-pointer"
                >
                  <RefreshCw className="w-3 h-3" /> Refresh
                </button>
              </div>
              {snap.running_sessions.length === 0 ? (
                <div className="rounded-xl border border-dashed border-slate-300 dark:border-slate-800 p-4 text-center text-slate-500">
                  No agent runs are currently executing.
                </div>
              ) : (
                <div className="space-y-2">
                  {snap.running_sessions.map((rs) => (
                    <div
                      key={rs.session_id}
                      className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/60 p-3 flex flex-col sm:flex-row sm:items-center justify-between gap-2.5"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className="font-semibold text-slate-900 dark:text-white truncate">
                            {rs.session_title}
                          </span>
                          <span className="px-1.5 py-0.5 rounded bg-indigo-500/15 text-indigo-500 text-[10px] font-medium">
                            {rs.assistant_mode === 'deep' ? 'Deep' : 'Light'}
                          </span>
                          <span className="px-1.5 py-0.5 rounded bg-slate-200 dark:bg-slate-800 text-[10px] font-mono">
                            {PROVIDER_META[rs.provider].short} · {rs.model}
                          </span>
                          {rs.awaiting_hitl && (
                            <span className="px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-500 text-[10px] font-semibold">
                              Awaiting Approval
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-3 text-[11px] text-slate-500">
                          <span className="flex items-center gap-1 truncate font-mono">
                            <FolderOpen className="w-3 h-3 shrink-0" />
                            {rs.workspace_root}
                          </span>
                          <span className="flex items-center gap-1 shrink-0">
                            <Clock className="w-3 h-3" /> {rs.elapsed_secs}s
                          </span>
                        </div>
                      </div>
                      <div className="flex items-center gap-2 shrink-0">
                        <button
                          type="button"
                          onClick={() => {
                            onSelectSession(rs.session_id);
                            onClose();
                          }}
                          className="min-h-8 px-2.5 rounded-lg border border-slate-300 dark:border-slate-700 hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer"
                        >
                          Open
                        </button>
                        <button
                          type="button"
                          disabled={busyAction !== null}
                          onClick={() => handleStopSession(rs.session_id)}
                          className="min-h-8 px-2.5 rounded-lg bg-rose-600 hover:bg-rose-500 text-white font-medium flex items-center gap-1 cursor-pointer disabled:opacity-50"
                        >
                          <Square className="w-3 h-3 fill-current" /> Stop
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>

            {/* Connected Devices */}
            <section className="space-y-2">
              <h3 className="font-semibold text-slate-700 dark:text-slate-200">
                Connected Browser Tabs / Devices ({snap.devices.length})
              </h3>
              {snap.devices.length === 0 ? (
                <div className="rounded-xl border border-dashed border-slate-300 dark:border-slate-800 p-4 text-center text-slate-500">
                  Only this device is currently connected.
                </div>
              ) : (
                <div className="space-y-1.5">
                  {snap.devices.map((d) => {
                    const isMe = d.client_id === currentClientId;
                    return (
                      <div
                        key={d.client_id}
                        className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/60 px-3 py-2 flex items-center justify-between gap-2 flex-wrap"
                      >
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5 flex-wrap">
                            <span className="font-medium text-slate-800 dark:text-slate-100">
                              {d.device_label}
                            </span>
                            {isMe && (
                              <span className="px-1.5 py-0.5 rounded bg-indigo-500/20 text-indigo-500 text-[10px] font-semibold">
                                This Tab
                              </span>
                            )}
                            {d.holds_local_lock && (
                              <span className="px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-500 text-[10px] font-semibold">
                                Local Lock
                              </span>
                            )}
                          </div>
                          <div className="text-[11px] text-slate-500">
                            Session: <span className="font-mono">{d.session_title}</span> ·{' '}
                            {d.session_status} · seen {d.last_seen_secs_ago}s ago
                          </div>
                        </div>
                        {d.session_status !== 'Idle' && (
                          <button
                            type="button"
                            disabled={busyAction !== null}
                            onClick={() => handleStopSession(d.session_id)}
                            className="px-2.5 py-1 rounded-lg bg-rose-600/90 hover:bg-rose-500 text-white text-[11px] font-medium cursor-pointer"
                          >
                            Stop
                          </button>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          </>
        )}
      </div>
    </SimpleModalShell>
  );
}

/* ============================================================================
 * 3. Friendly HTTP 409 Local Model Busy Conflict Modal
 * ========================================================================== */
export function LocalBusyModal({
  conflict,
  onClose,
  onSwitchCloud,
  onRetry,
  onForceReleaseAndRetry,
}: {
  conflict: LocalLockConflict;
  onClose: () => void;
  onSwitchCloud: (provider: ProviderKind) => Promise<void>;
  onRetry: () => void;
  onForceReleaseAndRetry: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  return (
    <SimpleModalShell
      title="Local GPU Model Currently Busy"
      subtitle="Only one local model run can use GPU/VRAM at a time"
      icon={<AlertTriangle className="w-4 h-4 text-amber-500" />}
      onClose={onClose}
    >
      <div className="space-y-4 text-xs">
        {err && (
          <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 p-2.5 text-rose-400">
            {err}
          </div>
        )}
        <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 p-3.5 space-y-1.5 text-slate-800 dark:text-slate-200">
          <p className="font-semibold">
            {PROVIDER_META[conflict.provider].short} ({conflict.model}) is in use by{' '}
            <span className="text-amber-600 dark:text-amber-300">{conflict.device_label}</span>
          </p>
          <p className="text-slate-600 dark:text-slate-300">
            Session: <code className="font-mono">{conflict.session_title}</code> · Status:{' '}
            <strong>
              {conflict.state === 'running'
                ? `Running (${conflict.running_for_secs}s)`
                : conflict.state === 'grace_period'
                  ? `Grace window (${conflict.grace_remaining_secs ?? 0}s remaining)`
                  : 'Held by active tab'}
            </strong>
          </p>
        </div>

        <p className="text-slate-600 dark:text-slate-400 leading-relaxed">
          You can switch <strong>only this chat</strong> to a cloud model right now without
          interrupting the other device, wait for it to finish, or release the local lock.
        </p>

        <div className="flex flex-col gap-2">
          <button
            type="button"
            disabled={busy}
            onClick={async () => {
              setBusy(true);
              setErr(null);
              try {
                await onSwitchCloud('gemini');
              } catch (e) {
                setErr(e instanceof Error ? e.message : 'Failed to switch to Gemini');
              } finally {
                setBusy(false);
              }
            }}
            className="min-h-11 px-4 rounded-xl bg-indigo-600 hover:bg-indigo-500 text-white font-semibold flex items-center justify-center gap-2 cursor-pointer disabled:opacity-50"
          >
            <Cloud className="w-4 h-4" />
            Switch this chat to Google Gemini (Cloud) &amp; Send
          </button>

          <button
            type="button"
            disabled={busy}
            onClick={async () => {
              setBusy(true);
              setErr(null);
              try {
                await onSwitchCloud('openrouter');
              } catch (e) {
                setErr(e instanceof Error ? e.message : 'Failed to switch to OpenRouter');
              } finally {
                setBusy(false);
              }
            }}
            className="min-h-10 px-4 rounded-xl border border-indigo-500/40 bg-indigo-500/10 hover:bg-indigo-500/20 text-indigo-600 dark:text-indigo-300 font-medium flex items-center justify-center gap-2 cursor-pointer disabled:opacity-50"
          >
            <Sparkles className="w-4 h-4" />
            Switch this chat to OpenRouter (Cloud) &amp; Send
          </button>

          <div className="grid grid-cols-2 gap-2 pt-1">
            <button
              type="button"
              disabled={busy}
              onClick={onRetry}
              className="min-h-10 px-3 rounded-xl border border-slate-300 dark:border-slate-700 hover:bg-slate-100 dark:hover:bg-slate-800 font-medium flex items-center justify-center gap-1.5 cursor-pointer"
            >
              <RefreshCw className="w-3.5 h-3.5" />
              Wait / Retry
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={async () => {
                setBusy(true);
                setErr(null);
                try {
                  await onForceReleaseAndRetry();
                } catch (e) {
                  setErr(e instanceof Error ? e.message : 'Failed to release lock');
                } finally {
                  setBusy(false);
                }
              }}
              className="min-h-10 px-3 rounded-xl border border-rose-500/40 text-rose-500 hover:bg-rose-500/10 font-medium flex items-center justify-center gap-1.5 cursor-pointer disabled:opacity-50"
            >
              <Unlock className="w-3.5 h-3.5" />
              Force Release Lock
            </button>
          </div>
        </div>
      </div>
    </SimpleModalShell>
  );
}

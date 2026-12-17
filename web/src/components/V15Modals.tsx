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
  type LocalLockConflict,
  type PresenceSnapshot,
  type ProviderKind,
  type SkillDetail,
  type SkillSummary,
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

/* ============================================================================
 * 1. Local Agent Skills Manager Modal (`agentskills.io` SKILL.md + GitHub Packs)
 * ========================================================================== */
export function SkillsModal({
  sessionId,
  onClose,
  onInsertSkillCommand,
  onSkillsChanged,
}: {
  sessionId: string;
  onClose: () => void;
  onInsertSkillCommand: (skillName: string) => void;
  onSkillsChanged: () => void;
}) {
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [skillsDir, setSkillsDir] = useState('');
  const [loading, setLoading] = useState(true);
  const [filter, setFilter] = useState('');
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [detail, setDetail] = useState<SkillDetail | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);

  const [importSrc, setImportSrc] = useState('');
  const [importing, setImporting] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function loadSkills() {
    setLoading(true);
    setError(null);
    try {
      const res = await api.listSkills(sessionId);
      setSkills(res.skills);
      setSkillsDir(res.skills_dir);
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

  async function handleToggle(s: SkillSummary) {
    setError(null);
    try {
      const res = await api.toggleSkill(s.name, !s.enabled, sessionId);
      setSkills(res.skills);
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Toggle failed');
    }
  }

  async function handleDelete(name: string) {
    if (!window.confirm(`Delete imported skill "${name}" from your skills folder?`)) return;
    setError(null);
    try {
      const res = await api.deleteSkill(name, sessionId);
      setSkills(res.skills);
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
      setSkills(res.skills);
      setImportSrc('');
      const autoMsg =
        res.auto_disabled_count > 0
          ? ` (${res.auto_disabled_count} extras auto-disabled to keep startup prompt compact — toggle any ON below)`
          : '';
      setNotice(`Imported ${res.imported_count} skill(s)${autoMsg}`);
      onSkillsChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Import failed');
    } finally {
      setImporting(false);
    }
  }

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return skills;
    return skills.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.source.toLowerCase().includes(q)
    );
  }, [skills, filter]);

  const enabledCount = skills.filter((s) => s.enabled).length;

  return (
    <SimpleModalShell
      title="Local Agent Skills (SKILL.md)"
      subtitle={`${enabledCount}/${skills.length} enabled · Folder: ${skillsDir || '~/.local-agent/skills'}`}
      icon={<BookOpen className="w-4 h-4" />}
      onClose={onClose}
      wide
    >
      <div className="space-y-4 text-xs">
        {/* GitHub / Local Folder Importer */}
        <div className="rounded-xl border border-indigo-500/25 bg-indigo-500/5 p-3 space-y-2.5">
          <div className="flex items-center justify-between flex-wrap gap-2">
            <div className="font-semibold text-indigo-600 dark:text-indigo-300 flex items-center gap-1.5">
              <Download className="w-3.5 h-3.5" />
              Import Skills from GitHub Repo or Local Folder
            </div>
            <div className="flex flex-wrap gap-1.5">
              <button
                type="button"
                disabled={importing}
                onClick={() => handleImport('https://github.com/anthropics/skills')}
                className="px-2 py-1 rounded-lg bg-white/80 dark:bg-slate-900 border border-slate-300 dark:border-slate-700 hover:border-indigo-400 text-[11px] cursor-pointer disabled:opacity-50"
              >
                + anthropics/skills
              </button>
              <button
                type="button"
                disabled={importing}
                onClick={() => handleImport('https://github.com/obra/superpowers')}
                className="px-2 py-1 rounded-lg bg-white/80 dark:bg-slate-900 border border-slate-300 dark:border-slate-700 hover:border-indigo-400 text-[11px] cursor-pointer disabled:opacity-50"
              >
                + obra/superpowers
              </button>
            </div>
          </div>
          <div className="flex flex-col sm:flex-row gap-2">
            <input
              value={importSrc}
              onChange={(e) => setImportSrc(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') handleImport();
              }}
              placeholder="https://github.com/owner/repo  or  C:\path\to\skill-folder"
              className="flex-1 px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 font-mono text-xs"
            />
            <button
              type="button"
              disabled={importing || !importSrc.trim()}
              onClick={() => handleImport()}
              className="min-h-10 px-4 rounded-xl bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white font-semibold flex items-center justify-center gap-1.5 cursor-pointer"
            >
              {importing ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Download className="w-3.5 h-3.5" />}
              {importing ? 'Importing…' : 'Import'}
            </button>
          </div>
          <p className="text-[11px] text-slate-500">
            Supports single skills and large multi-skill packs (`agentskills.io` `SKILL.md` standard).
            Only enabled skills&apos; 1-line descriptions appear in the prompt; full instructions load on demand.
          </p>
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

        {/* Filter + Split View */}
        <div className="relative">
          <Search className="w-4 h-4 text-slate-400 absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="Filter installed skills by name, description, or source..."
            className="w-full pl-9 pr-3 py-2 rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
          />
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-2 gap-3.5">
          {/* Skills list */}
          <div className="space-y-2 max-h-[48dvh] overflow-y-auto pr-1">
            {loading ? (
              <div className="py-10 flex items-center justify-center gap-2 text-slate-500">
                <Loader2 className="w-4 h-4 animate-spin" /> Loading skills...
              </div>
            ) : filtered.length === 0 ? (
              <div className="py-10 text-center text-slate-500">No matching skills found.</div>
            ) : (
              filtered.map((s) => (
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
                        <span className="px-1.5 py-0.5 rounded bg-slate-200 dark:bg-slate-800 text-[10px] text-slate-600 dark:text-slate-300">
                          {s.source}
                        </span>
                        {s.has_scripts && (
                          <span
                            className="px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-600 dark:text-amber-300 text-[10px] flex items-center gap-0.5"
                            title="Contains helper scripts (HITL approval still required to execute)"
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

                    <div className="flex items-center gap-1.5 shrink-0">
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
                        onClick={() => handleToggle(s)}
                        className={`px-2 py-1 rounded-lg text-[10px] font-semibold cursor-pointer ${
                          s.enabled
                            ? 'bg-emerald-500/20 text-emerald-600 dark:text-emerald-300'
                            : 'bg-slate-200 dark:bg-slate-800 text-slate-500'
                        }`}
                      >
                        {s.enabled ? 'ON' : 'OFF'}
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
              ))
            )}
          </div>

          {/* Skill Detail Inspector */}
          <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-950/70 p-3.5 max-h-[48dvh] overflow-y-auto">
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
                    <span className="font-semibold">Scripts (HITL-gated): </span>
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

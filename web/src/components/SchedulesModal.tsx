import { useCallback, useEffect, useState } from 'react';
import {
  X,
  Clock,
  Play,
  Pause,
  Trash2,
  Plus,
  RefreshCw,
  ShieldCheck,
  ShieldAlert,
  ChevronDown,
  ChevronRight,
  ExternalLink,
} from 'lucide-react';
import { api } from '../api';
import type { ScheduleRecord, ScheduleRunRecord } from '../types';

interface SchedulesModalProps {
  open: boolean;
  onClose: () => void;
  onOpenSession: (sessionId: string) => void;
}

const CRON_PRESETS = [
  { label: 'Every Morning (8:00 AM)', kind: 'cron' as const, expr: '0 8 * * *' },
  { label: 'Weekdays (9:00 AM)', kind: 'cron' as const, expr: '0 9 * * 1-5' },
  { label: 'Every Hour', kind: 'cron' as const, expr: '0 * * * *' },
  { label: 'Every 30 Minutes', kind: 'cron' as const, expr: '*/30 * * * *' },
  { label: 'One-Time (In 5 Min)', kind: 'once' as const, expr: '' },
];

export function SchedulesModal({ open, onClose, onOpenSession }: SchedulesModalProps) {
  const [schedules, setSchedules] = useState<ScheduleRecord[]>([]);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [expandedRuns, setExpandedRuns] = useState<Record<string, ScheduleRunRecord[]>>({});

  // Create form state
  const [name, setName] = useState('');
  const [prompt, setPrompt] = useState('');
  const [triggerKind, setTriggerKind] = useState<'cron' | 'once'>('cron');
  const [cronExpr, setCronExpr] = useState('0 8 * * *');
  const [onceMinutes, setOnceMinutes] = useState(5);
  const [assistantMode, setAssistantMode] = useState<'light' | 'deep'>('light');
  const [webEnabled, setWebEnabled] = useState(true);
  const [allowWrites, setAllowWrites] = useState(false);
  const [creating, setCreating] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const res = await api.listSchedules();
      setSchedules(res.schedules);
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Failed to load schedules');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (open) load();
  }, [open, load]);

  if (!open) return null;

  async function handleCreate() {
    if (!prompt.trim()) return;
    setCreating(true);
    setErr(null);
    try {
      const runAtUtc =
        triggerKind === 'once'
          ? new Date(Date.now() + Math.max(1, onceMinutes) * 60_000).toISOString()
          : undefined;
      await api.createSchedule({
        name: name.trim() || prompt.trim().slice(0, 44),
        prompt: prompt.trim(),
        trigger_kind: triggerKind,
        cron_expr: triggerKind === 'cron' ? cronExpr.trim() : '',
        run_at_utc: runAtUtc,
        assistant_mode: assistantMode,
        web_enabled: webEnabled,
        allow_writes: allowWrites,
      });
      setName('');
      setPrompt('');
      await load();
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Failed to create schedule');
    } finally {
      setCreating(false);
    }
  }

  async function toggleRuns(id: string) {
    if (expandedRuns[id]) {
      setExpandedRuns((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
      return;
    }
    try {
      const res = await api.listScheduleRuns(id);
      setExpandedRuns((prev) => ({ ...prev, [id]: res.runs }));
    } catch {
      // ignore
    }
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/65 backdrop-blur-xs p-3 sm:p-6">
      <div className="w-full max-w-3xl max-h-[90dvh] rounded-2xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-slate-950 flex flex-col shadow-2xl overflow-hidden">
        <div className="px-4 py-3 border-b border-slate-200 dark:border-slate-800 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Clock className="w-4 h-4 text-indigo-500" />
            <h2 className="font-semibold text-sm text-slate-900 dark:text-white">
              24/7 Scheduled Automations
            </h2>
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={load}
              className="p-1.5 rounded-lg hover:bg-slate-200/70 dark:hover:bg-slate-800 text-slate-500 cursor-pointer"
              title="Refresh"
            >
              <RefreshCw className={`w-4 h-4 ${loading ? 'animate-spin' : ''}`} />
            </button>
            <button
              type="button"
              onClick={onClose}
              className="p-1.5 rounded-lg hover:bg-slate-200/70 dark:hover:bg-slate-800 text-slate-500 cursor-pointer"
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-5">
          {err && (
            <div className="rounded-xl bg-rose-500/10 border border-rose-500/30 px-3 py-2 text-xs text-rose-500">
              {err}
            </div>
          )}

          {/* Create form */}
          <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-900/60 p-3.5 space-y-3">
            <div className="text-xs font-semibold text-slate-700 dark:text-slate-200">
              New Automation
            </div>
            <div className="flex flex-wrap gap-1.5">
              {CRON_PRESETS.map((p) => (
                <button
                  key={p.label}
                  type="button"
                  onClick={() => {
                    setTriggerKind(p.kind);
                    if (p.kind === 'cron') setCronExpr(p.expr);
                    else setOnceMinutes(5);
                  }}
                  className="px-2 py-1 rounded-lg bg-white dark:bg-slate-950 border border-slate-200 dark:border-slate-700 text-[11px] text-slate-700 dark:text-slate-300 hover:border-indigo-400 cursor-pointer"
                >
                  {p.label}
                </button>
              ))}
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="Name (e.g. Morning Tech Briefing)"
                className="px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs text-slate-900 dark:text-white"
              />
              {triggerKind === 'cron' ? (
                <input
                  value={cronExpr}
                  onChange={(e) => setCronExpr(e.target.value)}
                  placeholder="5-field cron (e.g. 0 8 * * *)"
                  className="px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs font-mono text-slate-900 dark:text-white"
                />
              ) : (
                <div className="flex items-center gap-2">
                  <span className="text-xs text-slate-500">Run in</span>
                  <input
                    type="number"
                    min={1}
                    max={10080}
                    value={onceMinutes}
                    onChange={(e) => setOnceMinutes(Number(e.target.value) || 1)}
                    className="w-20 px-2.5 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs text-slate-900 dark:text-white"
                  />
                  <span className="text-xs text-slate-500">minutes</span>
                </div>
              )}
            </div>
            <textarea
              rows={2}
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              placeholder="What should Local Agent run automatically?"
              className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs text-slate-900 dark:text-white"
            />
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex flex-wrap items-center gap-3 text-slate-600 dark:text-slate-300">
                <label className="inline-flex items-center gap-1.5 cursor-pointer">
                  <span>Mode:</span>
                  <select
                    value={assistantMode}
                    onChange={(e) => setAssistantMode(e.target.value as 'light' | 'deep')}
                    className="px-2 py-1 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs"
                  >
                    <option value="light">Light</option>
                    <option value="deep">Deep</option>
                  </select>
                </label>
                <label className="inline-flex items-center gap-1.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={webEnabled}
                    onChange={(e) => setWebEnabled(e.target.checked)}
                  />
                  Web Search
                </label>
                <label
                  className="inline-flex items-center gap-1.5 cursor-pointer text-amber-600 dark:text-amber-300"
                  title="Read-only by default so unattended schedules stay safe"
                >
                  <input
                    type="checkbox"
                    checked={allowWrites}
                    onChange={(e) => setAllowWrites(e.target.checked)}
                  />
                  Allow file writes / shell
                </label>
              </div>
              <button
                type="button"
                disabled={creating || !prompt.trim()}
                onClick={handleCreate}
                className="px-3.5 py-2 rounded-xl bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white text-xs font-semibold inline-flex items-center gap-1.5 cursor-pointer"
              >
                <Plus className="w-3.5 h-3.5" />
                Add Schedule
              </button>
            </div>
          </div>

          {/* Existing schedules */}
          <div className="space-y-2.5">
            {schedules.length === 0 ? (
              <div className="text-center py-6 text-xs text-slate-500">
                No scheduled automations yet. Local GPU jobs wait politely when you are actively
                chatting; cloud schedules run immediately.
              </div>
            ) : (
              schedules.map((s) => (
                <div
                  key={s.id}
                  className="rounded-xl border border-slate-200 dark:border-slate-800 p-3.5 space-y-2"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="font-semibold text-sm text-slate-900 dark:text-white">
                          {s.name}
                        </span>
                        <span className="px-1.5 py-0.5 rounded bg-slate-200/70 dark:bg-slate-800 font-mono text-[10px]">
                          {s.trigger_kind === 'cron' ? s.cron_expr : 'one-shot'}
                        </span>
                        <span
                          className={`px-1.5 py-0.5 rounded text-[10px] font-medium inline-flex items-center gap-1 ${
                            s.allow_writes
                              ? 'bg-amber-500/15 text-amber-600 dark:text-amber-300'
                              : 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300'
                          }`}
                        >
                          {s.allow_writes ? (
                            <>
                              <ShieldAlert className="w-3 h-3" /> Writes Allowed
                            </>
                          ) : (
                            <>
                              <ShieldCheck className="w-3 h-3" /> Read-Only Safe
                            </>
                          )}
                        </span>
                      </div>
                      <p className="mt-1 text-xs text-slate-600 dark:text-slate-300 line-clamp-2">
                        {s.prompt}
                      </p>
                      <div className="mt-1 text-[11px] text-slate-400 flex flex-wrap gap-3">
                        <span>Runs: {s.run_count}</span>
                        <span>Status: {s.last_status}</span>
                        {s.next_run_at && (
                          <span>Next: {new Date(s.next_run_at).toLocaleString()}</span>
                        )}
                      </div>
                    </div>
                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        onClick={async () => {
                          await api.runScheduleNow(s.id);
                          setTimeout(load, 800);
                        }}
                        className="px-2 py-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white text-[11px] font-medium inline-flex items-center gap-1 cursor-pointer"
                        title="Run right now"
                      >
                        <Play className="w-3 h-3" /> Run
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          await api.patchSchedule(s.id, { enabled: !s.enabled });
                          await load();
                        }}
                        className="p-1.5 rounded-lg border border-slate-300 dark:border-slate-700 text-slate-600 dark:text-slate-300 cursor-pointer"
                        title={s.enabled ? 'Pause schedule' : 'Resume schedule'}
                      >
                        {s.enabled ? <Pause className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          await api.deleteSchedule(s.id);
                          await load();
                        }}
                        className="p-1.5 rounded-lg text-slate-400 hover:text-rose-500 hover:bg-rose-500/10 cursor-pointer"
                        title="Delete schedule"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  </div>

                  {s.last_summary && (
                    <div className="text-[11px] text-slate-500 bg-slate-50 dark:bg-slate-900 rounded-lg px-2.5 py-1.5 line-clamp-2">
                      Last result: {s.last_summary}
                    </div>
                  )}

                  <button
                    type="button"
                    onClick={() => toggleRuns(s.id)}
                    className="inline-flex items-center gap-1 text-[11px] text-indigo-500 hover:underline cursor-pointer"
                  >
                    {expandedRuns[s.id] ? (
                      <ChevronDown className="w-3.5 h-3.5" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5" />
                    )}
                    Run History
                  </button>

                  {expandedRuns[s.id] && (
                    <div className="space-y-1 pt-1">
                      {expandedRuns[s.id].length === 0 ? (
                        <div className="text-[11px] text-slate-400">No runs recorded yet.</div>
                      ) : (
                        expandedRuns[s.id].map((r) => (
                          <div
                            key={r.id}
                            className="flex items-center justify-between gap-2 text-[11px] bg-slate-50 dark:bg-slate-900 rounded-lg px-2.5 py-1.5"
                          >
                            <div className="min-w-0">
                              <span className="font-mono text-slate-400">
                                {new Date(r.started_at).toLocaleString()}
                              </span>{' '}
                              <span
                                className={
                                  r.status === 'ok'
                                    ? 'text-emerald-500 font-medium'
                                    : 'text-amber-500 font-medium'
                                }
                              >
                                [{r.status}]
                              </span>{' '}
                              <span className="text-slate-600 dark:text-slate-300 truncate">
                                {r.summary}
                              </span>
                            </div>
                            <button
                              type="button"
                              onClick={() => {
                                onOpenSession(r.session_id);
                                onClose();
                              }}
                              className="inline-flex items-center gap-1 text-indigo-500 hover:underline shrink-0 cursor-pointer"
                            >
                              Open <ExternalLink className="w-3 h-3" />
                            </button>
                          </div>
                        ))
                      )}
                    </div>
                  )}
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

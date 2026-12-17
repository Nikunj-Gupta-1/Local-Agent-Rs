import {
  CheckCircle2,
  Circle,
  CircleDot,
  XCircle,
  FileCode2,
  Lightbulb,
  StickyNote,
  ClipboardCheck,
  Target,
  Pin,
  ScrollText,
  BookMarked,
  X,
} from 'lucide-react';
import type { ScratchpadSnapshot, SubtaskStatus } from '../types';

interface InspectorDrawerProps {
  scratchpad: ScratchpadSnapshot;
  onPreviewFile: (path: string) => void;
  onClose?: () => void;
}

function StatusIcon({ status }: { status: SubtaskStatus }) {
  switch (status) {
    case 'done':
      return <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0 mt-0.5" />;
    case 'running':
      return <CircleDot className="w-3.5 h-3.5 text-sky-400 animate-pulse shrink-0 mt-0.5" />;
    case 'failed':
      return <XCircle className="w-3.5 h-3.5 text-rose-400 shrink-0 mt-0.5" />;
    default:
      return <Circle className="w-3.5 h-3.5 text-slate-500 shrink-0 mt-0.5" />;
  }
}

export function InspectorDrawer({
  scratchpad,
  onPreviewFile,
  onClose,
}: InspectorDrawerProps) {
  const isEmpty =
    !scratchpad.goal &&
    !scratchpad.rolling_summary &&
    !scratchpad.continuity_ledger &&
    (scratchpad.pinned_facts?.length ?? 0) === 0 &&
    scratchpad.plan.length === 0 &&
    scratchpad.files.length === 0 &&
    scratchpad.discoveries.length === 0 &&
    scratchpad.notes.length === 0 &&
    scratchpad.evidence.length === 0;

  return (
    <div className="h-full flex flex-col bg-slate-50 dark:bg-slate-900/95 border-l border-slate-200 dark:border-slate-800/90">
      <div className="px-4 py-3 border-b border-slate-200 dark:border-slate-800/90 flex items-center justify-between">
        <div>
          <h2 className="text-xs font-semibold uppercase tracking-wider text-slate-700 dark:text-slate-200">
            Live Inspector
          </h2>
          <p className="text-[11px] text-slate-500">Scratchpad, DAG &amp; Evidence</p>
        </div>
        {onClose && (
          <button
            type="button"
            onClick={onClose}
            className="p-2 rounded-lg hover:bg-slate-200 dark:hover:bg-slate-800 text-slate-400 hover:text-slate-700 dark:hover:text-white cursor-pointer"
            aria-label="Close inspector"
          >
            <X className="w-4 h-4" />
          </button>
        )}
      </div>

      <div className="flex-1 overflow-y-auto p-3.5 space-y-4 text-xs">
        {isEmpty && (
          <div className="rounded-xl border border-dashed border-slate-300 dark:border-slate-800 p-5 text-center text-slate-500">
            Active goal, live subtask DAG, touched files, discoveries, and grounded tool evidence
            appear here in real time as the agent works.
          </div>
        )}

        {scratchpad.goal && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <Target className="w-3.5 h-3.5 text-indigo-400" />
              Goal
            </h3>
            <div className="rounded-xl bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2.5 text-slate-700 dark:text-slate-200 leading-relaxed">
              {scratchpad.goal}
            </div>
          </section>
        )}

        {scratchpad.pinned_facts && scratchpad.pinned_facts.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <Pin className="w-3.5 h-3.5 text-rose-400" />
              Pinned Facts ({scratchpad.pinned_facts.length})
            </h3>
            <ul className="space-y-1">
              {scratchpad.pinned_facts.map((fact, idx) => (
                <li
                  key={idx}
                  className="rounded-lg bg-rose-500/5 dark:bg-rose-950/25 border border-rose-500/20 p-2 text-slate-700 dark:text-slate-200 leading-relaxed"
                >
                  {fact}
                </li>
              ))}
            </ul>
          </section>
        )}

        {scratchpad.rolling_summary && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <ScrollText className="w-3.5 h-3.5 text-teal-400" />
              Rolling Summary
            </h3>
            <div className="rounded-xl bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2.5 text-slate-700 dark:text-slate-200 leading-relaxed whitespace-pre-wrap">
              {scratchpad.rolling_summary}
            </div>
          </section>
        )}

        {scratchpad.continuity_ledger && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <BookMarked className="w-3.5 h-3.5 text-amber-400" />
              Continuity Ledger
            </h3>
            <div className="rounded-xl bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2.5 text-slate-700 dark:text-slate-200 leading-relaxed whitespace-pre-wrap">
              {scratchpad.continuity_ledger}
            </div>
          </section>
        )}

        {scratchpad.plan.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="font-semibold text-slate-600 dark:text-slate-300">
              Plan Subtasks ({scratchpad.plan.filter((s) => s.status === 'done').length}/
              {scratchpad.plan.length})
            </h3>
            <div className="space-y-1.5">
              {scratchpad.plan.map((st) => (
                <div
                  key={st.id}
                  className="rounded-xl bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2.5 flex items-start gap-2"
                >
                  <StatusIcon status={st.status} />
                  <div className="min-w-0">
                    <div className="font-medium text-slate-800 dark:text-slate-100">
                      [{st.id}] {st.title}
                    </div>
                    {st.scope && (
                      <div className="text-[11px] text-slate-500 mt-0.5 line-clamp-2">
                        {st.scope}
                      </div>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}

        {scratchpad.files.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <FileCode2 className="w-3.5 h-3.5 text-sky-400" />
              Modified / Touched Files ({scratchpad.files.length})
            </h3>
            <div className="space-y-1">
              {scratchpad.files.map((f) => (
                <button
                  key={f}
                  type="button"
                  onClick={() => onPreviewFile(f)}
                  className="w-full text-left px-2.5 py-1.5 rounded-lg bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 hover:border-sky-500/50 font-mono text-[11px] text-sky-600 dark:text-sky-300 truncate cursor-pointer transition"
                  title={f}
                >
                  {f}
                </button>
              ))}
            </div>
          </section>
        )}

        {scratchpad.discoveries.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <Lightbulb className="w-3.5 h-3.5 text-amber-400" />
              Discoveries
            </h3>
            <ul className="space-y-1.5">
              {scratchpad.discoveries.map((d, idx) => (
                <li
                  key={idx}
                  className="rounded-lg bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2 text-slate-700 dark:text-slate-300"
                >
                  {d}
                </li>
              ))}
            </ul>
          </section>
        )}

        {scratchpad.notes.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <StickyNote className="w-3.5 h-3.5 text-purple-400" />
              Notes
            </h3>
            <ul className="space-y-1.5">
              {scratchpad.notes.map((n, idx) => (
                <li
                  key={idx}
                  className="rounded-lg bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2 text-slate-700 dark:text-slate-300"
                >
                  {n}
                </li>
              ))}
            </ul>
          </section>
        )}

        {scratchpad.evidence.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="flex items-center gap-1.5 font-semibold text-slate-600 dark:text-slate-300">
              <ClipboardCheck className="w-3.5 h-3.5 text-emerald-400" />
              Grounded Evidence ({scratchpad.evidence.length})
            </h3>
            <div className="space-y-1">
              {scratchpad.evidence.map((ev, idx) => (
                <div
                  key={idx}
                  className="rounded-lg bg-white dark:bg-slate-950/80 border border-slate-200 dark:border-slate-800 p-2 font-mono text-[11px] text-slate-600 dark:text-slate-300 break-words"
                >
                  {ev}
                </div>
              ))}
            </div>
          </section>
        )}
      </div>
    </div>
  );
}

import { useState } from 'react';
import {
  Brain,
  ChevronDown,
  ChevronRight,
  Check,
  X,
  CheckCircle2,
  Circle,
  CircleDot,
  XCircle,
  Wrench,
  ShieldAlert,
  HelpCircle,
  Bell,
  AlertTriangle,
  Sparkles,
  GitBranch,
  Database,
  Loader2,
  Send,
  FileDiff,
  BookOpen,
  Layers,
  FileText,
  Paperclip,
} from 'lucide-react';
import type { DiffPreview, HitlResponse, SubtaskStatus, TimelineItem } from '../types';
import { MarkdownView } from './MarkdownView';
import { SpeakMessageButton } from './VoiceBar';

function SubtaskBadge({ status }: { status: SubtaskStatus }) {
  switch (status) {
    case 'done':
      return <CheckCircle2 className="w-4 h-4 text-emerald-400 shrink-0" />;
    case 'running':
      return <CircleDot className="w-4 h-4 text-sky-400 animate-pulse shrink-0" />;
    case 'failed':
      return <XCircle className="w-4 h-4 text-rose-400 shrink-0" />;
    default:
      return <Circle className="w-4 h-4 text-slate-500 shrink-0" />;
  }
}

export function DiffPreviewBlock({ diff }: { diff: DiffPreview }) {
  const beforeStart = Math.max(1, diff.start_line - diff.context_before.length);
  const afterStart = diff.start_line + diff.removed_lines.length;

  return (
    <div className="mt-2.5 rounded-xl border border-slate-700/80 bg-slate-950 text-slate-200 overflow-hidden text-xs font-mono">
      <div className="px-3 py-1.5 bg-slate-900 border-b border-slate-800 flex items-center justify-between gap-2 text-[11px]">
        <span className="flex items-center gap-1.5 text-sky-300 truncate">
          <FileDiff className="w-3.5 h-3.5 shrink-0" />
          <span className="truncate">{diff.path}</span>
        </span>
        <span className="shrink-0 text-slate-400">
          {diff.is_new_file ? 'new file' : `line ${diff.start_line}`}
        </span>
      </div>
      <div className="overflow-x-auto max-h-72 overflow-y-auto py-1">
        {diff.context_before.map((line, i) => (
          <div key={`cb-${i}`} className="flex px-3 py-0.5 text-slate-400 whitespace-pre">
            <span className="w-9 shrink-0 select-none text-slate-600 text-right pr-3">
              {beforeStart + i}
            </span>
            <span className="w-4 shrink-0 select-none"> </span>
            <span>{line}</span>
          </div>
        ))}
        {diff.removed_lines.map((line, i) => (
          <div
            key={`rm-${i}`}
            className="flex px-3 py-0.5 bg-rose-500/15 text-rose-200 whitespace-pre"
          >
            <span className="w-9 shrink-0 select-none text-rose-400/70 text-right pr-3">
              {diff.start_line + i}
            </span>
            <span className="w-4 shrink-0 select-none text-rose-400">-</span>
            <span>{line}</span>
          </div>
        ))}
        {diff.added_lines.map((line, i) => (
          <div
            key={`ad-${i}`}
            className="flex px-3 py-0.5 bg-emerald-500/15 text-emerald-200 whitespace-pre"
          >
            <span className="w-9 shrink-0 select-none text-emerald-400/70 text-right pr-3">
              {diff.start_line + i}
            </span>
            <span className="w-4 shrink-0 select-none text-emerald-400">+</span>
            <span>{line}</span>
          </div>
        ))}
        {diff.context_after.map((line, i) => (
          <div key={`ca-${i}`} className="flex px-3 py-0.5 text-slate-400 whitespace-pre">
            <span className="w-9 shrink-0 select-none text-slate-600 text-right pr-3">
              {afterStart + i}
            </span>
            <span className="w-4 shrink-0 select-none"> </span>
            <span>{line}</span>
          </div>
        ))}
        {diff.truncated && (
          <div className="px-3 py-1 text-[11px] text-slate-500 italic">
            … diff preview truncated
          </div>
        )}
      </div>
    </div>
  );
}

interface TimelineCardProps {
  item: TimelineItem;
  showThinking: boolean;
  sessionId?: string;
  onRespondHitl: (actionId: string, response: HitlResponse) => Promise<void>;
  onOpenArtifact?: (artifactId: string) => void;
  onPromoteToArtifact?: (content: string) => void;
  onSpeakText?: (text: string) => void;
}

function ThinkingCard({ content, streaming }: { content: string; streaming: boolean }) {
  const [open, setOpen] = useState(streaming);

  return (
    <div className="rounded-xl border border-indigo-500/25 bg-indigo-500/5 dark:bg-indigo-950/25 overflow-hidden">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="w-full px-3.5 py-2 flex items-center justify-between gap-2 text-xs text-indigo-700 dark:text-indigo-300 hover:bg-indigo-500/10 transition cursor-pointer"
      >
        <span className="flex items-center gap-2 font-medium">
          <Brain className={`w-3.5 h-3.5 ${streaming ? 'animate-pulse text-indigo-400' : ''}`} />
          <span>{streaming ? 'Thinking…' : 'Reasoning trace'}</span>
          <span className="text-[11px] text-slate-500 font-normal">
            ({content.length} chars)
          </span>
        </span>
        {open ? <ChevronDown className="w-4 h-4" /> : <ChevronRight className="w-4 h-4" />}
      </button>
      {open && (
        <div className="px-3.5 pb-3 pt-1 text-xs text-slate-600 dark:text-slate-300 whitespace-pre-wrap font-mono leading-relaxed max-h-72 overflow-y-auto border-t border-indigo-500/15">
          {content}
        </div>
      )}
    </div>
  );
}

function ToolCard({
  name,
  args,
  status,
  result,
}: {
  name: string;
  args: Record<string, unknown>;
  status: 'running' | 'ok' | 'error';
  result?: Record<string, unknown>;
}) {
  const [open, setOpen] = useState(false);

  const summary = (() => {
    const pathArg = typeof args.path === 'string' ? args.path : null;
    const cmdArg = typeof args.cmd === 'string' ? args.cmd : null;
    const qArg = typeof args.query === 'string' ? args.query : null;
    if (cmdArg) return cmdArg;
    if (pathArg) return pathArg;
    if (qArg) return `“${qArg}”`;
    if (result && typeof result.path === 'string') return result.path;
    return '';
  })();

  return (
    <div className="rounded-xl border border-slate-200 dark:border-slate-800 bg-white/80 dark:bg-slate-900/70 overflow-hidden">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="w-full px-3.5 py-2 flex items-center justify-between gap-2 text-xs hover:bg-slate-100/80 dark:hover:bg-slate-800/60 transition cursor-pointer"
      >
        <div className="flex items-center gap-2 min-w-0">
          {status === 'running' ? (
            <Loader2 className="w-3.5 h-3.5 text-sky-400 animate-spin shrink-0" />
          ) : status === 'ok' ? (
            <CheckCircle2 className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
          ) : (
            <XCircle className="w-3.5 h-3.5 text-rose-500 shrink-0" />
          )}
          <Wrench className="w-3.5 h-3.5 text-slate-400 shrink-0" />
          <span className="font-mono font-semibold text-slate-800 dark:text-slate-200 shrink-0">
            {name}
          </span>
          {summary && (
            <span className="font-mono text-slate-500 dark:text-slate-400 truncate">
              {summary}
            </span>
          )}
        </div>
        {open ? (
          <ChevronDown className="w-4 h-4 text-slate-400 shrink-0" />
        ) : (
          <ChevronRight className="w-4 h-4 text-slate-400 shrink-0" />
        )}
      </button>
      {open && (
        <div className="px-3.5 py-2.5 border-t border-slate-200 dark:border-slate-800 space-y-2 text-[11px] font-mono bg-slate-50/70 dark:bg-slate-950/60">
          {Object.keys(args).length > 0 && (
            <div>
              <div className="text-[10px] uppercase tracking-wider text-slate-400 mb-1">Args</div>
              <pre className="overflow-x-auto text-slate-700 dark:text-slate-300 m-0">
                {JSON.stringify(args, null, 2)}
              </pre>
            </div>
          )}
          {result && (
            <div>
              <div className="text-[10px] uppercase tracking-wider text-slate-400 mb-1">Result</div>
              <pre className="overflow-x-auto max-h-64 overflow-y-auto text-slate-700 dark:text-slate-300 m-0">
                {JSON.stringify(result, null, 2)}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function ToolApprovalCard({
  item,
  onRespond,
}: {
  item: Extract<TimelineItem, { kind: 'tool_approval' }>;
  onRespond: (actionId: string, response: HitlResponse) => Promise<void>;
}) {
  const [feedback, setFeedback] = useState('');
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  async function act(approved: boolean) {
    setBusy(true);
    setErr(null);
    try {
      await onRespond(item.actionId, {
        approved,
        feedback: approved ? null : feedback.trim() || null,
      });
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Failed to submit approval');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="rounded-2xl border border-amber-500/40 bg-amber-500/5 dark:bg-amber-950/20 p-4 shadow-sm">
      <div className="flex items-center justify-between gap-2 flex-wrap">
        <div className="flex items-center gap-2 text-amber-600 dark:text-amber-300 font-semibold text-xs sm:text-sm">
          <ShieldAlert className="w-4 h-4 shrink-0" />
          <span>Approval Required:</span>
          <code className="px-1.5 py-0.5 rounded bg-amber-500/15 font-mono text-xs">
            {item.name}
          </code>
        </div>
        {item.status !== 'pending' && (
          <span
            className={`px-2 py-0.5 rounded-full text-[11px] font-medium ${
              item.status === 'approved'
                ? 'bg-emerald-500/20 text-emerald-400'
                : 'bg-rose-500/20 text-rose-400'
            }`}
          >
            {item.status === 'approved' ? 'Approved' : 'Rejected'}
          </span>
        )}
      </div>

      {!item.diffPreview && (
        <pre className="mt-2.5 p-2.5 rounded-xl bg-slate-950/90 text-slate-200 text-xs font-mono overflow-x-auto max-h-48">
          {JSON.stringify(item.args, null, 2)}
        </pre>
      )}

      {item.diffPreview && <DiffPreviewBlock diff={item.diffPreview} />}

      {item.status === 'pending' ? (
        <div className="mt-3 space-y-2.5">
          {err && (
            <div className="text-xs text-rose-400 bg-rose-500/10 border border-rose-500/30 rounded-lg px-2.5 py-1.5">
              {err}
            </div>
          )}
          <input
            value={feedback}
            onChange={(e) => setFeedback(e.target.value)}
            placeholder="Optional feedback if rejecting (e.g. 'use another filename')..."
            className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs text-slate-800 dark:text-slate-100 placeholder-slate-400 focus:outline-none focus:ring-2 focus:ring-amber-500/50"
          />
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => act(true)}
              className="flex-1 sm:flex-none min-h-11 px-4 rounded-xl bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold flex items-center justify-center gap-1.5 cursor-pointer disabled:opacity-60 transition"
            >
              <Check className="w-4 h-4" />
              Approve
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => act(false)}
              className="flex-1 sm:flex-none min-h-11 px-4 rounded-xl bg-rose-600/90 hover:bg-rose-500 text-white text-xs font-semibold flex items-center justify-center gap-1.5 cursor-pointer disabled:opacity-60 transition"
            >
              <X className="w-4 h-4" />
              Reject
            </button>
          </div>
        </div>
      ) : (
        item.feedback && (
          <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
            Feedback: {item.feedback}
          </p>
        )
      )}
    </div>
  );
}

function PlanApprovalCard({
  item,
  onRespond,
}: {
  item: Extract<TimelineItem, { kind: 'plan_approval' }>;
  onRespond: (actionId: string, response: HitlResponse) => Promise<void>;
}) {
  const [feedback, setFeedback] = useState('');
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  async function act(approved: boolean) {
    setBusy(true);
    setErr(null);
    try {
      await onRespond(item.actionId, {
        approved,
        feedback: approved ? null : feedback.trim() || null,
      });
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Failed to submit plan response');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="rounded-2xl border border-indigo-500/40 bg-indigo-500/5 dark:bg-indigo-950/25 p-4">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 font-semibold text-xs sm:text-sm text-indigo-600 dark:text-indigo-300">
          <GitBranch className="w-4 h-4" />
          <span>Review Execution Plan ({item.complexity})</span>
        </div>
        {item.status !== 'pending' && (
          <span
            className={`px-2 py-0.5 rounded-full text-[11px] font-medium ${
              item.status === 'approved'
                ? 'bg-emerald-500/20 text-emerald-400'
                : 'bg-rose-500/20 text-rose-400'
            }`}
          >
            {item.status === 'approved' ? 'Approved' : 'Revision Requested'}
          </span>
        )}
      </div>

      {item.reasoning && (
        <p className="mt-1.5 text-xs text-slate-600 dark:text-slate-300">{item.reasoning}</p>
      )}

      <div className="mt-2.5 space-y-1.5">
        {item.subtasks.map((st) => (
          <div
            key={st.id}
            className="rounded-xl bg-white/80 dark:bg-slate-950/70 border border-slate-200 dark:border-slate-800 px-3 py-2 text-xs"
          >
            <div className="font-medium text-slate-800 dark:text-slate-100">
              [{st.id}] {st.title}
            </div>
            <div className="text-[11px] text-slate-500 mt-0.5">{st.scope}</div>
          </div>
        ))}
      </div>

      {item.status === 'pending' && (
        <div className="mt-3 space-y-2">
          {err && (
            <div className="text-xs text-rose-400 bg-rose-500/10 border border-rose-500/30 rounded-lg px-2.5 py-1.5">
              {err}
            </div>
          )}
          <input
            value={feedback}
            onChange={(e) => setFeedback(e.target.value)}
            placeholder="Optional revision notes..."
            className="w-full px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs text-slate-800 dark:text-slate-100 placeholder-slate-400 focus:outline-none focus:ring-2 focus:ring-indigo-500/50"
          />
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => act(true)}
              className="flex-1 sm:flex-none min-h-11 px-4 rounded-xl bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-semibold flex items-center justify-center gap-1.5 cursor-pointer disabled:opacity-60"
            >
              <Check className="w-4 h-4" />
              Approve Plan
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => act(false)}
              className="flex-1 sm:flex-none min-h-11 px-4 rounded-xl bg-slate-700 hover:bg-slate-600 text-white text-xs font-semibold flex items-center justify-center gap-1.5 cursor-pointer disabled:opacity-60"
            >
              <X className="w-4 h-4" />
              Revise / Reject
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function AskUserCard({
  item,
  onRespond,
}: {
  item: Extract<TimelineItem, { kind: 'ask_user' }>;
  onRespond: (actionId: string, response: HitlResponse) => Promise<void>;
}) {
  const [answer, setAnswer] = useState('');
  const [selected, setSelected] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const options = item.options ?? [];

  async function submit(override?: string) {
    const combined =
      override ??
      (selected.length > 0 && answer.trim()
        ? `${selected.join(', ')} — ${answer.trim()}`
        : selected.length > 0
          ? selected.join(', ')
          : answer.trim());
    const clean = combined.trim();
    if (!clean) return;
    setBusy(true);
    setErr(null);
    try {
      await onRespond(item.actionId, { approved: true, answer: clean });
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Failed to send answer');
    } finally {
      setBusy(false);
    }
  }

  function handleOptionClick(opt: string) {
    if (!item.multiSelect) {
      void submit(opt);
      return;
    }
    setSelected((prev) =>
      prev.includes(opt) ? prev.filter((x) => x !== opt) : [...prev, opt]
    );
  }

  return (
    <div className="rounded-2xl border border-sky-500/40 bg-sky-500/5 dark:bg-sky-950/20 p-4">
      <div className="flex items-center gap-2 text-sky-600 dark:text-sky-300 font-semibold text-xs sm:text-sm">
        <HelpCircle className="w-4 h-4 shrink-0" />
        <span>Agent Question</span>
        {options.length > 0 && item.multiSelect && (
          <span className="text-[11px] font-normal text-slate-500">(select one or more)</span>
        )}
      </div>
      <div className="mt-2 text-sm text-slate-800 dark:text-slate-100 whitespace-pre-wrap leading-relaxed">
        {item.question}
      </div>

      {item.status === 'pending' ? (
        <div className="mt-3 space-y-2.5">
          {err && (
            <div className="text-xs text-rose-400 bg-rose-500/10 border border-rose-500/30 rounded-lg px-2.5 py-1.5">
              {err}
            </div>
          )}
          {options.length > 0 && (
            <div className="flex flex-wrap gap-2">
              {options.map((opt) => {
                const active = selected.includes(opt);
                return (
                  <button
                    key={opt}
                    type="button"
                    disabled={busy}
                    onClick={() => handleOptionClick(opt)}
                    className={`px-3 py-2 rounded-xl border text-xs font-medium transition cursor-pointer ${
                      active
                        ? 'border-sky-500 bg-sky-600 text-white'
                        : 'border-sky-500/35 bg-white dark:bg-slate-900 hover:bg-sky-500/15 text-slate-800 dark:text-slate-100'
                    }`}
                  >
                    {item.multiSelect && (active ? '✓ ' : '○ ')}
                    {opt}
                  </button>
                );
              })}
            </div>
          )}
          <div className="flex flex-col sm:flex-row gap-2">
            <input
              value={answer}
              onChange={(e) => setAnswer(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') submit();
              }}
              placeholder={
                options.length > 0
                  ? 'Or type a custom answer / extra details...'
                  : 'Type your answer (or confirm / add corrections)...'
              }
              className="flex-1 px-3 py-2.5 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-sm text-slate-900 dark:text-white focus:outline-none focus:ring-2 focus:ring-sky-500/50"
            />
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                submit('Use your best judgment and choose the most sensible default.')
              }
              className="min-h-11 px-3 rounded-xl border border-sky-500/40 bg-sky-500/10 hover:bg-sky-500/20 disabled:opacity-50 text-sky-700 dark:text-sky-200 text-xs font-medium cursor-pointer shrink-0"
              title="Let the agent pick the best default and proceed"
            >
              You decide
            </button>
            <button
              type="button"
              disabled={busy || (!answer.trim() && selected.length === 0)}
              onClick={() => submit()}
              className="min-h-11 px-4 rounded-xl bg-sky-600 hover:bg-sky-500 disabled:opacity-50 text-white text-xs font-semibold flex items-center justify-center gap-1.5 cursor-pointer shrink-0"
            >
              <Send className="w-3.5 h-3.5" />
              Send Answer
            </button>
          </div>
        </div>
      ) : (
        <div className="mt-2 text-xs text-emerald-500 dark:text-emerald-400">
          Answered: {item.answer}
        </div>
      )}
    </div>
  );
}

function CapabilitiesRoutedCard({
  item,
}: {
  item: Extract<TimelineItem, { kind: 'capabilities_routed' }>;
}) {
  const [open, setOpen] = useState(false);
  const phaseLabel =
    item.phase === 'post_compaction' ? 'Post-Compaction Router' : 'Capability Router';
  return (
    <div className="rounded-xl border border-indigo-500/25 bg-indigo-500/5 px-3 py-2 text-xs">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="w-full flex items-center justify-between gap-2 text-left cursor-pointer"
      >
        <div className="flex items-center gap-2 min-w-0 flex-wrap">
          <Sparkles className="w-3.5 h-3.5 text-indigo-500 dark:text-indigo-400 shrink-0" />
          <span className="font-semibold text-indigo-700 dark:text-indigo-300">{phaseLabel}</span>
          <span className="text-slate-600 dark:text-slate-300 truncate">
            {item.activeSkills.length > 0
              ? `${item.activeSkills.length} skill(s)`
              : 'core skills'}
            {item.injectedSkills.length > 0
              ? ` · injected: ${item.injectedSkills.join(', ')}`
              : ''}
            {item.activeToolGroups.length > 0
              ? ` · tools: ${item.activeToolGroups.join(', ')}`
              : ''}
          </span>
        </div>
        <ChevronDown
          className={`w-3.5 h-3.5 text-slate-400 shrink-0 transition-transform ${
            open ? 'rotate-180' : ''
          }`}
        />
      </button>
      {open && (
        <div className="mt-2 pt-2 border-t border-indigo-500/15 space-y-1.5 text-[11px] text-slate-600 dark:text-slate-300">
          {item.reasoning && <p>{item.reasoning}</p>}
          {item.activeSkills.length > 0 && (
            <div className="flex flex-wrap gap-1 items-center">
              <span className="text-slate-400">Active skills:</span>
              {item.activeSkills.map((sk) => (
                <span
                  key={sk}
                  className={`px-1.5 py-0.5 rounded font-mono text-[10px] ${
                    item.injectedSkills.includes(sk)
                      ? 'bg-indigo-500/20 text-indigo-700 dark:text-indigo-200 font-semibold'
                      : 'bg-slate-200/80 dark:bg-slate-800 text-slate-700 dark:text-slate-300'
                  }`}
                >
                  {sk}
                  {item.injectedSkills.includes(sk) ? ' ★' : ''}
                </span>
              ))}
            </div>
          )}
          {item.activeToolGroups.length > 0 && (
            <div className="flex flex-wrap gap-1 items-center">
              <span className="text-slate-400">On-demand tools:</span>
              {item.activeToolGroups.map((g) => (
                <span
                  key={g}
                  className="px-1.5 py-0.5 rounded bg-teal-500/15 text-teal-700 dark:text-teal-300 font-mono text-[10px]"
                >
                  {g}
                </span>
              ))}
            </div>
          )}
          {item.missingSuggestions.length > 0 && (
            <div className="text-amber-600 dark:text-amber-300">
              Suggested missing skill:{' '}
              <span className="font-mono font-semibold">
                {item.missingSuggestions.map((s) => s.suggested_name).join(', ')}
              </span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function TimelineCard({
  item,
  showThinking,
  sessionId,
  onRespondHitl,
  onOpenArtifact,
  onPromoteToArtifact,
  onSpeakText,
}: TimelineCardProps) {
  switch (item.kind) {
    case 'user':
      return (
        <div className="flex justify-end">
          <div className="max-w-[90%] sm:max-w-[78%] rounded-2xl rounded-br-md bg-indigo-600 text-white px-4 py-2.5 text-sm leading-relaxed whitespace-pre-wrap shadow-sm break-words space-y-2">
            {item.attachments && item.attachments.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {item.attachments.map((att) =>
                  att.kind === 'image' && sessionId ? (
                    <img
                      key={att.id}
                      src={`/v1/sessions/${encodeURIComponent(sessionId)}/uploads/${encodeURIComponent(att.id)}`}
                      alt={att.filename}
                      className="max-h-36 rounded-lg border border-white/25 object-cover"
                    />
                  ) : (
                    <span
                      key={att.id}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-white/15 text-[11px]"
                    >
                      <Paperclip className="w-3 h-3" />
                      <span className="truncate max-w-44">{att.filename}</span>
                    </span>
                  )
                )}
              </div>
            )}
            <div>{item.content}</div>
          </div>
        </div>
      );

    case 'assistant':
      return (
        <div className="rounded-2xl border border-slate-200/80 dark:border-slate-800/80 bg-white dark:bg-slate-900/75 px-4 py-3.5 shadow-xs">
          <MarkdownView content={item.content} />
          {item.streaming ? (
            <span className="inline-block w-2 h-4 ml-1 bg-indigo-400 animate-pulse align-middle rounded-xs" />
          ) : (
            item.content.trim().length > 0 && (
              <div className="mt-2 pt-2 border-t border-slate-100 dark:border-slate-800/70 flex items-center justify-end gap-1.5">
                {onSpeakText && <SpeakMessageButton text={item.content} onSpeak={onSpeakText} />}
                {onPromoteToArtifact && item.content.length >= 240 && (
                  <button
                    type="button"
                    onClick={() => onPromoteToArtifact(item.content)}
                    className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] text-slate-400 hover:text-indigo-500 hover:bg-indigo-500/10 transition cursor-pointer"
                    title="Open this message as a commentable Artifact"
                  >
                    <FileText className="w-3.5 h-3.5" />
                    <span>Open as Artifact</span>
                  </button>
                )}
              </div>
            )
          )}
        </div>
      );

    case 'artifact':
      return (
        <button
          type="button"
          onClick={() => onOpenArtifact?.(item.artifact.id)}
          className="w-full text-left rounded-2xl border border-indigo-500/35 bg-indigo-500/5 hover:bg-indigo-500/10 dark:bg-indigo-950/25 px-4 py-3 flex items-center justify-between gap-3 transition cursor-pointer"
        >
          <div className="flex items-center gap-3 min-w-0">
            <div className="w-9 h-9 rounded-xl bg-indigo-600/15 text-indigo-600 dark:text-indigo-300 flex items-center justify-center shrink-0">
              <FileText className="w-4 h-4" />
            </div>
            <div className="min-w-0">
              <div className="text-sm font-semibold text-slate-900 dark:text-white truncate">
                {item.artifact.title}
              </div>
              <div className="text-[11px] text-slate-500 dark:text-slate-400">
                Artifact v{item.artifact.version} · {item.artifact.kind} · Click to inspect &amp;
                leave inline comments
              </div>
            </div>
          </div>
          <span className="px-2.5 py-1 rounded-lg bg-indigo-600 text-white text-xs font-medium shrink-0">
            Open
          </span>
        </button>
      );

    case 'thinking':
      if (!showThinking) return null;
      return <ThinkingCard content={item.content} streaming={item.streaming} />;

    case 'memory':
      return (
        <div className="flex items-center gap-2 text-xs text-slate-500 dark:text-slate-400 px-1">
          <Database className="w-3.5 h-3.5 text-purple-400 shrink-0" />
          <span>Recalled {item.items.length} memory item(s)</span>
        </div>
      );

    case 'route':
      return (
        <div className="flex items-center gap-2 text-xs text-slate-500 dark:text-slate-400 px-1">
          <Sparkles className="w-3.5 h-3.5 text-sky-400 shrink-0" />
          <span className="font-semibold text-slate-700 dark:text-slate-300">
            Route: {item.route}
          </span>
          <span className="truncate">— {item.reason}</span>
        </div>
      );

    case 'plan':
      return (
        <div className="rounded-2xl border border-slate-200 dark:border-slate-800 bg-white/90 dark:bg-slate-900/80 p-3.5">
          <div className="flex items-center justify-between gap-2 mb-2">
            <span className="flex items-center gap-1.5 text-xs font-semibold text-indigo-600 dark:text-indigo-300">
              <GitBranch className="w-4 h-4" />
              {item.isReplan ? 'Revised Task Plan' : `Task Plan (${item.complexity})`}
            </span>
            <span className="text-[11px] text-slate-500">
              {item.subtasks.filter((s) => s.status === 'done').length}/{item.subtasks.length} done
            </span>
          </div>
          {item.reasoning && (
            <p className="text-xs text-slate-600 dark:text-slate-400 mb-2.5">{item.reasoning}</p>
          )}
          <div className="space-y-1.5">
            {item.subtasks.map((st) => (
              <div
                key={st.id}
                className="flex items-start gap-2 rounded-xl bg-slate-100/70 dark:bg-slate-950/70 px-3 py-2 text-xs"
              >
                <SubtaskBadge status={st.status} />
                <div className="min-w-0 flex-1">
                  <div className="font-medium text-slate-800 dark:text-slate-100">
                    [{st.id}] {st.title}
                  </div>
                  {st.depends_on.length > 0 && (
                    <div className="text-[10px] text-slate-500 mt-0.5">
                      depends on: {st.depends_on.map((d) => `#${d}`).join(', ')}
                    </div>
                  )}
                </div>
              </div>
            ))}
          </div>
        </div>
      );

    case 'plan_approval':
      return <PlanApprovalCard item={item} onRespond={onRespondHitl} />;

    case 'subtask':
      return (
        <div className="flex items-center gap-2 pt-2 text-xs font-semibold text-sky-600 dark:text-sky-300">
          <SubtaskBadge status={item.subtask.status} />
          <span>
            Subtask [{item.subtask.id}]: {item.subtask.title}
          </span>
        </div>
      );

    case 'tool_approval':
      return <ToolApprovalCard item={item} onRespond={onRespondHitl} />;

    case 'tool':
      return (
        <ToolCard
          name={item.name}
          args={item.args}
          status={item.status}
          result={item.result}
        />
      );

    case 'ask_user':
      return <AskUserCard item={item} onRespond={onRespondHitl} />;

    case 'user_steered':
      return (
        <div className="rounded-xl border border-sky-500/35 bg-sky-500/10 px-3.5 py-2 text-xs text-sky-800 dark:text-sky-200 flex items-start gap-2">
          <Send className="w-3.5 h-3.5 shrink-0 mt-0.5 text-sky-500" />
          <div className="min-w-0">
            <span className="font-semibold">Live Steer delivered:</span>{' '}
            <span className="whitespace-pre-wrap break-words">{item.message}</span>
          </div>
        </div>
      );

    case 'critic':
      return (
        <div
          className={`rounded-xl border px-3.5 py-2.5 text-xs flex items-start gap-2 ${
            item.satisfied
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
              : 'border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300'
          }`}
        >
          {item.satisfied ? (
            <CheckCircle2 className="w-4 h-4 shrink-0 mt-0.5" />
          ) : (
            <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
          )}
          <div>
            <span className="font-semibold">
              Critic [{item.subtaskId === 0 ? 'Direct Verification' : `#${item.subtaskId}`} · attempt{' '}
              {item.attempt}]:{' '}
              {item.satisfied ? 'SATISFIED' : item.needsReplan ? 'REPLAN' : 'RETRY'}
            </span>
            <span className="ml-1.5 opacity-90">— {item.reason}</span>
          </div>
        </div>
      );

    case 'context_compacted':
      return (
        <div className="flex items-center gap-2 text-xs text-slate-500 dark:text-slate-400 px-1">
          <Layers className="w-3.5 h-3.5 text-teal-400 shrink-0" />
          <span>
            Working memory compacted ({item.rollingSummaryChars.toLocaleString()} chars summary
            {item.maskedObservations > 0
              ? ` · ${item.maskedObservations} masked observation(s)`
              : ''}
            )
          </span>
        </div>
      );

    case 'skill_loaded':
      return (
        <div className="flex items-center gap-2 text-xs text-indigo-600 dark:text-indigo-300 px-1">
          <BookOpen className="w-3.5 h-3.5 shrink-0" />
          <span>
            Loaded skill <code className="font-mono font-semibold">{item.name}</code>{' '}
            <span className="text-slate-400">({item.source})</span>
          </span>
        </div>
      );

    case 'capabilities_routed':
      return <CapabilitiesRoutedCard item={item} />;

    case 'notification':
      return (
        <div className="rounded-xl border border-sky-500/30 bg-sky-500/10 px-3.5 py-2.5 text-xs text-sky-700 dark:text-sky-200 flex items-start gap-2">
          <Bell className="w-4 h-4 shrink-0 mt-0.5" />
          <div>
            <div className="font-semibold">{item.title}</div>
            <div>{item.message}</div>
          </div>
        </div>
      );

    case 'banner':
      return (
        <div
          className={`rounded-xl border px-3.5 py-2.5 text-xs flex items-center gap-2 ${
            item.level === 'error'
              ? 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
              : item.level === 'warning'
                ? 'border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300'
                : 'border-slate-500/30 bg-slate-500/10 text-slate-600 dark:text-slate-300'
          }`}
        >
          <AlertTriangle className="w-4 h-4 shrink-0" />
          <span className="break-words">{item.message}</span>
        </div>
      );
  }
}

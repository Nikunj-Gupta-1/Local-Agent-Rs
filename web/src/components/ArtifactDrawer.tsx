import { useMemo, useState } from 'react';
import {
  X,
  FileText,
  MessageSquarePlus,
  Send,
  CheckCircle2,
  Trash2,
  Plus,
} from 'lucide-react';
import type { ArtifactRecord } from '../types';
import { MarkdownView } from './MarkdownView';

interface ArtifactDrawerProps {
  open: boolean;
  artifacts: ArtifactRecord[];
  activeArtifactId: string | null;
  onSelectArtifact: (id: string) => void;
  onClose: () => void;
  onSubmitReview: (
    artifactId: string,
    comments: Array<{ quote: string; comment: string }>,
    approved: boolean,
    generalNote?: string
  ) => Promise<void>;
  onDeleteArtifact: (artifactId: string) => Promise<void>;
}

interface PendingComment {
  id: string;
  quote: string;
  comment: string;
}

export function ArtifactDrawer({
  open,
  artifacts,
  activeArtifactId,
  onSelectArtifact,
  onClose,
  onSubmitReview,
  onDeleteArtifact,
}: ArtifactDrawerProps) {
  const active = useMemo(
    () => artifacts.find((a) => a.id === activeArtifactId) ?? artifacts[0] ?? null,
    [artifacts, activeArtifactId]
  );

  const [pending, setPending] = useState<PendingComment[]>([]);
  const [selectedQuote, setSelectedQuote] = useState('');
  const [draftComment, setDraftComment] = useState('');
  const [generalNote, setGeneralNote] = useState('');
  const [showParagraphCommentMode, setShowParagraphCommentMode] = useState(false);
  const [busy, setBusy] = useState(false);

  if (!open) return null;

  const paragraphs = active
    ? active.content
        .split(/\n{2,}/)
        .map((p) => p.trim())
        .filter(Boolean)
    : [];

  function handleMouseUpCapture() {
    const sel = window.getSelection()?.toString().trim() ?? '';
    if (sel.length >= 3) {
      setSelectedQuote(sel.slice(0, 320));
    }
  }

  function addDraftComment() {
    const clean = draftComment.trim();
    if (!clean) return;
    setPending((prev) => [
      ...prev,
      {
        id: `pc_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
        quote: selectedQuote.trim(),
        comment: clean,
      },
    ]);
    setSelectedQuote('');
    setDraftComment('');
  }

  async function submitReview(approved: boolean) {
    if (!active) return;
    setBusy(true);
    try {
      await onSubmitReview(
        active.id,
        pending.map((p) => ({ quote: p.quote, comment: p.comment })),
        approved,
        generalNote.trim() || undefined
      );
      setPending([]);
      setGeneralNote('');
      onClose();
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-slate-950/60 backdrop-blur-xs">
      <div className="w-full max-w-3xl h-full bg-white dark:bg-slate-950 border-l border-slate-200 dark:border-slate-800 flex flex-col shadow-2xl">
        {/* Header */}
        <div className="px-4 py-3 border-b border-slate-200 dark:border-slate-800 flex items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <FileText className="w-4 h-4 text-indigo-500 shrink-0" />
            <span className="font-semibold text-sm text-slate-900 dark:text-white truncate">
              Artifacts ({artifacts.length})
            </span>
          </div>
          <div className="flex items-center gap-2">
            {active && (
              <button
                type="button"
                onClick={() => setShowParagraphCommentMode((v) => !v)}
                className={`px-2.5 py-1 rounded-lg text-xs font-medium border transition cursor-pointer ${
                  showParagraphCommentMode
                    ? 'border-indigo-500 bg-indigo-500/15 text-indigo-600 dark:text-indigo-300'
                    : 'border-slate-300 dark:border-slate-700 text-slate-600 dark:text-slate-300'
                }`}
                title="Toggle tap-to-comment per paragraph (handy on mobile)"
              >
                {showParagraphCommentMode ? 'Done Commenting' : 'Tap-to-Comment'}
              </button>
            )}
            <button
              type="button"
              onClick={onClose}
              className="p-1.5 rounded-lg hover:bg-slate-200/80 dark:hover:bg-slate-800 text-slate-500 cursor-pointer"
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        {/* Artifact selector tabs */}
        {artifacts.length > 0 && (
          <div className="px-4 py-2 border-b border-slate-200/80 dark:border-slate-800/80 flex items-center gap-1.5 overflow-x-auto shrink-0 bg-slate-50/70 dark:bg-slate-900/50">
            {artifacts.map((art) => (
              <button
                key={art.id}
                type="button"
                onClick={() => {
                  onSelectArtifact(art.id);
                  setPending([]);
                  setSelectedQuote('');
                }}
                className={`px-2.5 py-1 rounded-lg text-xs font-medium whitespace-nowrap flex items-center gap-1.5 cursor-pointer transition ${
                  active?.id === art.id
                    ? 'bg-indigo-600 text-white'
                    : 'bg-slate-200/70 dark:bg-slate-800 text-slate-700 dark:text-slate-300 hover:bg-slate-300/70 dark:hover:bg-slate-700'
                }`}
              >
                <span className="truncate max-w-44">{art.title}</span>
                <span className="opacity-75 text-[10px]">v{art.version}</span>
              </button>
            ))}
          </div>
        )}

        {/* Body */}
        {!active ? (
          <div className="flex-1 flex flex-col items-center justify-center p-8 text-center text-slate-500 dark:text-slate-400">
            <FileText className="w-10 h-10 mb-3 opacity-40" />
            <p className="text-sm font-medium">No artifacts in this session yet.</p>
            <p className="text-xs mt-1 max-w-sm">
              When the agent creates an artifact (or you click &ldquo;Open as Artifact&rdquo; on any
              assistant message), you can review it here and attach inline comments.
            </p>
          </div>
        ) : (
          <div className="flex-1 overflow-y-auto p-4 sm:p-6 space-y-4">
            <div className="flex items-start justify-between gap-2">
              <div>
                <h2 className="text-base sm:text-lg font-bold text-slate-900 dark:text-white">
                  {active.title}
                </h2>
                <div className="mt-1 flex flex-wrap items-center gap-2 text-[11px] text-slate-500">
                  <span className="px-1.5 py-0.5 rounded bg-slate-200/70 dark:bg-slate-800 uppercase font-mono">
                    {active.kind}
                  </span>
                  <span>v{active.version}</span>
                  <span
                    className={`px-1.5 py-0.5 rounded font-medium ${
                      active.status === 'approved'
                        ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300'
                        : active.status === 'changes_requested'
                          ? 'bg-amber-500/15 text-amber-600 dark:text-amber-300'
                          : 'bg-slate-200/70 dark:bg-slate-800 text-slate-500'
                    }`}
                  >
                    {active.status}
                  </span>
                  <span className="hidden sm:inline text-slate-400">
                    Tip: Highlight any text below to attach an inline comment
                  </span>
                </div>
              </div>
              <button
                type="button"
                onClick={() => onDeleteArtifact(active.id)}
                className="p-1.5 rounded-lg text-slate-400 hover:text-rose-500 hover:bg-rose-500/10 cursor-pointer"
                title="Delete artifact"
              >
                <Trash2 className="w-4 h-4" />
              </button>
            </div>

            {/* Content (either highlightable Markdown or mobile-friendly tap-per-paragraph mode) */}
            {showParagraphCommentMode ? (
              <div className="space-y-3">
                {paragraphs.map((para, idx) => (
                  <div
                    key={idx}
                    className="group relative rounded-xl border border-slate-200/80 dark:border-slate-800 p-3 bg-slate-50/40 dark:bg-slate-900/40"
                  >
                    <MarkdownView content={para} />
                    <button
                      type="button"
                      onClick={() => setSelectedQuote(para.slice(0, 300))}
                      className="mt-2 inline-flex items-center gap-1 text-[11px] text-indigo-600 dark:text-indigo-300 hover:underline cursor-pointer"
                    >
                      <MessageSquarePlus className="w-3.5 h-3.5" />
                      Comment on this section
                    </button>
                  </div>
                ))}
              </div>
            ) : (
              <div
                onMouseUp={handleMouseUpCapture}
                className="rounded-xl border border-slate-200/80 dark:border-slate-800 p-4 bg-white dark:bg-slate-900/50"
              >
                <MarkdownView content={active.content} />
              </div>
            )}

            {/* Existing saved comments */}
            {active.comments.length > 0 && (
              <div className="space-y-2 pt-2 border-t border-slate-200 dark:border-slate-800">
                <div className="text-xs font-semibold text-slate-500 uppercase tracking-wider">
                  Previous Review Comments ({active.comments.length})
                </div>
                {active.comments.map((c) => (
                  <div
                    key={c.id}
                    className="rounded-xl border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-900/60 p-2.5 text-xs space-y-1"
                  >
                    {c.quote && (
                      <blockquote className="border-l-2 border-indigo-400 pl-2 text-slate-500 dark:text-slate-400 italic line-clamp-2">
                        {c.quote}
                      </blockquote>
                    )}
                    <p className="text-slate-800 dark:text-slate-100">{c.comment}</p>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {/* Inline comment composer + Review Submit footer */}
        {active && (
          <div className="border-t border-slate-200 dark:border-slate-800 p-3 sm:p-4 bg-slate-50/90 dark:bg-slate-900/90 space-y-2.5 shrink-0">
            {selectedQuote && (
              <div className="flex items-start justify-between gap-2 rounded-lg bg-indigo-500/10 border border-indigo-500/30 px-2.5 py-1.5 text-xs">
                <span className="text-indigo-700 dark:text-indigo-200 line-clamp-2 italic">
                  &ldquo;{selectedQuote}&rdquo;
                </span>
                <button
                  type="button"
                  onClick={() => setSelectedQuote('')}
                  className="text-slate-400 hover:text-slate-200 cursor-pointer shrink-0"
                >
                  <X className="w-3.5 h-3.5" />
                </button>
              </div>
            )}

            <div className="flex gap-2">
              <input
                value={draftComment}
                onChange={(e) => setDraftComment(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    addDraftComment();
                  }
                }}
                placeholder={
                  selectedQuote
                    ? 'Add inline comment on selected passage...'
                    : 'Highlight text above or type a review comment...'
                }
                className="flex-1 px-3 py-2 rounded-xl bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs sm:text-sm text-slate-900 dark:text-white focus:outline-none focus:ring-2 focus:ring-indigo-500/50"
              />
              <button
                type="button"
                disabled={!draftComment.trim()}
                onClick={addDraftComment}
                className="px-3 py-2 rounded-xl bg-slate-800 dark:bg-slate-700 hover:bg-slate-700 dark:hover:bg-slate-600 disabled:opacity-40 text-white text-xs font-medium inline-flex items-center gap-1 cursor-pointer shrink-0"
              >
                <Plus className="w-3.5 h-3.5" />
                Add
              </button>
            </div>

            {pending.length > 0 && (
              <div className="max-h-28 overflow-y-auto space-y-1.5">
                {pending.map((pc) => (
                  <div
                    key={pc.id}
                    className="flex items-start justify-between gap-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-200 dark:border-slate-800 px-2.5 py-1.5 text-xs"
                  >
                    <div className="min-w-0">
                      {pc.quote && (
                        <div className="text-[10px] text-indigo-500 truncate italic">
                          &ldquo;{pc.quote}&rdquo;
                        </div>
                      )}
                      <div className="text-slate-800 dark:text-slate-100">{pc.comment}</div>
                    </div>
                    <button
                      type="button"
                      onClick={() => setPending((prev) => prev.filter((x) => x.id !== pc.id))}
                      className="text-slate-400 hover:text-rose-400 cursor-pointer shrink-0"
                    >
                      <X className="w-3.5 h-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <input
                value={generalNote}
                onChange={(e) => setGeneralNote(e.target.value)}
                placeholder="Optional overall note..."
                className="flex-1 min-w-40 px-2.5 py-1.5 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-700 text-xs text-slate-900 dark:text-white"
              />
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => submitReview(true)}
                  className="px-3 py-2 rounded-xl bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-semibold inline-flex items-center gap-1.5 cursor-pointer"
                >
                  <CheckCircle2 className="w-3.5 h-3.5" />
                  Approve
                </button>
                <button
                  type="button"
                  disabled={busy || (pending.length === 0 && !generalNote.trim())}
                  onClick={() => submitReview(false)}
                  className="px-3 py-2 rounded-xl bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white text-xs font-semibold inline-flex items-center gap-1.5 cursor-pointer"
                >
                  <Send className="w-3.5 h-3.5" />
                  Submit Review ({pending.length})
                </button>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

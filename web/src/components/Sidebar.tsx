import { useMemo, useState } from 'react';
import {
  Plus,
  MessageSquare,
  FolderTree,
  Folder,
  FolderOpen,
  FileCode2,
  Search,
  RefreshCw,
  Trash2,
  Pencil,
  Check,
  X,
  Copy,
  AtSign,
  FolderSync,
  ChevronRight,
  ChevronDown,
} from 'lucide-react';
import type { SessionSummary, TreeNode } from '../types';

interface SidebarProps {
  sessions: SessionSummary[];
  activeSessionId: string;
  workspaceRoot: string;
  treeNodes: TreeNode[];
  loadingTree: boolean;
  onNewSession: () => void;
  onSelectSession: (id: string) => void;
  onRenameSession: (id: string, title: string) => void;
  onDeleteSession: (id: string) => void;
  onRefreshTree: () => void;
  onOpenFolderBrowser: () => void;
  onPreviewFile: (path: string) => void;
  onMentionFile: (relPath: string) => void;
  onCopyPath: (path: string) => void;
  onCloseMobile?: () => void;
}

function formatBytes(bytes?: number): string {
  if (bytes == null) return '';
  if (bytes < 1024) return `${bytes}B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)}K`;
  return `${(bytes / (1024 * 1024)).toFixed(1)}M`;
}

function filterTree(nodes: TreeNode[], query: string): TreeNode[] {
  const q = query.trim().toLowerCase();
  if (!q) return nodes;
  const out: TreeNode[] = [];
  for (const node of nodes) {
    if (node.is_dir) {
      const children = filterTree(node.children ?? [], q);
      if (node.name.toLowerCase().includes(q) || children.length > 0) {
        out.push({ ...node, children });
      }
    } else if (
      node.name.toLowerCase().includes(q) ||
      node.relative_path.toLowerCase().includes(q)
    ) {
      out.push(node);
    }
  }
  return out;
}

interface TreeRowProps {
  node: TreeNode;
  depth: number;
  forceExpand: boolean;
  onPreview: (path: string) => void;
  onMention: (relPath: string) => void;
  onCopyPath: (path: string) => void;
}

function TreeRow({
  node,
  depth,
  forceExpand,
  onPreview,
  onMention,
  onCopyPath,
}: TreeRowProps) {
  const [expanded, setExpanded] = useState(depth < 1);
  const isOpen = forceExpand || expanded;

  if (node.is_dir) {
    return (
      <div>
        <button
          type="button"
          onClick={() => setExpanded((e) => !e)}
          style={{ paddingLeft: `${depth * 14 + 8}px` }}
          className="w-full flex items-center gap-1.5 py-1.5 pr-2 rounded-lg text-left text-xs font-medium text-slate-700 dark:text-slate-200 hover:bg-slate-200/70 dark:hover:bg-slate-800/80 transition cursor-pointer"
        >
          {isOpen ? (
            <ChevronDown className="w-3.5 h-3.5 text-slate-400 shrink-0" />
          ) : (
            <ChevronRight className="w-3.5 h-3.5 text-slate-400 shrink-0" />
          )}
          {isOpen ? (
            <FolderOpen className="w-3.5 h-3.5 text-amber-400 shrink-0" />
          ) : (
            <Folder className="w-3.5 h-3.5 text-amber-400/90 shrink-0" />
          )}
          <span className="truncate">{node.name}</span>
        </button>
        {isOpen && node.children && node.children.length > 0 && (
          <div>
            {node.children.map((child) => (
              <TreeRow
                key={child.path}
                node={child}
                depth={depth + 1}
                forceExpand={forceExpand}
                onPreview={onPreview}
                onMention={onMention}
                onCopyPath={onCopyPath}
              />
            ))}
          </div>
        )}
      </div>
    );
  }

  return (
    <div
      style={{ paddingLeft: `${depth * 14 + 24}px` }}
      className="group flex items-center justify-between gap-1 py-1.5 pr-1.5 rounded-lg text-xs text-slate-600 dark:text-slate-300 hover:bg-slate-200/70 dark:hover:bg-slate-800/80 transition"
    >
      <button
        type="button"
        onClick={() => onPreview(node.relative_path || node.path)}
        className="flex items-center gap-1.5 min-w-0 flex-1 text-left cursor-pointer"
        title={node.relative_path || node.path}
      >
        <FileCode2 className="w-3.5 h-3.5 text-sky-500/80 shrink-0" />
        <span className="truncate">{node.name}</span>
        {node.size_bytes != null && (
          <span className="text-[10px] text-slate-400 shrink-0 ml-1">
            {formatBytes(node.size_bytes)}
          </span>
        )}
      </button>
      <div className="flex items-center gap-0.5 opacity-100 sm:opacity-0 sm:group-hover:opacity-100 transition shrink-0">
        <button
          type="button"
          onClick={() => onMention(node.relative_path || node.name)}
          className="p-1 rounded hover:bg-indigo-500/20 text-slate-400 hover:text-indigo-400 cursor-pointer"
          title="@Mention in composer"
        >
          <AtSign className="w-3.5 h-3.5" />
        </button>
        <button
          type="button"
          onClick={() => onCopyPath(node.relative_path || node.path)}
          className="p-1 rounded hover:bg-slate-700/40 text-slate-400 hover:text-slate-200 cursor-pointer"
          title="Copy relative path"
        >
          <Copy className="w-3.5 h-3.5" />
        </button>
      </div>
    </div>
  );
}

export function Sidebar({
  sessions,
  activeSessionId,
  workspaceRoot,
  treeNodes,
  loadingTree,
  onNewSession,
  onSelectSession,
  onRenameSession,
  onDeleteSession,
  onRefreshTree,
  onOpenFolderBrowser,
  onPreviewFile,
  onMentionFile,
  onCopyPath,
  onCloseMobile,
}: SidebarProps) {
  const [tab, setTab] = useState<'sessions' | 'files'>('sessions');
  const [fileFilter, setFileFilter] = useState('');
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState('');

  const filteredTree = useMemo(
    () => filterTree(treeNodes, fileFilter),
    [treeNodes, fileFilter]
  );

  const shortWorkspace = useMemo(() => {
    const parts = workspaceRoot.split(/[/\\]/).filter(Boolean);
    return parts.slice(-2).join('/') || workspaceRoot;
  }, [workspaceRoot]);

  function startRename(s: SessionSummary) {
    setEditingId(s.id);
    setEditTitle(s.title);
  }

  function commitRename(id: string) {
    const clean = editTitle.trim();
    if (clean) {
      onRenameSession(id, clean);
    }
    setEditingId(null);
  }

  return (
    <div className="h-full flex flex-col bg-slate-50 dark:bg-slate-900/95 border-r border-slate-200 dark:border-slate-800/90 select-none">
      {/* Header */}
      <div className="p-3 border-b border-slate-200 dark:border-slate-800/90 space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <button
            type="button"
            onClick={() => {
              onNewSession();
              onCloseMobile?.();
            }}
            className="flex-1 min-h-10 rounded-xl bg-indigo-600 hover:bg-indigo-500 active:bg-indigo-700 text-white text-xs font-medium px-3 flex items-center justify-center gap-1.5 shadow-sm transition cursor-pointer"
          >
            <Plus className="w-4 h-4" />
            New Session
          </button>
          {onCloseMobile && (
            <button
              type="button"
              onClick={onCloseMobile}
              className="lg:hidden min-h-10 min-w-10 rounded-xl border border-slate-300 dark:border-slate-700 flex items-center justify-center text-slate-500 dark:text-slate-300 cursor-pointer"
              aria-label="Close sidebar"
            >
              <X className="w-4 h-4" />
            </button>
          )}
        </div>

        <div className="grid grid-cols-2 p-1 rounded-xl bg-slate-200/80 dark:bg-slate-950/90 border border-slate-300/60 dark:border-slate-800">
          <button
            type="button"
            onClick={() => setTab('sessions')}
            className={`min-h-8 rounded-lg text-xs font-medium flex items-center justify-center gap-1.5 transition cursor-pointer ${
              tab === 'sessions'
                ? 'bg-white dark:bg-slate-800 text-slate-900 dark:text-white shadow-xs'
                : 'text-slate-500 dark:text-slate-400 hover:text-slate-800 dark:hover:text-slate-200'
            }`}
          >
            <MessageSquare className="w-3.5 h-3.5" />
            Sessions ({sessions.length})
          </button>
          <button
            type="button"
            onClick={() => setTab('files')}
            className={`min-h-8 rounded-lg text-xs font-medium flex items-center justify-center gap-1.5 transition cursor-pointer ${
              tab === 'files'
                ? 'bg-white dark:bg-slate-800 text-slate-900 dark:text-white shadow-xs'
                : 'text-slate-500 dark:text-slate-400 hover:text-slate-800 dark:hover:text-slate-200'
            }`}
          >
            <FolderTree className="w-3.5 h-3.5" />
            Files
          </button>
        </div>
      </div>

      {/* Body */}
      {tab === 'sessions' ? (
        <div className="flex-1 overflow-y-auto p-2 space-y-1">
          {sessions.length === 0 ? (
            <div className="px-3 py-8 text-center text-xs text-slate-500">
              No saved sessions yet. Send a message to create one automatically.
            </div>
          ) : (
            sessions.map((s) => {
              const active = s.id === activeSessionId;
              const isEditing = editingId === s.id;
              return (
                <div
                  key={s.id}
                  className={`group rounded-xl px-2.5 py-2 transition ${
                    active
                      ? 'bg-indigo-500/15 border border-indigo-500/35 text-indigo-950 dark:text-white'
                      : 'border border-transparent hover:bg-slate-200/60 dark:hover:bg-slate-800/70 text-slate-700 dark:text-slate-300'
                  }`}
                >
                  {isEditing ? (
                    <div className="flex items-center gap-1">
                      <input
                        value={editTitle}
                        onChange={(e) => setEditTitle(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') commitRename(s.id);
                          if (e.key === 'Escape') setEditingId(null);
                        }}
                        autoFocus
                        className="flex-1 min-w-0 px-2 py-1 text-xs rounded-md bg-white dark:bg-slate-950 border border-indigo-400 focus:outline-none"
                      />
                      <button
                        type="button"
                        onClick={() => commitRename(s.id)}
                        className="p-1 text-emerald-500 cursor-pointer"
                      >
                        <Check className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => setEditingId(null)}
                        className="p-1 text-slate-400 cursor-pointer"
                      >
                        <X className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  ) : (
                    <div className="flex items-start justify-between gap-1.5">
                      <button
                        type="button"
                        onClick={() => {
                          onSelectSession(s.id);
                          onCloseMobile?.();
                        }}
                        className="flex-1 min-w-0 text-left cursor-pointer"
                      >
                        <div className="text-xs font-medium truncate">{s.title || s.id}</div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400 mt-0.5 flex items-center gap-1.5">
                          <span>{s.message_count} msgs</span>
                          <span>·</span>
                          <span className="truncate">{s.updated_at.slice(0, 16).replace('T', ' ')}</span>
                        </div>
                      </button>
                      <div className="flex items-center gap-0.5 opacity-100 sm:opacity-0 sm:group-hover:opacity-100 transition shrink-0">
                        <button
                          type="button"
                          onClick={() => startRename(s)}
                          className="p-1 rounded hover:bg-slate-300/60 dark:hover:bg-slate-700 text-slate-400 hover:text-slate-700 dark:hover:text-white cursor-pointer"
                          title="Rename session"
                        >
                          <Pencil className="w-3 h-3" />
                        </button>
                        <button
                          type="button"
                          onClick={() => onDeleteSession(s.id)}
                          className="p-1 rounded hover:bg-rose-500/20 text-slate-400 hover:text-rose-400 cursor-pointer"
                          title="Delete session"
                        >
                          <Trash2 className="w-3 h-3" />
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      ) : (
        <div className="flex-1 flex flex-col min-h-0">
          {/* Workspace root header + folder switch */}
          <div className="px-3 py-2 border-b border-slate-200 dark:border-slate-800/80 space-y-2">
            <div className="flex items-center justify-between gap-1.5">
              <div className="min-w-0">
                <div className="text-[10px] uppercase tracking-wider text-slate-400 font-semibold">
                  Workspace
                </div>
                <div
                  className="text-xs font-mono text-slate-700 dark:text-slate-200 truncate"
                  title={workspaceRoot}
                >
                  {shortWorkspace}
                </div>
              </div>
              <div className="flex items-center gap-1 shrink-0">
                <button
                  type="button"
                  onClick={onOpenFolderBrowser}
                  className="p-1.5 rounded-lg border border-slate-300 dark:border-slate-700 hover:bg-slate-200 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300 cursor-pointer"
                  title="Switch workspace folder"
                >
                  <FolderSync className="w-3.5 h-3.5" />
                </button>
                <button
                  type="button"
                  onClick={onRefreshTree}
                  className="p-1.5 rounded-lg border border-slate-300 dark:border-slate-700 hover:bg-slate-200 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300 cursor-pointer"
                  title="Refresh file tree"
                >
                  <RefreshCw className={`w-3.5 h-3.5 ${loadingTree ? 'animate-spin' : ''}`} />
                </button>
              </div>
            </div>

            <div className="relative">
              <Search className="w-3.5 h-3.5 text-slate-400 absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                value={fileFilter}
                onChange={(e) => setFileFilter(e.target.value)}
                placeholder="Filter workspace files..."
                className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-white dark:bg-slate-950 border border-slate-300/80 dark:border-slate-800 text-xs text-slate-800 dark:text-slate-200 placeholder-slate-400 focus:outline-none focus:ring-1 focus:ring-indigo-500"
              />
            </div>
          </div>

          <div className="flex-1 overflow-y-auto p-1.5">
            {filteredTree.length === 0 ? (
              <div className="px-3 py-6 text-center text-xs text-slate-500">
                {loadingTree ? 'Loading workspace tree...' : 'No matching files.'}
              </div>
            ) : (
              filteredTree.map((node) => (
                <TreeRow
                  key={node.path}
                  node={node}
                  depth={0}
                  forceExpand={fileFilter.trim().length > 0}
                  onPreview={(p) => {
                    onPreviewFile(p);
                    onCloseMobile?.();
                  }}
                  onMention={(rel) => {
                    onMentionFile(rel);
                    onCloseMobile?.();
                  }}
                  onCopyPath={onCopyPath}
                />
              ))
            )}
          </div>
        </div>
      )}
    </div>
  );
}

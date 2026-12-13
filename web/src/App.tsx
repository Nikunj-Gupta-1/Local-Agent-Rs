import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Menu,
  PanelRight,
  Settings,
  Database,
  Wifi,
  Sun,
  Moon,
  Send,
  Square,
  CornerDownRight,
  Brain,
  Shield,
  Gauge,
  CheckCircle2,
  FolderOpen,
  SlidersHorizontal,
  Sparkles,
  Loader2,
  ChevronDown,
  LogOut,
  Cpu,
} from 'lucide-react';
import { api, AuthError } from './api';
import {
  applyAgentEvent,
  historyToTimeline,
  markHitlResolved,
  nextTimelineId,
  sealOpenBlocks,
} from './timeline';
import {
  PROVIDER_META,
  type AuthStatus,
  type ContextMode,
  type DaemonStateResponse,
  type HitlResponse,
  type ProviderKind,
  type SafetyMode,
  type TimelineItem,
  type TreeNode,
  type UsageMetrics,
} from './types';
import { LoginScreen } from './components/LoginScreen';
import { Sidebar } from './components/Sidebar';
import { InspectorDrawer } from './components/InspectorDrawer';
import { TimelineCard } from './components/TimelineCards';
import {
  ConnectModal,
  FilePreviewModal,
  FolderBrowserModal,
  MemoryModal,
  SettingsModal,
} from './components/Modals';

const QUICK_PROMPTS = [
  'Inspect this workspace and summarize the architecture and entry points.',
  'Search the workspace for TODO or FIXME comments and prioritize them.',
  'Check git status and summarize recent changes concisely.',
];

export function App() {
  const [theme, setTheme] = useState<'dark' | 'light'>(() => {
    const saved = localStorage.getItem('local_agent_theme');
    return saved === 'light' ? 'light' : 'dark';
  });

  const [authStatus, setAuthStatus] = useState<AuthStatus | null>(null);
  const [authError, setAuthError] = useState<string | null>(null);
  const [state, setState] = useState<DaemonStateResponse | null>(null);
  const [treeNodes, setTreeNodes] = useState<TreeNode[]>([]);
  const [loadingTree, setLoadingTree] = useState(false);

  const [timeline, setTimeline] = useState<TimelineItem[]>([]);
  const [metrics, setMetrics] = useState<UsageMetrics | null>(null);
  const [isStreaming, setIsStreaming] = useState(false);
  const [statusLine, setStatusLine] = useState<string | null>(null);
  const [waitSeconds, setWaitSeconds] = useState(0);

  const [prompt, setPrompt] = useState('');
  const [redirectText, setRedirectText] = useState('');
  const [showRedirect, setShowRedirect] = useState(false);

  // Responsive drawer & modal state
  const [mobileSidebarOpen, setMobileSidebarOpen] = useState(false);
  const [desktopSidebarOpen, setDesktopSidebarOpen] = useState(true);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [mobileControlsOpen, setMobileControlsOpen] = useState(false);
  const [activeModal, setActiveModal] = useState<
    null | 'settings' | 'memory' | 'connect' | 'folder' | { preview: string }
  >(null);
  const [toast, setToast] = useState<string | null>(null);

  const abortRef = useRef<AbortController | null>(null);
  const chatScrollRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const autoScrollEnabledRef = useRef(true);
  const [showScrollBottom, setShowScrollBottom] = useState(false);

  // Apply dark/light theme class
  useEffect(() => {
    const root = document.documentElement;
    if (theme === 'dark') {
      root.classList.add('dark');
    } else {
      root.classList.remove('dark');
    }
    localStorage.setItem('local_agent_theme', theme);
  }, [theme]);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((cur) => (cur === msg ? null : cur));
    }, 2400);
  }, []);

  const refreshTree = useCallback(async () => {
    setLoadingTree(true);
    try {
      const res = await api.getWorkspaceTree(4, 600);
      setTreeNodes(res.nodes);
    } catch {
      // Ignore tree errors when unauthenticated
    } finally {
      setLoadingTree(false);
    }
  }, []);

  const hydrateState = useCallback(
    async (syncTimeline = false) => {
      const st = await api.getState();
      setState(st);
      if (syncTimeline) {
        setTimeline(historyToTimeline(st.active_history));
      }
      refreshTree();
      return st;
    },
    [refreshTree]
  );

  // Initial auth bootstrap (supports QR `?pair=<token>` link!)
  useEffect(() => {
    let active = true;
    async function bootstrap() {
      const params = new URLSearchParams(window.location.search);
      const pairToken = params.get('pair');
      if (pairToken) {
        try {
          await api.login(pairToken);
        } catch (err) {
          if (active) {
            setAuthError(err instanceof Error ? err.message : 'Pairing token invalid');
          }
        }
        // Strip token from browser URL bar immediately
        params.delete('pair');
        const cleanSearch = params.toString();
        const cleanUrl = `${window.location.pathname}${cleanSearch ? `?${cleanSearch}` : ''}${window.location.hash}`;
        window.history.replaceState({}, '', cleanUrl);
      }

      try {
        const status = await api.authStatus();
        if (!active) return;
        setAuthStatus(status);
        if (status.authenticated) {
          await hydrateState(true);
        }
      } catch (err) {
        if (active) {
          setAuthError(err instanceof Error ? err.message : 'Cannot reach daemon');
        }
      }
    }
    bootstrap();
    return () => {
      active = false;
    };
  }, [hydrateState]);

  // Live waiting timer (super helpful during cold model loads in LM Studio / large quants)
  useEffect(() => {
    if (!isStreaming || !statusLine) {
      setWaitSeconds(0);
      return;
    }
    const started = Date.now();
    const timer = window.setInterval(() => {
      setWaitSeconds(Math.floor((Date.now() - started) / 1000));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [isStreaming, statusLine]);

  // Smart auto-scroll
  useEffect(() => {
    const el = chatScrollRef.current;
    if (!el || !autoScrollEnabledRef.current) return;
    el.scrollTop = el.scrollHeight;
  }, [timeline, statusLine]);

  function handleChatScroll() {
    const el = chatScrollRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const nearBottom = dist < 96;
    autoScrollEnabledRef.current = nearBottom;
    setShowScrollBottom(!nearBottom);
  }

  function scrollToBottom() {
    const el = chatScrollRef.current;
    if (!el) return;
    autoScrollEnabledRef.current = true;
    setShowScrollBottom(false);
    el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' });
  }

  // Keyboard shortcut: Ctrl+. stops active stream
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if ((e.ctrlKey || e.metaKey) && e.key === '.' && isStreaming) {
        e.preventDefault();
        handleStop();
      }
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isStreaming]);

  async function handleSend(overrideText?: string) {
    const text = (overrideText ?? prompt).trim();
    if (!text || isStreaming) return;

    setPrompt('');
    if (composerRef.current) {
      composerRef.current.style.height = 'auto';
    }
    autoScrollEnabledRef.current = true;
    setIsStreaming(true);
    setStatusLine('Starting run…');
    setShowRedirect(false);

    setTimeline((prev) => [
      ...sealOpenBlocks(prev),
      { id: nextTimelineId('user'), kind: 'user', content: text },
    ]);

    const controller = new AbortController();
    abortRef.current = controller;

    try {
      await api.streamRun(
        text,
        state?.active_session_id,
        (ev) => {
          if (ev.type === 'status') {
            setStatusLine(ev.message);
          } else if (ev.type === 'token' || ev.type === 'thinking') {
            setStatusLine(null);
          } else if (ev.type === 'usage_metrics') {
            setMetrics(ev.metrics);
          } else if (ev.type === 'scratchpad_updated') {
            setState((prev) => (prev ? { ...prev, scratchpad: ev.scratchpad } : prev));
          } else if (ev.type === 'complete') {
            setStatusLine(null);
            setState((prev) =>
              prev ? { ...prev, scratchpad: ev.scratchpad, active_session_id: ev.session_id } : prev
            );
          } else if (ev.type === 'user_notification') {
            showToast(`${ev.title}: ${ev.message}`);
          }
          setTimeline((prev) => applyAgentEvent(prev, ev));
        },
        controller.signal
      );
    } catch (err) {
      if (err instanceof AuthError) {
        setAuthStatus((prev) => (prev ? { ...prev, authenticated: false } : prev));
      } else if (!(err instanceof DOMException && err.name === 'AbortError')) {
        const message = err instanceof Error ? err.message : 'Stream disconnected';
        setTimeline((prev) => [
          ...sealOpenBlocks(prev),
          { id: nextTimelineId('err'), kind: 'banner', level: 'error', message },
        ]);
      }
    } finally {
      abortRef.current = null;
      setIsStreaming(false);
      setStatusLine(null);
      setShowRedirect(false);
      setTimeline((prev) => sealOpenBlocks(prev));
      hydrateState(false).catch(() => {});
    }
  }

  async function handleStop() {
    try {
      await api.interruptRun();
    } catch {
      // Fall back to aborting HTTP stream directly
    }
    abortRef.current?.abort();
  }

  async function handleRedirect() {
    const clean = redirectText.trim();
    if (!clean) return;
    try {
      await api.redirectRun(clean);
      setRedirectText('');
      setShowRedirect(false);
      showToast('Redirect guidance sent to running agent');
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Redirect failed');
    }
  }

  async function handleRespondHitl(actionId: string, response: HitlResponse) {
    await api.respondHitl(actionId, response);
    setTimeline((prev) =>
      markHitlResolved(prev, actionId, {
        approved: response.approved,
        feedback: response.feedback ?? undefined,
        answer: response.answer ?? undefined,
      })
    );
  }

  async function patchQuick(patch: Record<string, unknown>, label?: string) {
    try {
      const next = await api.patchConfig(patch);
      setState(next);
      if (label) showToast(label);
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Update failed');
    }
  }

  async function handleNewSession() {
    if (isStreaming) await handleStop();
    await api.resetSession();
    setTimeline([]);
    setMetrics(null);
    await hydrateState(false);
    showToast('Started fresh session');
  }

  async function handleSelectSession(id: string) {
    if (isStreaming) await handleStop();
    try {
      const rec = await api.activateSession(id);
      setTimeline(historyToTimeline(rec.history));
      setMetrics(null);
      await hydrateState(false);
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Could not load session');
    }
  }

  async function handleRenameSession(id: string, title: string) {
    await api.renameSession(id, title);
    await hydrateState(false);
  }

  async function handleDeleteSession(id: string) {
    const res = await api.deleteSession(id);
    if (id === state?.active_session_id) {
      setTimeline([]);
      setMetrics(null);
    }
    await hydrateState(false);
    if (res.active_session_id) {
      showToast('Session deleted');
    }
  }

  function handleMentionFile(relPath: string) {
    const token = `@${relPath} `;
    setPrompt((prev) => (prev.endsWith(' ') || !prev ? `${prev}${token}` : `${prev} ${token}`));
    composerRef.current?.focus();
  }

  async function handleCopyPath(p: string) {
    try {
      await navigator.clipboard.writeText(p);
    } catch {
      const ta = document.createElement('textarea');
      ta.value = p;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      document.body.removeChild(ta);
    }
    showToast(`Copied: ${p}`);
  }

  async function handleLogout() {
    await api.logout();
    const status = await api.authStatus();
    setAuthStatus(status);
    if (!status.authenticated) {
      setState(null);
    }
  }

  const activeProvider = state?.config.active_provider ?? 'magnitude';
  const activeModels = useMemo(() => {
    if (!state) return [];
    return state.saved_models[activeProvider] ?? [state.active_model];
  }, [state, activeProvider]);

  const ctxPercent = useMemo(() => {
    if (!metrics || !metrics.context_window) return 0;
    return Math.min(100, (metrics.estimated_input_tokens / metrics.context_window) * 100);
  }, [metrics]);

  // Loading / Auth Gate
  if (!authStatus) {
    return (
      <div className="h-dvh w-full flex flex-col items-center justify-center bg-slate-950 text-slate-300 gap-3">
        <Loader2 className="w-6 h-6 animate-spin text-indigo-400" />
        <span className="text-xs">Connecting to Local-Agent-Rs workspace…</span>
      </div>
    );
  }

  if (!authStatus.authenticated) {
    return (
      <LoginScreen
        hostname={authStatus.hostname}
        version={authStatus.version}
        initialError={authError}
        onSuccess={async () => {
          const st = await api.authStatus();
          setAuthStatus(st);
          if (st.authenticated) {
            await hydrateState(true);
          }
        }}
      />
    );
  }

  if (!state) {
    return (
      <div className="h-dvh w-full flex flex-col items-center justify-center bg-slate-950 text-slate-300 gap-3">
        <Loader2 className="w-6 h-6 animate-spin text-indigo-400" />
        <span className="text-xs">Loading workspace state…</span>
      </div>
    );
  }

  const shortWorkspace =
    state.workspace_root.split(/[/\\]/).filter(Boolean).slice(-1)[0] || state.workspace_root;

  return (
    <div className="h-dvh w-full flex overflow-hidden bg-white dark:bg-slate-950 text-slate-900 dark:text-slate-100">
      {/* Desktop Left Sidebar */}
      {desktopSidebarOpen && (
        <aside className="hidden lg:block w-72 xl:w-80 shrink-0 h-full">
          <Sidebar
            sessions={state.sessions}
            activeSessionId={state.active_session_id}
            workspaceRoot={state.workspace_root}
            treeNodes={treeNodes}
            loadingTree={loadingTree}
            onNewSession={handleNewSession}
            onSelectSession={handleSelectSession}
            onRenameSession={handleRenameSession}
            onDeleteSession={handleDeleteSession}
            onRefreshTree={refreshTree}
            onOpenFolderBrowser={() => setActiveModal('folder')}
            onPreviewFile={(p) => setActiveModal({ preview: p })}
            onMentionFile={handleMentionFile}
            onCopyPath={handleCopyPath}
          />
        </aside>
      )}

      {/* Mobile Slide-Over Sidebar */}
      {mobileSidebarOpen && (
        <div
          className="fixed inset-0 z-40 lg:hidden flex bg-slate-950/70 backdrop-blur-xs"
          onClick={(e) => {
            if (e.target === e.currentTarget) setMobileSidebarOpen(false);
          }}
        >
          <div className="w-[84vw] max-w-80 h-full shadow-2xl">
            <Sidebar
              sessions={state.sessions}
              activeSessionId={state.active_session_id}
              workspaceRoot={state.workspace_root}
              treeNodes={treeNodes}
              loadingTree={loadingTree}
              onNewSession={handleNewSession}
              onSelectSession={handleSelectSession}
              onRenameSession={handleRenameSession}
              onDeleteSession={handleDeleteSession}
              onRefreshTree={refreshTree}
              onOpenFolderBrowser={() => {
                setMobileSidebarOpen(false);
                setActiveModal('folder');
              }}
              onPreviewFile={(p) => setActiveModal({ preview: p })}
              onMentionFile={handleMentionFile}
              onCopyPath={handleCopyPath}
              onCloseMobile={() => setMobileSidebarOpen(false)}
            />
          </div>
        </div>
      )}

      {/* Center Workspace Column */}
      <div className="flex-1 min-w-0 flex flex-col h-full">
        {/* Top Toolbar (Responsive for Phone + Laptop) */}
        <header className="shrink-0 safe-pt border-b border-slate-200 dark:border-slate-800/90 bg-white/95 dark:bg-slate-950/95 backdrop-blur-md">
          <div className="px-2.5 sm:px-4 h-13 flex items-center justify-between gap-2">
            {/* Left controls */}
            <div className="flex items-center gap-1.5 min-w-0">
              <button
                type="button"
                onClick={() => {
                  if (window.innerWidth < 1024) setMobileSidebarOpen(true);
                  else setDesktopSidebarOpen((v) => !v);
                }}
                className="min-h-10 min-w-10 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 flex items-center justify-center text-slate-600 dark:text-slate-300 cursor-pointer shrink-0"
                title="Toggle sessions & files sidebar"
                aria-label="Toggle sidebar"
              >
                <Menu className="w-5 h-5" />
              </button>

              <div className="min-w-0 flex items-center gap-2">
                <div className="h-7 w-7 rounded-lg bg-gradient-to-br from-sky-500 to-indigo-600 text-white font-bold text-xs flex items-center justify-center shrink-0 shadow-xs">
                  LA
                </div>
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5">
                    <span className="text-xs sm:text-sm font-semibold tracking-tight truncate">
                      {PROVIDER_META[activeProvider].short}
                    </span>
                    <span className="hidden sm:inline text-slate-400">·</span>
                    <span className="hidden sm:inline text-xs font-mono text-slate-500 dark:text-slate-400 truncate max-w-44 lg:max-w-64">
                      {state.active_model}
                    </span>
                  </div>
                  <div className="text-[10px] text-slate-500 truncate sm:hidden">
                    {state.active_model}
                  </div>
                </div>
              </div>
            </div>

            {/* Right action buttons */}
            <div className="flex items-center gap-1 shrink-0">
              {isStreaming && (
                <button
                  type="button"
                  onClick={handleStop}
                  className="min-h-9 px-2.5 sm:px-3 rounded-xl bg-rose-600 hover:bg-rose-500 text-white text-xs font-semibold flex items-center gap-1.5 cursor-pointer shadow-xs"
                >
                  <Square className="w-3.5 h-3.5 fill-current" />
                  <span>Stop</span>
                </button>
              )}

              <button
                type="button"
                onClick={() => setMobileControlsOpen((v) => !v)}
                className={`md:hidden min-h-10 min-w-10 rounded-xl flex items-center justify-center cursor-pointer ${
                  mobileControlsOpen
                    ? 'bg-indigo-500/15 text-indigo-500'
                    : 'hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300'
                }`}
                title="Quick controls"
              >
                <SlidersHorizontal className="w-4 h-4" />
              </button>

              <button
                type="button"
                onClick={() => setActiveModal('connect')}
                className="min-h-10 px-2.5 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 text-emerald-600 dark:text-emerald-400 flex items-center gap-1.5 text-xs font-medium cursor-pointer"
                title="Tailscale URL & Phone QR Pairing"
              >
                <Wifi className="w-4 h-4" />
                <span className="hidden xl:inline">Tailscale QR</span>
              </button>

              <button
                type="button"
                onClick={() => setActiveModal('memory')}
                className="hidden sm:flex min-h-10 min-w-10 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 items-center justify-center text-slate-600 dark:text-slate-300 cursor-pointer"
                title="Long-Term Memory Browser"
              >
                <Database className="w-4 h-4" />
              </button>

              <button
                type="button"
                onClick={() => setActiveModal('settings')}
                className="min-h-10 min-w-10 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 flex items-center justify-center text-slate-600 dark:text-slate-300 cursor-pointer"
                title="5-Provider & Agent Settings"
              >
                <Settings className="w-4 h-4" />
              </button>

              <button
                type="button"
                onClick={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
                className="hidden sm:flex min-h-10 min-w-10 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 items-center justify-center text-slate-600 dark:text-slate-300 cursor-pointer"
                title="Toggle dark/light theme"
              >
                {theme === 'dark' ? <Sun className="w-4 h-4" /> : <Moon className="w-4 h-4" />}
              </button>

              <button
                type="button"
                onClick={() => setInspectorOpen((v) => !v)}
                className={`min-h-10 min-w-10 rounded-xl flex items-center justify-center cursor-pointer ${
                  inspectorOpen
                    ? 'bg-indigo-500/15 text-indigo-500 dark:text-indigo-400'
                    : 'hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300'
                }`}
                title="Toggle Live Inspector"
              >
                <PanelRight className="w-4 h-4" />
              </button>

              {!authStatus.localhost && (
                <button
                  type="button"
                  onClick={handleLogout}
                  className="hidden sm:flex min-h-10 min-w-10 rounded-xl hover:bg-rose-500/15 text-slate-400 hover:text-rose-400 items-center justify-center cursor-pointer"
                  title="Sign out"
                >
                  <LogOut className="w-4 h-4" />
                </button>
              )}
            </div>
          </div>

          {/* Control Strip (always visible on md+, collapsible on phones) */}
          <div
            className={`${
              mobileControlsOpen ? 'flex' : 'hidden md:flex'
            } flex-wrap items-center gap-2 px-3 sm:px-4 py-2 border-t border-slate-200/80 dark:border-slate-800/80 bg-slate-50/70 dark:bg-slate-900/50 text-xs`}
          >
            {/* Provider switcher */}
            <div className="flex items-center gap-1.5">
              <Cpu className="w-3.5 h-3.5 text-slate-400 shrink-0" />
              <select
                value={activeProvider}
                onChange={(e) =>
                  patchQuick(
                    { active_provider: e.target.value as ProviderKind },
                    `Switched provider to ${PROVIDER_META[e.target.value as ProviderKind].short}`
                  )
                }
                className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs"
                aria-label="Provider"
              >
                {(Object.keys(PROVIDER_META) as ProviderKind[]).map((k) => (
                  <option key={k} value={k}>
                    {PROVIDER_META[k].short}
                  </option>
                ))}
              </select>
            </div>

            {/* Active model selector */}
            <select
              value={state.active_model}
              onChange={(e) =>
                patchQuick(
                  {
                    provider_updates: {
                      [activeProvider]: { model: e.target.value },
                    },
                  },
                  `Model → ${e.target.value}`
                )
              }
              className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs font-mono max-w-44 sm:max-w-56"
              aria-label="Model"
            >
              {activeModels.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>

            {/* Context Mode */}
            <div className="flex items-center gap-1">
              <Gauge className="w-3.5 h-3.5 text-slate-400" />
              <select
                value={state.config.context_mode}
                onChange={(e) =>
                  patchQuick({ context_mode: e.target.value as ContextMode })
                }
                className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs"
                aria-label="Context Mode"
              >
                <option value="low">Low 16k</option>
                <option value="normal">Normal 64k</option>
                <option value="high">High 128k+</option>
              </select>
            </div>

            {/* Safety Mode */}
            <div className="flex items-center gap-1">
              <Shield className="w-3.5 h-3.5 text-slate-400" />
              <select
                value={state.config.safety_mode}
                onChange={(e) =>
                  patchQuick({ safety_mode: e.target.value as SafetyMode })
                }
                className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs"
                aria-label="Safety Mode"
              >
                <option value="safe">Safe (HITL)</option>
                <option value="auto">Auto</option>
                <option value="strict">Strict</option>
              </select>
            </div>

            {/* Thinking Toggle */}
            <button
              type="button"
              onClick={() =>
                patchQuick({ enable_thinking: !state.config.agents.enable_thinking })
              }
              className={`h-8 px-2.5 rounded-lg border text-xs font-medium flex items-center gap-1.5 transition cursor-pointer ${
                state.config.agents.enable_thinking
                  ? 'border-indigo-500/40 bg-indigo-500/15 text-indigo-600 dark:text-indigo-300'
                  : 'border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-slate-500'
              }`}
            >
              <Brain className="w-3.5 h-3.5" />
              Thinking {state.config.agents.enable_thinking ? 'ON' : 'OFF'}
            </button>

            {/* Critic Toggle */}
            <button
              type="button"
              onClick={() =>
                patchQuick({ critic_enabled: !state.config.agents.critic_enabled })
              }
              className={`h-8 px-2.5 rounded-lg border text-xs font-medium flex items-center gap-1.5 transition cursor-pointer ${
                state.config.agents.critic_enabled
                  ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-600 dark:text-emerald-300'
                  : 'border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-slate-500'
              }`}
            >
              <CheckCircle2 className="w-3.5 h-3.5" />
              Critic {state.config.agents.critic_enabled ? 'ON' : 'OFF'}
            </button>

            {/* Workspace Root Picker Pill */}
            <button
              type="button"
              onClick={() => setActiveModal('folder')}
              className="h-8 px-2.5 rounded-lg border border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 hover:border-sky-500/60 text-xs font-mono text-slate-600 dark:text-slate-300 flex items-center gap-1.5 max-w-48 cursor-pointer"
              title={state.workspace_root}
            >
              <FolderOpen className="w-3.5 h-3.5 text-amber-400 shrink-0" />
              <span className="truncate">{shortWorkspace}</span>
            </button>

            {/* Mobile-only extras inside Quick Controls */}
            <button
              type="button"
              onClick={() => setActiveModal('memory')}
              className="sm:hidden h-8 px-2.5 rounded-lg border border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-xs flex items-center gap-1.5 cursor-pointer"
            >
              <Database className="w-3.5 h-3.5" />
              Memory
            </button>
            <button
              type="button"
              onClick={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
              className="sm:hidden h-8 px-2.5 rounded-lg border border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-xs flex items-center gap-1.5 cursor-pointer"
            >
              {theme === 'dark' ? <Sun className="w-3.5 h-3.5" /> : <Moon className="w-3.5 h-3.5" />}
              {theme === 'dark' ? 'Light' : 'Dark'}
            </button>
            {!authStatus.localhost && (
              <button
                type="button"
                onClick={handleLogout}
                className="sm:hidden h-8 px-2.5 rounded-lg border border-rose-500/40 text-rose-400 bg-white dark:bg-slate-950 text-xs flex items-center gap-1.5 cursor-pointer"
              >
                <LogOut className="w-3.5 h-3.5" />
                Sign Out
              </button>
            )}
          </div>
        </header>

        {/* Scrollable Chat Timeline Canvas */}
        <main
          ref={chatScrollRef}
          onScroll={handleChatScroll}
          className="relative flex-1 overflow-y-auto px-3 sm:px-6 py-4 sm:py-6"
        >
          <div className="max-w-3xl mx-auto space-y-3.5">
            {timeline.length === 0 ? (
              <div className="pt-8 sm:pt-14 pb-6 text-center space-y-6">
                <div className="inline-flex h-14 w-14 rounded-2xl bg-gradient-to-br from-sky-500/20 via-indigo-500/20 to-purple-500/20 border border-indigo-400/30 items-center justify-center text-sky-400 shadow-lg">
                  <Sparkles className="w-7 h-7" />
                </div>
                <div className="space-y-1.5">
                  <h1 className="text-xl sm:text-2xl font-semibold tracking-tight">
                    Local-Agent-Rs Workspace
                  </h1>
                  <p className="text-xs sm:text-sm text-slate-500 dark:text-slate-400 max-w-md mx-auto leading-relaxed">
                    Connected to <strong className="text-slate-700 dark:text-slate-200">{authStatus.hostname}</strong>{' '}
                    using <span className="font-mono text-indigo-500 dark:text-sky-300">{PROVIDER_META[activeProvider].short}</span>.
                    Workspace: <span className="font-mono">{shortWorkspace}</span>.
                  </p>
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5 text-left max-w-2xl mx-auto">
                  {QUICK_PROMPTS.map((q) => (
                    <button
                      key={q}
                      type="button"
                      onClick={() => handleSend(q)}
                      className="rounded-2xl border border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-slate-900/60 hover:border-indigo-500/50 hover:bg-indigo-500/5 p-3.5 text-xs text-slate-700 dark:text-slate-300 leading-relaxed transition cursor-pointer"
                    >
                      {q}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              timeline.map((item) => (
                <TimelineCard
                  key={item.id}
                  item={item}
                  showThinking={state.config.agents.enable_thinking}
                  onRespondHitl={handleRespondHitl}
                />
              ))
            )}

            {/* Live Cold-Load / Status Progress Indicator */}
            {isStreaming && statusLine && (
              <div className="rounded-xl border border-sky-500/25 bg-sky-500/5 px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs text-sky-600 dark:text-sky-300">
                <div className="flex items-center gap-2 min-w-0">
                  <Loader2 className="w-4 h-4 animate-spin shrink-0" />
                  <span className="truncate">{statusLine}</span>
                </div>
                {waitSeconds >= 2 && (
                  <span className="font-mono text-[11px] shrink-0 opacity-80">
                    {waitSeconds}s
                  </span>
                )}
              </div>
            )}
          </div>

          {showScrollBottom && (
            <button
              type="button"
              onClick={scrollToBottom}
              className="fixed bottom-32 right-5 z-20 h-10 w-10 rounded-full bg-indigo-600 text-white shadow-lg flex items-center justify-center hover:bg-indigo-500 cursor-pointer"
              title="Scroll to latest"
            >
              <ChevronDown className="w-5 h-5" />
            </button>
          )}
        </main>

        {/* Composer + Inline Redirect + F5 Live Telemetry Footer */}
        <footer className="shrink-0 border-t border-slate-200 dark:border-slate-800/90 bg-white/95 dark:bg-slate-950/95 backdrop-blur-md px-3 sm:px-6 pt-2.5 safe-pb">
          <div className="max-w-3xl mx-auto space-y-2">
            {/* Lightweight Inline Redirect Bar while running */}
            {isStreaming && (
              <div className="flex items-center gap-2">
                {!showRedirect ? (
                  <div className="flex items-center gap-2 w-full justify-between text-xs">
                    <button
                      type="button"
                      onClick={() => setShowRedirect(true)}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-sky-500/35 bg-sky-500/10 text-sky-600 dark:text-sky-300 hover:bg-sky-500/20 cursor-pointer"
                    >
                      <CornerDownRight className="w-3.5 h-3.5" />
                      Redirect Agent
                    </button>
                    <button
                      type="button"
                      onClick={handleStop}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-rose-600 hover:bg-rose-500 text-white font-medium cursor-pointer"
                    >
                      <Square className="w-3 h-3 fill-current" />
                      Stop (Ctrl+.)
                    </button>
                  </div>
                ) : (
                  <div className="flex items-center gap-2 w-full">
                    <input
                      value={redirectText}
                      onChange={(e) => setRedirectText(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') handleRedirect();
                        if (e.key === 'Escape') setShowRedirect(false);
                      }}
                      placeholder="Steer the active run without aborting (e.g. 'focus only on auth.rs')..."
                      autoFocus
                      className="flex-1 px-3 py-2 rounded-xl bg-slate-50 dark:bg-slate-900 border border-sky-500/50 text-xs focus:outline-none"
                    />
                    <button
                      type="button"
                      onClick={handleRedirect}
                      className="min-h-9 px-3 rounded-xl bg-sky-600 text-white text-xs font-medium cursor-pointer"
                    >
                      Send
                    </button>
                    <button
                      type="button"
                      onClick={() => setShowRedirect(false)}
                      className="min-h-9 px-2.5 rounded-xl border border-slate-300 dark:border-slate-700 text-xs cursor-pointer"
                    >
                      Cancel
                    </button>
                  </div>
                )}
              </div>
            )}

            {/* Multi-line Composer */}
            <div className="flex items-end gap-2 rounded-2xl border border-slate-300 dark:border-slate-700/90 bg-slate-50 dark:bg-slate-900/90 p-1.5 focus-within:border-indigo-500 focus-within:ring-2 focus-within:ring-indigo-500/25 transition">
              <textarea
                ref={composerRef}
                rows={1}
                value={prompt}
                onChange={(e) => {
                  setPrompt(e.target.value);
                  e.target.style.height = 'auto';
                  e.target.style.height = `${Math.min(e.target.scrollHeight, 160)}px`;
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && !e.shiftKey && window.innerWidth >= 768) {
                    e.preventDefault();
                    handleSend();
                  }
                }}
                placeholder="Ask, @file, or run commands…"
                className="flex-1 resize-none overflow-y-hidden bg-transparent px-2.5 py-2 text-sm leading-6 text-slate-900 dark:text-white placeholder-slate-400 focus:outline-none min-h-10 max-h-40"
              />
              <button
                type="button"
                disabled={isStreaming || !prompt.trim()}
                onClick={() => handleSend()}
                className="min-h-10 min-w-10 px-3 rounded-xl bg-indigo-600 hover:bg-indigo-500 disabled:opacity-40 text-white flex items-center justify-center gap-1.5 transition cursor-pointer shrink-0"
                aria-label="Send prompt"
              >
                <Send className="w-4 h-4" />
                <span className="hidden sm:inline text-xs font-semibold">Send</span>
              </button>
            </div>

            {/* F5 Live Telemetry Footer */}
            <div className="flex items-center justify-between flex-wrap gap-x-3 gap-y-1 text-[11px] text-slate-500 dark:text-slate-400 px-1">
              <div className="flex items-center gap-2 min-w-0">
                <span className="font-mono">
                  ctx{' '}
                  {metrics
                    ? `${metrics.estimated_input_tokens.toLocaleString()} / ${metrics.context_window.toLocaleString()} (${ctxPercent.toFixed(1)}%)`
                    : `0 / ${state.context_window.toLocaleString()}`}
                </span>
                <div className="hidden sm:block w-20 h-1.5 rounded-full bg-slate-200 dark:bg-slate-800 overflow-hidden">
                  <div
                    className={`h-full transition-all ${
                      ctxPercent > 85
                        ? 'bg-rose-500'
                        : ctxPercent > 65
                          ? 'bg-amber-500'
                          : 'bg-indigo-500'
                    }`}
                    style={{ width: `${ctxPercent}%` }}
                  />
                </div>
              </div>
              <div className="flex items-center gap-2.5 font-mono">
                {metrics?.ttft_ms != null && <span>TTFT {metrics.ttft_ms}ms</span>}
                {metrics?.tok_per_sec != null && (
                  <span className="text-emerald-600 dark:text-emerald-400">
                    {metrics.tok_per_sec.toFixed(1)} tok/s
                  </span>
                )}
                <span className="hidden sm:inline opacity-65">v{state.version}</span>
              </div>
            </div>
          </div>
        </footer>
      </div>

      {/* Desktop Right Live Inspector */}
      {inspectorOpen && (
        <aside className="hidden xl:block w-80 shrink-0 h-full">
          <InspectorDrawer
            scratchpad={state.scratchpad}
            onPreviewFile={(p) => setActiveModal({ preview: p })}
            onClose={() => setInspectorOpen(false)}
          />
        </aside>
      )}

      {/* Mobile/Tablet Slide-Over Inspector */}
      {inspectorOpen && (
        <div
          className="fixed inset-0 z-40 xl:hidden flex justify-end bg-slate-950/70 backdrop-blur-xs"
          onClick={(e) => {
            if (e.target === e.currentTarget) setInspectorOpen(false);
          }}
        >
          <div className="w-[86vw] max-w-96 h-full shadow-2xl">
            <InspectorDrawer
              scratchpad={state.scratchpad}
              onPreviewFile={(p) => {
                setInspectorOpen(false);
                setActiveModal({ preview: p });
              }}
              onClose={() => setInspectorOpen(false)}
            />
          </div>
        </div>
      )}

      {/* Modals */}
      {activeModal === 'settings' && (
        <SettingsModal
          state={state}
          onClose={() => setActiveModal(null)}
          onSaved={(next) => {
            setState(next);
            showToast('Settings saved');
          }}
        />
      )}
      {activeModal === 'memory' && <MemoryModal onClose={() => setActiveModal(null)} />}
      {activeModal === 'connect' && <ConnectModal onClose={() => setActiveModal(null)} />}
      {activeModal === 'folder' && (
        <FolderBrowserModal
          currentRoot={state.workspace_root}
          onClose={() => setActiveModal(null)}
          onSelected={(next) => {
            setState(next);
            refreshTree();
            showToast(`Workspace → ${next.workspace_root}`);
          }}
        />
      )}
      {activeModal && typeof activeModal === 'object' && 'preview' in activeModal && (
        <FilePreviewModal
          filePath={activeModal.preview}
          onClose={() => setActiveModal(null)}
          onMention={handleMentionFile}
        />
      )}

      {/* Toast */}
      {toast && (
        <div className="fixed bottom-24 left-1/2 -translate-x-1/2 z-50 px-4 py-2 rounded-xl bg-slate-900 dark:bg-slate-100 text-white dark:text-slate-900 text-xs font-medium shadow-xl border border-slate-700/50 max-w-[90vw] truncate">
          {toast}
        </div>
      )}
    </div>
  );
}
export default App;

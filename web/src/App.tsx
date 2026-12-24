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
  Globe,
  BookOpen,
  MonitorSmartphone,
  Zap,
  Layers,
  AlertTriangle,
  Paperclip,
  FileText,
  Clock,
  X,
  FolderPlus,
} from 'lucide-react';
import { api, AuthError, LocalModelBusyError } from './api';
import {
  applyAgentEvent,
  markHitlResolved,
  nextTimelineId,
  sealOpenBlocks,
  storedEventsToTimeline,
} from './timeline';
import {
  PROVIDER_META,
  type AgentEvent,
  type ArtifactRecord,
  type AssistantMode,
  type AttachmentRef,
  type AuthStatus,
  type ContextMode,
  type DaemonStateResponse,
  type HitlResponse,
  type LocalLockConflict,
  type ProviderKind,
  type SafetyMode,
  type SessionOverrides,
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
import { DevicesModal, LocalBusyModal, SkillsModal } from './components/V15Modals';
import { ArtifactDrawer } from './components/ArtifactDrawer';
import { SchedulesModal } from './components/SchedulesModal';
import {
  useVoiceRecorder,
  VoiceButtons,
  VoicePlayer,
  VoiceStatusBanner,
} from './components/VoiceBar';

const QUICK_PROMPTS = [
  'Research the latest developments in local LLMs and write a structured briefing with sources.',
  'Draft a rich 2,500-word story chapter in chapters/ch1.md and track continuity in working memory.',
  'Inspect this workspace, summarize key files, and suggest practical next improvements.',
];

function getOrCreateClientId(): string {
  try {
    const existing = sessionStorage.getItem('local_agent_client_id');
    if (existing) return existing;
    const generated = `tab_${Math.random().toString(36).slice(2, 10)}_${Date.now().toString(36)}`;
    sessionStorage.setItem('local_agent_client_id', generated);
    return generated;
  } catch {
    return `tab_${Date.now().toString(36)}`;
  }
}

function getSavedTabSessionId(): string | undefined {
  try {
    return sessionStorage.getItem('local_agent_session_id') || undefined;
  } catch {
    return undefined;
  }
}

function saveTabSessionId(sid: string) {
  try {
    sessionStorage.setItem('local_agent_session_id', sid);
  } catch {
    // Ignore private-mode storage restrictions
  }
}

export function App() {
  const clientIdRef = useRef<string>(getOrCreateClientId());
  const sessionIdRef = useRef<string | undefined>(getSavedTabSessionId());
  const runSeqRef = useRef<number>(0);
  const hydrateSeqRef = useRef<number>(0);
  const selectSeqRef = useRef<number>(0);

  const [theme, setTheme] = useState<'dark' | 'light'>(() => {
    const saved = localStorage.getItem('local_agent_theme');
    return saved === 'light' ? 'light' : 'dark';
  });

  const [authStatus, setAuthStatus] = useState<AuthStatus | null>(null);
  const [authError, setAuthError] = useState<string | null>(null);
  const [bootError, setBootError] = useState<string | null>(null);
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

  // Presence & 409 Local Busy Conflict state
  const [presenceDevicesCount, setPresenceDevicesCount] = useState(1);
  const [localLock, setLocalLock] = useState<LocalLockConflict | null>(null);
  const [busyConflict, setBusyConflict] = useState<{
    conflict: LocalLockConflict;
    pendingPrompt: string;
  } | null>(null);

  // Responsive drawer & modal state
  const [mobileSidebarOpen, setMobileSidebarOpen] = useState(false);
  const [desktopSidebarOpen, setDesktopSidebarOpen] = useState(true);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [mobileControlsOpen, setMobileControlsOpen] = useState(false);
  const [activeModal, setActiveModal] = useState<
    | null
    | 'settings'
    | 'memory'
    | 'connect'
    | 'folder'
    | 'skills'
    | 'devices'
    | 'schedules'
    | { preview: string }
  >(null);
  const [toast, setToast] = useState<string | null>(null);

  // v2.0 Artifacts, Streaming Uploads & Remote Voice state
  const [artifacts, setArtifacts] = useState<ArtifactRecord[]>([]);
  const [artifactDrawerOpen, setArtifactDrawerOpen] = useState(false);
  const [activeArtifactId, setActiveArtifactId] = useState<string | null>(null);
  const [pendingAttachments, setPendingAttachments] = useState<AttachmentRef[]>([]);
  const [uploadingFiles, setUploadingFiles] = useState(false);
  const [dragActive, setDragActive] = useState(false);
  const [handsFreeVoice, setHandsFreeVoice] = useState(false);
  const [voiceSpeaking, setVoiceSpeaking] = useState(false);
  const [magicDnsHttpsUrl, setMagicDnsHttpsUrl] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const voiceSpeechBufRef = useRef('');
  const handsFreeRef = useRef(false);
  handsFreeRef.current = handsFreeVoice;
  const stateRef = useRef<DaemonStateResponse | null>(null);
  stateRef.current = state;
  const voicePlayerRef = useRef<VoicePlayer | null>(null);
  if (!voicePlayerRef.current) {
    voicePlayerRef.current = new VoicePlayer(
      (sp) => setVoiceSpeaking(sp),
      () => stateRef.current?.config.voice,
      (err) => {
        setToast(err);
      }
    );
  }
  const handleSendRef = useRef<(overrideText?: string) => Promise<void>>(async () => {});
  const voice = useVoiceRecorder({
    voiceCfg: state?.config.voice,
    isStreaming,
    speaking: voiceSpeaking,
    handsFree: handsFreeVoice,
    onUnlockAudio: () => voicePlayerRef.current?.unlock(),
    onStopSpeaking: () => voicePlayerRef.current?.stop(),
    onTranscriptReady: (txt, autoSend) => {
      if (autoSend) {
        void handleSendRef.current(txt);
      } else {
        setPrompt((prev) => (prev ? `${prev} ${txt}` : txt));
        composerRef.current?.focus();
      }
    },
    magicDnsHttpsUrl,
  });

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

  // Abort active SSE stream on unmount
  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((cur) => (cur === msg ? null : cur));
    }, 2600);
  }, []);

  const refreshTree = useCallback(async (sid?: string) => {
    const targetSid = sid ?? sessionIdRef.current;
    setLoadingTree(true);
    try {
      const res = await api.getWorkspaceTree(4, 600, targetSid);
      setTreeNodes(res.nodes);
    } catch {
      // Ignore tree errors when unauthenticated
    } finally {
      setLoadingTree(false);
    }
  }, []);

  const handleStreamEvent = useCallback(
    (ev: AgentEvent) => {
      if (ev.type === 'status') {
        setStatusLine(ev.message);
      } else if (ev.type === 'token' || ev.type === 'thinking') {
        setStatusLine(null);
        if (ev.type === 'token' && handsFreeRef.current) {
          voiceSpeechBufRef.current += ev.content;
          const m = voiceSpeechBufRef.current.match(/^([\s\S]*?[.!?])(\s+|$)([\s\S]*)$/);
          if (m && m[1].trim().length >= 20 && !voiceSpeechBufRef.current.includes('```')) {
            voicePlayerRef.current?.enqueueText(m[1]);
            voiceSpeechBufRef.current = m[3] ?? '';
          }
        }
      } else if (ev.type === 'artifact_updated') {
        setArtifacts((prev) => {
          const rest = prev.filter((a) => a.id !== ev.artifact.id);
          return [ev.artifact, ...rest];
        });
        setActiveArtifactId(ev.artifact.id);
      } else if (ev.type === 'usage_metrics') {
        setMetrics(ev.metrics);
      } else if (ev.type === 'scratchpad_updated') {
        setState((prev) => (prev ? { ...prev, scratchpad: ev.scratchpad } : prev));
      } else if (ev.type === 'capabilities_routed') {
        setState((prev) => {
          if (!prev) return prev;
          const existing = prev.session_overrides.missing_skill_suggestions ?? [];
          const incoming = ev.missing_suggestions ?? [];
          const mergedSug = [...existing];
          for (const s of incoming) {
            if (!mergedSug.some((e) => e.suggested_name === s.suggested_name)) {
              mergedSug.push(s);
            }
          }
          return {
            ...prev,
            enabled_skills_count: ev.active_skills.length,
            session_overrides: {
              ...prev.session_overrides,
              active_skills: ev.active_skills,
              injected_skills: ev.injected_skills,
              active_tool_groups: ev.active_tool_groups,
              missing_skill_suggestions: mergedSug,
            },
          };
        });
      } else if (ev.type === 'complete') {
        setStatusLine(null);
        if (handsFreeRef.current && voiceSpeechBufRef.current.trim()) {
          voicePlayerRef.current?.enqueueText(voiceSpeechBufRef.current);
          voiceSpeechBufRef.current = '';
        }
        setState((prev) =>
          prev ? { ...prev, scratchpad: ev.scratchpad, active_session_id: ev.session_id } : prev
        );
      } else if (ev.type === 'user_notification') {
        showToast(`${ev.title}: ${ev.message}`);
      }
      setTimeline((prev) => applyAgentEvent(prev, ev));
    },
    [showToast]
  );

  const hydrateStateRef = useRef<((syncTimeline?: boolean, explicitSessionId?: string) => Promise<DaemonStateResponse | null>) | null>(null);

  const attachToRunningSession = useCallback(
    async (sid: string) => {
      const mySeq = ++runSeqRef.current;
      abortRef.current?.abort();
      const controller = new AbortController();
      abortRef.current = controller;
      setIsStreaming(true);
      setStatusLine('Reconnecting to active run…');
      try {
        await api.subscribeSessionEvents(
          sid,
          (ev) => {
            if (runSeqRef.current !== mySeq) return;
            handleStreamEvent(ev);
          },
          controller.signal
        );
      } catch (err) {
        if (runSeqRef.current !== mySeq) return;
        if (err instanceof AuthError) {
          setAuthStatus((prev) => (prev ? { ...prev, authenticated: false } : prev));
        }
      } finally {
        if (runSeqRef.current === mySeq) {
          abortRef.current = null;
          setIsStreaming(false);
          setStatusLine(null);
          setTimeline((prev) => sealOpenBlocks(prev, true));
          hydrateStateRef.current?.(false, sid).catch(() => {});
        }
      }
    },
    [handleStreamEvent]
  );

  const hydrateState = useCallback(
    async (syncTimeline = false, explicitSessionId?: string) => {
      const myHydrateSeq = ++hydrateSeqRef.current;
      const sid = explicitSessionId ?? sessionIdRef.current;
      const st = await api.getState(sid);
      // Guard against stale background hydrations overwriting a newer session switch
      if (hydrateSeqRef.current !== myHydrateSeq) {
        return null;
      }
      sessionIdRef.current = st.active_session_id;
      saveTabSessionId(st.active_session_id);
      setState(st);
      setPresenceDevicesCount(Math.max(1, st.connected_devices_count ?? 1));
      setLocalLock(st.local_lock ?? null);
      if (syncTimeline) {
        setTimeline(storedEventsToTimeline(st.active_timeline_events, st.active_history));
      }
      refreshTree(st.active_session_id);
      api
        .listArtifacts(st.active_session_id)
        .then((res) => setArtifacts(res.artifacts))
        .catch(() => {});
      api
        .getServerInfo()
        .then((info) => {
          if (info.tailscale_dns) {
            setMagicDnsHttpsUrl(`https://${info.tailscale_dns.replace(/\.$/, '')}`);
          }
        })
        .catch(() => {});
      if (syncTimeline && st.is_running) {
        attachToRunningSession(st.active_session_id);
      }
      return st;
    },
    [refreshTree, attachToRunningSession]
  );

  hydrateStateRef.current = hydrateState;

  const bootstrap = useCallback(async () => {
    setBootError(null);
    const params = new URLSearchParams(window.location.search);
    const pairToken = params.get('pair');
    if (pairToken) {
      try {
        await api.login(pairToken);
      } catch (err) {
        setAuthError(err instanceof Error ? err.message : 'Pairing token invalid');
      }
      params.delete('pair');
      const cleanSearch = params.toString();
      const cleanUrl = `${window.location.pathname}${cleanSearch ? `?${cleanSearch}` : ''}${window.location.hash}`;
      window.history.replaceState({}, '', cleanUrl);
    }

    try {
      const status = await api.authStatus();
      setAuthStatus(status);
      if (status.authenticated) {
        await hydrateState(true);
      }
    } catch (err) {
      setBootError(err instanceof Error ? err.message : 'Cannot reach Local-Agent-Rs daemon');
    }
  }, [hydrateState]);

  useEffect(() => {
    bootstrap();
  }, [bootstrap]);

  // Multi-device Presence Heartbeat (every 10s) + instant leave beacon on tab close
  const currentSessionId = state?.active_session_id;
  useEffect(() => {
    if (!authStatus?.authenticated || !currentSessionId) return;
    const cid = clientIdRef.current;
    let active = true;

    const beat = () => {
      api
        .presenceHeartbeat(cid, currentSessionId)
        .then((res) => {
          if (!active) return;
          setPresenceDevicesCount(Math.max(1, res.connected_devices_count));
          setLocalLock(res.local_lock);
        })
        .catch(() => {});
    };

    beat();
    const timer = window.setInterval(beat, 10_000);
    const onPageHide = () => {
      api.presenceLeaveBeacon(cid);
    };
    window.addEventListener('pagehide', onPageHide);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener('pagehide', onPageHide);
    };
  }, [authStatus?.authenticated, currentSessionId]);

  // Live waiting timer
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
  }, [isStreaming, currentSessionId]);

  async function handleUploadFiles(files: FileList | File[]) {
    const arr = Array.from(files);
    if (!arr.length) return;
    const sid = sessionIdRef.current ?? state?.active_session_id;
    if (!sid) return;
    setUploadingFiles(true);
    try {
      const res = await api.uploadFiles(sid, arr);
      setPendingAttachments((prev) => [...prev, ...res.attachments]);
      showToast(`Attached ${res.count} file(s)`);
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'File upload failed');
    } finally {
      setUploadingFiles(false);
    }
  }

  async function handlePromoteToArtifact(content: string) {
    const sid = sessionIdRef.current ?? state?.active_session_id;
    if (!sid) return;
    const firstLine =
      content
        .split('\n')
        .map((l) => l.replace(/^#+\s*/, '').trim())
        .find((l) => l.length > 0)
        ?.slice(0, 56) || 'Assistant Output';
    try {
      const res = await api.createArtifact(sid, {
        title: firstLine,
        kind: 'document',
        content,
      });
      setArtifacts((prev) => [res.artifact, ...prev.filter((a) => a.id !== res.artifact.id)]);
      setActiveArtifactId(res.artifact.id);
      setArtifactDrawerOpen(true);
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Could not create artifact');
    }
  }

  async function handleSend(overrideText?: string) {
    const rawText = (overrideText ?? prompt).trim();
    const attached = overrideText ? [] : pendingAttachments;
    const text =
      rawText ||
      (attached.length > 0
        ? `Please inspect the attached file(s): ${attached.map((a) => a.filename).join(', ')}`
        : '');
    if (!text || isStreaming) return;

    const mySeq = ++runSeqRef.current;
    const userMsgId = nextTimelineId('user');
    voiceSpeechBufRef.current = '';
    if (!overrideText) {
      setPrompt('');
      setPendingAttachments([]);
    }
    if (composerRef.current) {
      composerRef.current.style.height = 'auto';
    }
    autoScrollEnabledRef.current = true;
    setIsStreaming(true);
    setStatusLine('Starting run…');
    setShowRedirect(false);

    setTimeline((prev) => [
      ...sealOpenBlocks(prev),
      { id: userMsgId, kind: 'user', content: text, attachments: attached },
    ]);

    const controller = new AbortController();
    abortRef.current = controller;

    try {
      await api.streamRun(
        text,
        sessionIdRef.current ?? state?.active_session_id,
        clientIdRef.current,
        (ev) => {
          if (runSeqRef.current !== mySeq) return;
          handleStreamEvent(ev);
        },
        controller.signal,
        attached
      );
    } catch (err) {
      if (runSeqRef.current !== mySeq) return;
      if (err instanceof AuthError) {
        setAuthStatus((prev) => (prev ? { ...prev, authenticated: false } : prev));
      } else if (err instanceof LocalModelBusyError) {
        // Roll back the optimistic user bubble and show the friendly 409 conflict modal
        setTimeline((prev) => prev.filter((item) => item.id !== userMsgId));
        setLocalLock(err.lock);
        setBusyConflict({ conflict: err.lock, pendingPrompt: text });
      } else if (!(err instanceof DOMException && err.name === 'AbortError')) {
        const message = err instanceof Error ? err.message : 'Stream disconnected';
        setTimeline((prev) => [
          ...sealOpenBlocks(prev, true),
          { id: nextTimelineId('err'), kind: 'banner', level: 'error', message },
        ]);
      }
    } finally {
      if (runSeqRef.current === mySeq) {
        abortRef.current = null;
        setIsStreaming(false);
        setStatusLine(null);
        setShowRedirect(false);
        setTimeline((prev) => sealOpenBlocks(prev, true));
        hydrateState(false).catch(() => {});
      }
    }
  }
  handleSendRef.current = handleSend;

  async function handleStop() {
    const activeController = abortRef.current;
    try {
      await api.interruptRun(sessionIdRef.current ?? state?.active_session_id);
      // Give the daemon up to 1.5s to flush the `interrupted` event and drop ActiveRunGuard cleanly
      // before falling back to a client-side HTTP abort.
      window.setTimeout(() => {
        if (abortRef.current === activeController) {
          activeController?.abort();
        }
      }, 1500);
    } catch {
      // Fall back to aborting HTTP stream directly if interrupt endpoint failed
      activeController?.abort();
    }
  }

  async function handleRedirect() {
    const clean = redirectText.trim();
    if (!clean) return;
    try {
      await api.redirectRun(clean, sessionIdRef.current ?? state?.active_session_id);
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

  async function patchSession(patch: SessionOverrides, label?: string): Promise<boolean> {
    const sid = sessionIdRef.current ?? state?.active_session_id;
    if (!sid) return false;
    try {
      const next = await api.patchSessionSettings(sid, patch);
      setState(next);
      setLocalLock(next.local_lock ?? null);
      if (patch.workspace_root) {
        refreshTree(sid);
      }
      if (label) showToast(label);
      return true;
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Session update failed');
      return false;
    }
  }

  async function patchGlobalQuick(patch: Record<string, unknown>, label?: string) {
    try {
      const next = await api.patchConfig(patch);
      // Re-hydrate for our tab's active session so our session overrides stay intact
      await hydrateState(false, sessionIdRef.current ?? next.active_session_id);
      if (label) showToast(label);
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Update failed');
    }
  }

  async function handleNewSession() {
    // Use POST /v1/sessions (isolated persisted session) so creating a new chat on Tab A
    // NEVER kills or hijacks a running session on Tab/Device B!
    try {
      const created = await api.createSession();
      runSeqRef.current += 1;
      hydrateSeqRef.current += 1;
      abortRef.current?.abort();
      abortRef.current = null;
      setIsStreaming(false);
      setStatusLine(null);
      sessionIdRef.current = created.id;
      saveTabSessionId(created.id);
      setTimeline([]);
      setMetrics(null);
      await hydrateState(false, created.id);
      showToast('Started fresh session');
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Could not create session');
    }
  }

  async function handleSelectSession(id: string) {
    if (id === state?.active_session_id) return;
    const mySelect = ++selectSeqRef.current;
    try {
      const rec = await api.activateSession(id);
      if (selectSeqRef.current !== mySelect) return;
      // Detach THIS tab's SSE stream only after the new session is confirmed
      runSeqRef.current += 1;
      hydrateSeqRef.current += 1;
      abortRef.current?.abort();
      abortRef.current = null;
      setIsStreaming(false);
      setStatusLine(null);
      sessionIdRef.current = id;
      saveTabSessionId(id);
      setTimeline(storedEventsToTimeline(rec.timeline_events, rec.history));
      setMetrics(null);
      const st = await hydrateState(false, id);
      if (selectSeqRef.current === mySelect && st?.is_running) {
        attachToRunningSession(id);
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Could not load session');
    }
  }

  async function handleRenameSession(id: string, title: string) {
    try {
      await api.renameSession(id, title);
      await hydrateState(false);
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Rename failed');
    }
  }

  async function handleDeleteSession(id: string) {
    try {
      const deletingActive = id === state?.active_session_id;
      await api.deleteSession(id);
      if (deletingActive) {
        // Create an isolated fresh session for THIS tab instead of adopting another tab's global active_session_id
        runSeqRef.current += 1;
        hydrateSeqRef.current += 1;
        abortRef.current?.abort();
        abortRef.current = null;
        setIsStreaming(false);
        setStatusLine(null);
        const created = await api.createSession();
        sessionIdRef.current = created.id;
        saveTabSessionId(created.id);
        setTimeline([]);
        setMetrics(null);
        await hydrateState(false, created.id);
      } else {
        await hydrateState(false);
      }
      showToast('Session deleted');
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Delete failed');
    }
  }

  function handleMentionFile(relPath: string) {
    const token = `@${relPath} `;
    setPrompt((prev) => (prev.endsWith(' ') || !prev ? `${prev}${token}` : `${prev} ${token}`));
    composerRef.current?.focus();
  }

  function handleInsertSkillCommand(skillName: string) {
    const prefix = `/skill ${skillName} `;
    setPrompt((prev) => (prev.trim() ? `${prefix}${prev}` : prefix));
    composerRef.current?.focus();
  }

  function handleDraftMissingSkill(suggestion: {
    suggested_name: string;
    reason: string;
    search_query: string;
  }) {
    setPrompt(
      `/skill skill-creator Create a concise, practical local Agent Skill named "${suggestion.suggested_name}" in my LocalAgent skills directory. Reason needed: ${suggestion.reason}`
    );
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
    runSeqRef.current += 1;
    abortRef.current?.abort();
    abortRef.current = null;
    setIsStreaming(false);
    await api.logout();
    const status = await api.authStatus();
    setAuthStatus(status);
    if (!status.authenticated) {
      setState(null);
    }
  }

  const effectiveProvider: ProviderKind =
    state?.effective_provider ?? state?.config.active_provider ?? 'magnitude';
  const effectiveAssistantMode: AssistantMode =
    state?.effective_assistant_mode ?? state?.config.assistant_mode ?? 'light';
  const effectiveContextMode: ContextMode =
    state?.effective_context_mode ?? state?.config.context_mode ?? 'normal';
  const effectiveCriticEnabled: boolean =
    effectiveAssistantMode === 'deep'
      ? true
      : (state?.effective_critic_enabled ?? state?.config.agents.critic_enabled ?? false);
  const effectiveWebEnabled: boolean =
    state?.effective_web_enabled ?? state?.config.web?.enabled ?? true;

  const activeModels = useMemo(() => {
    if (!state) return [];
    const list = state.saved_models[effectiveProvider] ?? [];
    if (state.active_model && !list.includes(state.active_model)) {
      return [state.active_model, ...list];
    }
    return list.length > 0 ? list : [state.active_model];
  }, [state, effectiveProvider]);

  const ctxPercent = useMemo(() => {
    if (!metrics || !metrics.context_window) return 0;
    return Math.min(100, (metrics.estimated_input_tokens / metrics.context_window) * 100);
  }, [metrics]);

  // Boot Error Screen (never stuck in infinite spinner)
  if (bootError) {
    return (
      <div className="h-dvh w-full flex flex-col items-center justify-center bg-slate-950 text-slate-200 gap-4 p-6 text-center">
        <AlertTriangle className="w-8 h-8 text-amber-400" />
        <div className="space-y-1 max-w-md">
          <h1 className="text-base font-semibold">Cannot connect to Local-Agent-Rs</h1>
          <p className="text-xs text-slate-400">{bootError}</p>
        </div>
        <button
          type="button"
          onClick={() => bootstrap()}
          className="px-4 py-2 rounded-xl bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-semibold cursor-pointer"
        >
          Retry Connection
        </button>
      </div>
    );
  }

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
          try {
            const st = await api.authStatus();
            setAuthStatus(st);
            if (st.authenticated) {
              await hydrateState(true);
            }
          } catch (err) {
            setBootError(err instanceof Error ? err.message : 'Failed to load workspace state');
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
  const showLogoutButton = !(authStatus.localhost && authStatus.auto_auth_localhost);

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
            onRefreshTree={() => refreshTree()}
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
              onRefreshTree={() => refreshTree()}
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
                      {PROVIDER_META[effectiveProvider].short}
                    </span>
                    <span className="hidden sm:inline text-slate-400">·</span>
                    <span className="hidden sm:inline text-xs font-mono text-slate-500 dark:text-slate-400 truncate max-w-44 lg:max-w-60">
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

              {/* Active Devices / Presence Badge */}
              <button
                type="button"
                onClick={() => setActiveModal('devices')}
                className={`min-h-9 px-2.5 rounded-xl border text-xs font-medium flex items-center gap-1.5 cursor-pointer transition ${
                  localLock
                    ? 'border-amber-500/40 bg-amber-500/10 text-amber-600 dark:text-amber-300'
                    : 'border-transparent hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300'
                }`}
                title="Active Devices, Running Sessions & Local GPU Lock"
              >
                <MonitorSmartphone className="w-4 h-4 shrink-0" />
                <span className="hidden sm:inline">
                  {presenceDevicesCount}
                  {localLock ? ' · Local Busy' : ''}
                </span>
              </button>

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
                onClick={() => setArtifactDrawerOpen(true)}
                className="flex min-h-10 px-2 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300 items-center gap-1.5 text-xs font-medium cursor-pointer"
                title="View & comment on session Artifacts"
              >
                <FileText className="w-4 h-4 text-sky-400" />
                <span className="hidden xl:inline">Artifacts</span>
                {artifacts.length > 0 && (
                  <span className="px-1.5 py-0.5 rounded-full bg-sky-500/15 text-sky-600 dark:text-sky-300 text-[10px] font-mono">
                    {artifacts.length}
                  </span>
                )}
              </button>

              <button
                type="button"
                onClick={() => setActiveModal('schedules')}
                className="hidden sm:flex min-h-10 px-2 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300 items-center gap-1.5 text-xs font-medium cursor-pointer"
                title="24/7 Scheduled Automations (Cron & Timers)"
              >
                <Clock className="w-4 h-4 text-emerald-400" />
                <span className="hidden 2xl:inline">Schedules</span>
              </button>

              <button
                type="button"
                onClick={() => setActiveModal('skills')}
                className="hidden sm:flex min-h-10 px-2.5 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300 items-center gap-1.5 text-xs font-medium cursor-pointer"
                title="Manage Local Agent Skills (SKILL.md)"
              >
                <BookOpen className="w-4 h-4 text-indigo-400" />
                <span className="hidden xl:inline">Skills</span>
                <span className="px-1.5 py-0.5 rounded-full bg-indigo-500/15 text-indigo-500 dark:text-indigo-300 text-[10px] font-mono">
                  {state.enabled_skills_count ?? 0}
                </span>
              </button>

              <button
                type="button"
                onClick={() => setActiveModal('connect')}
                className="min-h-10 px-2 rounded-xl hover:bg-slate-100 dark:hover:bg-slate-800 text-emerald-600 dark:text-emerald-400 flex items-center gap-1.5 text-xs font-medium cursor-pointer"
                title="Tailscale URL & Phone QR Pairing"
              >
                <Wifi className="w-4 h-4" />
                <span className="hidden 2xl:inline">Tailscale QR</span>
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
                title="Providers, Web Search & Agent Settings"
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
                className={`min-h-10 px-2.5 rounded-xl flex items-center gap-1.5 text-xs font-medium cursor-pointer border transition ${
                  inspectorOpen
                    ? 'border-indigo-500/40 bg-indigo-500/15 text-indigo-600 dark:text-indigo-300'
                    : 'border-slate-200 dark:border-slate-800 hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-600 dark:text-slate-300'
                }`}
                title="Open Scratchpad & Live Inspector (Goal, Pinned Facts, Rolling Summary, Plan & Evidence)"
              >
                <PanelRight className="w-4 h-4 shrink-0" />
                <span className="hidden md:inline">Scratchpad</span>
                {state.scratchpad.plan.length > 0 ? (
                  <span className="px-1.5 py-0.5 rounded-md bg-indigo-500/15 text-indigo-600 dark:text-indigo-300 font-mono text-[10px]">
                    {state.scratchpad.plan.filter((s) => s.status === 'done').length}/
                    {state.scratchpad.plan.length}
                  </span>
                ) : (state.scratchpad.rolling_summary ||
                    state.scratchpad.continuity_ledger ||
                    state.scratchpad.goal) ? (
                  <span className="w-2 h-2 rounded-full bg-teal-400 shrink-0" />
                ) : null}
              </button>

              {showLogoutButton && (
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
            {/* Segmented Light / Deep Assistant Mode Pill (per-session) */}
            <div className="inline-flex p-0.5 rounded-lg bg-slate-200/80 dark:bg-slate-950 border border-slate-300/70 dark:border-slate-800">
              <button
                type="button"
                onClick={() => patchSession({ assistant_mode: 'light' }, 'Light Assistant Mode')}
                className={`h-7 px-2.5 rounded-md text-xs font-medium flex items-center gap-1 transition cursor-pointer ${
                  effectiveAssistantMode === 'light'
                    ? 'bg-white dark:bg-slate-800 text-sky-600 dark:text-sky-300 shadow-xs'
                    : 'text-slate-500 hover:text-slate-800 dark:hover:text-slate-200'
                }`}
                title="Light Assistant: Fast direct responses + tools + optional Critic"
              >
                <Zap className="w-3 h-3" />
                Light
              </button>
              <button
                type="button"
                onClick={() =>
                  patchSession({ assistant_mode: 'deep' }, 'Deep Assistant Mode (Auto Critic ∞)')
                }
                className={`h-7 px-2.5 rounded-md text-xs font-medium flex items-center gap-1 transition cursor-pointer ${
                  effectiveAssistantMode === 'deep'
                    ? 'bg-indigo-600 text-white shadow-xs'
                    : 'text-slate-500 hover:text-slate-800 dark:hover:text-slate-200'
                }`}
                title="Deep Assistant: Full planning DAG + auto-enabled Critic with unlimited retries until done"
              >
                <Layers className="w-3 h-3" />
                Deep
              </button>
            </div>

            {/* Provider switcher (per-session) */}
            <div className="flex items-center gap-1.5">
              <Cpu className="w-3.5 h-3.5 text-slate-400 shrink-0" />
              <select
                value={effectiveProvider}
                onChange={(e) => {
                  const nextProv = e.target.value as ProviderKind;
                  patchSession(
                    { provider: nextProv },
                    `This chat → ${PROVIDER_META[nextProv].short}`
                  );
                }}
                className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs"
                aria-label="Provider"
              >
                {(Object.keys(PROVIDER_META) as ProviderKind[]).map((k) => (
                  <option key={k} value={k}>
                    {PROVIDER_META[k].short} {PROVIDER_META[k].isLocal ? '(Local)' : '(Cloud)'}
                  </option>
                ))}
              </select>
            </div>

            {/* Active model selector (per-session) */}
            <select
              value={state.active_model}
              onChange={(e) =>
                patchSession({ model: e.target.value }, `This chat model → ${e.target.value}`)
              }
              className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs font-mono max-w-44 sm:max-w-52"
              aria-label="Model"
            >
              {activeModels.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>

            {/* Context Mode (per-session) */}
            <div className="flex items-center gap-1">
              <Gauge className="w-3.5 h-3.5 text-slate-400" />
              <select
                value={effectiveContextMode}
                onChange={(e) => patchSession({ context_mode: e.target.value as ContextMode })}
                className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs"
                aria-label="Context Mode"
              >
                <option value="low">Low 16k</option>
                <option value="normal">Normal 64k</option>
                <option value="high">High 128k+</option>
              </select>
            </div>

            {/* Safety Mode (global) */}
            <div className="flex items-center gap-1">
              <Shield className="w-3.5 h-3.5 text-slate-400" />
              <select
                value={state.config.safety_mode}
                onChange={(e) =>
                  patchGlobalQuick({ safety_mode: e.target.value as SafetyMode })
                }
                className="h-8 px-2 rounded-lg bg-white dark:bg-slate-950 border border-slate-300 dark:border-slate-800 text-xs"
                aria-label="Safety Mode"
              >
                <option value="safe">Safe (HITL)</option>
                <option value="auto">Auto</option>
                <option value="strict">Strict</option>
              </select>
            </div>

            {/* Critic Toggle (Locked AUTO ∞ in Deep Mode, Toggleable in Light Mode) */}
            <button
              type="button"
              disabled={effectiveAssistantMode === 'deep'}
              onClick={() =>
                patchSession(
                  { critic_enabled: !effectiveCriticEnabled },
                  !effectiveCriticEnabled
                    ? 'Light-Mode Critic ON (retries until satisfied)'
                    : 'Light-Mode Critic OFF'
                )
              }
              title={
                effectiveAssistantMode === 'deep'
                  ? 'Critic is always auto-enabled in Deep Assistant mode with unlimited retries until satisfied or stopped.'
                  : 'Toggle optional Critic verification in Light Assistant mode'
              }
              className={`h-8 px-2.5 rounded-lg border text-xs font-medium flex items-center gap-1.5 transition ${
                effectiveAssistantMode === 'deep'
                  ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-600 dark:text-emerald-300 cursor-default'
                  : effectiveCriticEnabled
                    ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-600 dark:text-emerald-300 cursor-pointer'
                    : 'border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-slate-500 cursor-pointer'
              }`}
            >
              <CheckCircle2 className="w-3.5 h-3.5" />
              {effectiveAssistantMode === 'deep'
                ? 'Critic AUTO (∞)'
                : `Critic ${effectiveCriticEnabled ? 'ON' : 'OFF'}`}
            </button>

            {/* Web Search ON/OFF Toggle (per-session) */}
            <button
              type="button"
              onClick={() =>
                patchSession(
                  { web_enabled: !effectiveWebEnabled },
                  !effectiveWebEnabled ? 'Internet Search ON' : 'Internet Search OFF'
                )
              }
              className={`h-8 px-2.5 rounded-lg border text-xs font-medium flex items-center gap-1.5 transition cursor-pointer ${
                effectiveWebEnabled
                  ? 'border-sky-500/40 bg-sky-500/15 text-sky-600 dark:text-sky-300'
                  : 'border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-slate-500'
              }`}
              title={`Toggle web_search & fetch_url (backend: ${state.config.web?.backend ?? 'duck_duck_go'})`}
            >
              <Globe className="w-3.5 h-3.5" />
              Web {effectiveWebEnabled ? 'ON' : 'OFF'}
            </button>

            {/* Thinking Toggle */}
            <button
              type="button"
              onClick={() =>
                patchGlobalQuick({ enable_thinking: !state.config.agents.enable_thinking })
              }
              className={`h-8 px-2.5 rounded-lg border text-xs font-medium flex items-center gap-1.5 transition cursor-pointer ${
                state.config.agents.enable_thinking
                  ? 'border-indigo-500/40 bg-indigo-500/15 text-indigo-600 dark:text-indigo-300'
                  : 'border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-slate-500'
              }`}
            >
              <Brain className="w-3.5 h-3.5" />
              Think {state.config.agents.enable_thinking ? 'ON' : 'OFF'}
            </button>

            {/* Workspace Root Picker Pill (per-session) */}
            <button
              type="button"
              onClick={() => setActiveModal('folder')}
              className="h-8 px-2.5 rounded-lg border border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 hover:border-sky-500/60 text-xs font-mono text-slate-600 dark:text-slate-300 flex items-center gap-1.5 max-w-44 cursor-pointer"
              title={`Session workspace: ${state.workspace_root}`}
            >
              <FolderOpen className="w-3.5 h-3.5 text-amber-400 shrink-0" />
              <span className="truncate">{shortWorkspace}</span>
            </button>

            {/* Mobile-only extras inside Quick Controls */}
            <button
              type="button"
              onClick={() => setActiveModal('skills')}
              className="sm:hidden h-8 px-2.5 rounded-lg border border-slate-300 dark:border-slate-800 bg-white dark:bg-slate-950 text-xs flex items-center gap-1.5 cursor-pointer"
            >
              <BookOpen className="w-3.5 h-3.5 text-indigo-400" />
              Skills ({state.enabled_skills_count ?? 0})
            </button>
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
            {showLogoutButton && (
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
                    Local-Agent-Rs v{state.version}
                  </h1>
                  <p className="text-xs sm:text-sm text-slate-500 dark:text-slate-400 max-w-md mx-auto leading-relaxed">
                    <strong>
                      {effectiveAssistantMode === 'deep' ? 'Deep Assistant' : 'Light Assistant'}
                    </strong>{' '}
                    on <strong className="text-slate-700 dark:text-slate-200">{authStatus.hostname}</strong>{' '}
                    via{' '}
                    <span className="font-mono text-indigo-500 dark:text-sky-300">
                      {PROVIDER_META[effectiveProvider].short}
                    </span>
                    . Workspace: <span className="font-mono">{shortWorkspace}</span>.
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
                  sessionId={state.active_session_id}
                  onRespondHitl={handleRespondHitl}
                  onOpenArtifact={(aid) => {
                    setActiveArtifactId(aid);
                    setArtifactDrawerOpen(true);
                  }}
                  onPromoteToArtifact={handlePromoteToArtifact}
                  onSpeakText={(txt) => {
                    voicePlayerRef.current?.unlock();
                    voicePlayerRef.current?.stop();
                    voicePlayerRef.current?.enqueueText(txt);
                  }}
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
                  <span className="font-mono text-[11px] shrink-0 opacity-80">{waitSeconds}s</span>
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

        {/* Composer + Inline Redirect + Live Telemetry Footer */}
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
                      placeholder="Steer the active run without aborting..."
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

            {/* Missing Skill Suggestion Banner (from Post-Compaction Capability Router) */}
            {(() => {
              const activeSuggestions = (
                state.session_overrides.missing_skill_suggestions ?? []
              ).filter((s) => !s.dismissed);
              if (activeSuggestions.length === 0) return null;
              const top = activeSuggestions[activeSuggestions.length - 1];
              return (
                <div className="rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs flex items-center justify-between gap-2 flex-wrap">
                  <div className="min-w-0 text-amber-800 dark:text-amber-200">
                    <span className="font-semibold">Suggested Skill:</span>{' '}
                    <code className="font-mono font-semibold">{top.suggested_name}</code> —{' '}
                    {top.reason}
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      type="button"
                      onClick={() => handleDraftMissingSkill(top)}
                      className="px-2 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white text-[11px] font-medium cursor-pointer"
                    >
                      Draft Skill
                    </button>
                    <button
                      type="button"
                      onClick={() => setActiveModal('skills')}
                      className="px-2 py-1 rounded-lg border border-amber-500/40 text-amber-800 dark:text-amber-200 text-[11px] cursor-pointer"
                    >
                      Import
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await api
                          .dismissSkillSuggestion(state.active_session_id, top.suggested_name)
                          .catch(() => {});
                        hydrateState(false).catch(() => {});
                      }}
                      className="px-1.5 py-1 rounded-lg text-slate-500 hover:text-slate-800 dark:hover:text-white text-[11px] cursor-pointer"
                    >
                      Dismiss
                    </button>
                  </div>
                </div>
              );
            })()}

            {/* Live Voice Status & HTTPS/Mic Error Banner */}
            <VoiceStatusBanner
              voice={voice}
              handsFree={handsFreeVoice}
              isStreaming={isStreaming}
              speaking={voiceSpeaking}
              onStopSpeaking={() => voicePlayerRef.current?.stop()}
              onStopHandsFree={() => {
                setHandsFreeVoice(false);
                voice.stopRecording();
                voicePlayerRef.current?.stop();
              }}
              magicDnsHttpsUrl={magicDnsHttpsUrl}
            />

            {/* Pending Uploaded Attachment Chips */}
            {pendingAttachments.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {pendingAttachments.map((att) => (
                  <div
                    key={att.id}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-xl border border-indigo-500/30 bg-indigo-500/10 text-xs text-indigo-700 dark:text-indigo-200"
                  >
                    {att.kind === 'image' ? (
                      <img
                        src={`/v1/sessions/${encodeURIComponent(state.active_session_id)}/uploads/${encodeURIComponent(att.id)}`}
                        alt={att.filename}
                        className="w-5 h-5 rounded object-cover"
                      />
                    ) : (
                      <Paperclip className="w-3.5 h-3.5 shrink-0" />
                    )}
                    <span className="truncate max-w-44">{att.filename}</span>
                    <span className="text-[10px] opacity-65">
                      {att.size_bytes > 1024 * 1024
                        ? `${(att.size_bytes / (1024 * 1024)).toFixed(1)}MB`
                        : `${Math.max(1, Math.round(att.size_bytes / 1024))}KB`}
                    </span>
                    <button
                      type="button"
                      onClick={async () => {
                        try {
                          const res = await api.copyUploadToWorkspace(
                            state.active_session_id,
                            att.id
                          );
                          showToast(`Copied to workspace: ${res.destination.split(/[/\\]/).pop()}`);
                          refreshTree(state.active_session_id);
                        } catch (e) {
                          showToast(e instanceof Error ? e.message : 'Copy failed');
                        }
                      }}
                      className="text-slate-400 hover:text-emerald-500 cursor-pointer"
                      title="Copy file into active workspace folder"
                    >
                      <FolderPlus className="w-3.5 h-3.5" />
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setPendingAttachments((prev) => prev.filter((x) => x.id !== att.id));
                        api.deleteUpload(state.active_session_id, att.id).catch(() => {});
                      }}
                      className="text-slate-400 hover:text-rose-400 cursor-pointer"
                      title="Remove attachment"
                    >
                      <X className="w-3.5 h-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            )}

            {/* Hidden Universal File Input */}
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="hidden"
              onChange={(e) => {
                if (e.target.files?.length) {
                  void handleUploadFiles(e.target.files);
                  e.target.value = '';
                }
              }}
            />

            {/* Multi-line Composer (Drag-Drop + Paste + Paperclip + Voice) */}
            <div
              onDragOver={(e) => {
                e.preventDefault();
                setDragActive(true);
              }}
              onDragLeave={() => setDragActive(false)}
              onDrop={(e) => {
                e.preventDefault();
                setDragActive(false);
                if (e.dataTransfer.files?.length) {
                  void handleUploadFiles(e.dataTransfer.files);
                }
              }}
              className={`flex items-end gap-1.5 rounded-2xl border p-1.5 focus-within:border-indigo-500 focus-within:ring-2 focus-within:ring-indigo-500/25 transition ${
                dragActive
                  ? 'border-indigo-500 bg-indigo-500/10'
                  : 'border-slate-300 dark:border-slate-700/90 bg-slate-50 dark:bg-slate-900/90'
              }`}
            >
              <button
                type="button"
                disabled={uploadingFiles}
                onClick={() => fileInputRef.current?.click()}
                className="h-10 w-10 rounded-xl bg-slate-100 dark:bg-slate-800 hover:bg-slate-200 dark:hover:bg-slate-700 text-slate-600 dark:text-slate-300 flex items-center justify-center cursor-pointer shrink-0"
                title="Upload any document, PDF, PPTX, DOCX, XLSX, EPUB, code, or image (any size)"
              >
                {uploadingFiles ? (
                  <Loader2 className="w-4 h-4 animate-spin text-indigo-500" />
                ) : (
                  <Paperclip className="w-4 h-4" />
                )}
              </button>

              <VoiceButtons
                voice={voice}
                isStreaming={isStreaming}
                speaking={voiceSpeaking}
                handsFree={handsFreeVoice}
                onToggleHandsFree={() => {
                  voicePlayerRef.current?.unlock();
                  setHandsFreeVoice((prev) => {
                    const next = !prev;
                    if (next) {
                      showToast('Live Voice ON — listening now');
                      window.setTimeout(() => {
                        void voice.startRecording();
                      }, 50);
                    } else {
                      voice.stopRecording();
                      voicePlayerRef.current?.stop();
                      showToast('Live Voice OFF');
                    }
                    return next;
                  });
                }}
                onStopSpeaking={() => voicePlayerRef.current?.stop()}
              />

              <textarea
                ref={composerRef}
                rows={1}
                value={prompt}
                onPaste={(e) => {
                  const files = Array.from(e.clipboardData?.files ?? []);
                  if (files.length > 0) {
                    e.preventDefault();
                    void handleUploadFiles(files);
                  }
                }}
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
                placeholder={
                  dragActive
                    ? 'Drop files or images here to attach…'
                    : 'Ask anything, drop/paste files, or tap mic…'
                }
                className="flex-1 resize-none overflow-y-hidden bg-transparent px-2 py-2 text-sm leading-6 text-slate-900 dark:text-white placeholder-slate-400 focus:outline-none min-h-10 max-h-40"
              />
              <button
                type="button"
                disabled={isStreaming || (!prompt.trim() && pendingAttachments.length === 0)}
                onClick={() => handleSend()}
                className="min-h-10 min-w-10 px-3 rounded-xl bg-indigo-600 hover:bg-indigo-500 disabled:opacity-40 text-white flex items-center justify-center gap-1.5 transition cursor-pointer shrink-0"
                aria-label="Send prompt"
              >
                <Send className="w-4 h-4" />
                <span className="hidden sm:inline text-xs font-semibold">Send</span>
              </button>
            </div>

            {/* Live Telemetry Footer */}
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
          onSaved={async () => {
            await hydrateState(false);
            showToast('Settings saved');
          }}
        />
      )}
      {activeModal === 'memory' && (
        <MemoryModal
          sessionId={state.active_session_id}
          onClose={() => setActiveModal(null)}
        />
      )}
      {activeModal === 'connect' && <ConnectModal onClose={() => setActiveModal(null)} />}
      {activeModal === 'skills' && (
        <SkillsModal
          sessionId={state.active_session_id}
          onClose={() => setActiveModal(null)}
          onInsertSkillCommand={handleInsertSkillCommand}
          onDraftMissingSkill={handleDraftMissingSkill}
          onSkillsChanged={() => {
            hydrateState(false).catch(() => {});
          }}
        />
      )}
      {activeModal === 'schedules' && (
        <SchedulesModal
          open
          onClose={() => setActiveModal(null)}
          onOpenSession={(sid) => void handleSelectSession(sid)}
        />
      )}
      <ArtifactDrawer
        open={artifactDrawerOpen}
        artifacts={artifacts}
        activeArtifactId={activeArtifactId}
        onSelectArtifact={(aid) => setActiveArtifactId(aid)}
        onClose={() => setArtifactDrawerOpen(false)}
        onSubmitReview={async (aid, comments, approved, generalNote) => {
          const res = await api.reviewArtifact(state.active_session_id, aid, {
            comments,
            approved,
            general_note: generalNote,
          });
          setArtifacts((prev) =>
            prev.map((a) => (a.id === res.artifact.id ? res.artifact : a))
          );
          void handleSend(res.review_prompt);
        }}
        onDeleteArtifact={async (aid) => {
          await api.deleteArtifact(state.active_session_id, aid);
          setArtifacts((prev) => prev.filter((a) => a.id !== aid));
          if (activeArtifactId === aid) setActiveArtifactId(null);
        }}
      />
      {activeModal === 'devices' && (
        <DevicesModal
          currentClientId={clientIdRef.current}
          onClose={() => setActiveModal(null)}
          onSelectSession={handleSelectSession}
          onRefreshMainState={() => {
            hydrateState(false).catch(() => {});
          }}
        />
      )}
      {activeModal === 'folder' && (
        <FolderBrowserModal
          currentRoot={state.workspace_root}
          sessionId={state.active_session_id}
          onClose={() => setActiveModal(null)}
          onSelected={(next) => {
            setState(next);
            refreshTree(state.active_session_id);
            showToast(`This chat workspace → ${next.workspace_root}`);
          }}
        />
      )}
      {activeModal && typeof activeModal === 'object' && 'preview' in activeModal && (
        <FilePreviewModal
          filePath={activeModal.preview}
          sessionId={state.active_session_id}
          onClose={() => setActiveModal(null)}
          onMention={handleMentionFile}
        />
      )}
      {busyConflict && (
        <LocalBusyModal
          conflict={busyConflict.conflict}
          onClose={() => {
            setPrompt(busyConflict.pendingPrompt);
            setBusyConflict(null);
          }}
          onSwitchCloud={async (provider) => {
            const pending = busyConflict.pendingPrompt;
            const ok = await patchSession(
              { provider },
              `Switched this chat to ${PROVIDER_META[provider].short}`
            );
            if (!ok) {
              throw new Error(`Could not switch this chat to ${PROVIDER_META[provider].short}.`);
            }
            setBusyConflict(null);
            handleSend(pending);
          }}
          onRetry={() => {
            const pending = busyConflict.pendingPrompt;
            setBusyConflict(null);
            handleSend(pending);
          }}
          onForceReleaseAndRetry={async () => {
            const pending = busyConflict.pendingPrompt;
            await api.releaseLocalLock();
            setLocalLock(null);
            setBusyConflict(null);
            handleSend(pending);
          }}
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

import type {
  AgentEvent,
  ArtifactRecord,
  AttachmentRef,
  AuthStatus,
  BrowseResponse,
  ConnectionTestResult,
  DaemonStateResponse,
  FilePreviewResponse,
  HitlResponse,
  LocalLockConflict,
  MemoryItem,
  PresenceSnapshot,
  ProviderKind,
  ScheduleRecord,
  ScheduleRunRecord,
  ServerInfo,
  SessionOverrides,
  SessionRecord,
  SessionSummary,
  SkillDetail,
  SkillsListPayload,
  SkillSummary,
  ToolGroup,
  TreeNode,
  VoiceStatus,
  WebSearchBackend,
} from './types';

async function apiJson<T>(path: string, init?: RequestInit): Promise<T> {
  const resp = await fetch(path, {
    credentials: 'same-origin',
    ...init,
    headers: {
      'Content-Type': 'application/json',
      ...(init?.headers ?? {}),
    },
  });
  if (resp.status === 401) {
    throw new AuthError('Unauthorized');
  }
  const text = await resp.text();
  let data: Record<string, unknown> = {};
  if (text) {
    try {
      data = JSON.parse(text) as Record<string, unknown>;
    } catch {
      if (!resp.ok) {
        throw new Error(text.slice(0, 200) || `HTTP ${resp.status}`);
      }
      throw new Error(`Invalid JSON response from server (HTTP ${resp.status})`);
    }
  }
  if (!resp.ok) {
    const errMsg = typeof data.error === 'string' ? data.error : `HTTP ${resp.status}`;
    throw new Error(errMsg);
  }
  return data as T;
}

export class AuthError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AuthError';
  }
}

export class LocalModelBusyError extends Error {
  lock: LocalLockConflict;
  constructor(message: string, lock: LocalLockConflict) {
    super(message);
    this.name = 'LocalModelBusyError';
    this.lock = lock;
  }
}

async function consumeSseStream(
  resp: Response,
  onEvent: (ev: AgentEvent) => void
): Promise<void> {
  if (!resp.body) {
    throw new Error('Empty response stream');
  }

  const reader = resp.body.getReader();
  const decoder = new TextDecoder('utf-8', { fatal: false });
  let buffer = '';

  const drainFrames = (flushFinal: boolean) => {
    const normalized = buffer.replace(/\r\n/g, '\n');
    const parts = normalized.split('\n\n');
    buffer = flushFinal ? '' : (parts.pop() ?? '');

    for (const frame of parts) {
      if (!frame.trim()) continue;
      const dataLines: string[] = [];
      for (const line of frame.split('\n')) {
        if (line.startsWith(':')) continue; // SSE keepalive comment
        if (line.startsWith('data:')) {
          dataLines.push(line.slice(5).trimStart());
        }
      }
      if (dataLines.length === 0) continue;
      const payload = dataLines.join('\n').trim();
      if (!payload) continue;
      try {
        const ev = JSON.parse(payload) as AgentEvent;
        onEvent(ev);
      } catch {
        // Ignore non-JSON keepalive lines
      }
    }
  };

  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        buffer += decoder.decode();
        drainFrames(true);
        break;
      }
      buffer += decoder.decode(value, { stream: true });
      drainFrames(false);
    }
  } finally {
    reader.releaseLock();
  }
}

export const api = {
  authStatus(): Promise<AuthStatus> {
    return apiJson('/v1/auth/status');
  },

  login(token: string): Promise<{ ok: boolean }> {
    return apiJson('/v1/auth/login', {
      method: 'POST',
      body: JSON.stringify({ token }),
    });
  },

  logout(): Promise<{ ok: boolean }> {
    return apiJson('/v1/auth/logout', { method: 'POST' });
  },

  getState(sessionId?: string): Promise<DaemonStateResponse> {
    const q = sessionId ? `?session_id=${encodeURIComponent(sessionId)}` : '';
    return apiJson(`/v1/state${q}`);
  },

  getServerInfo(): Promise<ServerInfo> {
    return apiJson('/v1/server/info');
  },

  rotateToken(customToken?: string): Promise<ServerInfo> {
    return apiJson('/v1/server/token/rotate', {
      method: 'POST',
      body: JSON.stringify(customToken ? { token: customToken } : {}),
    });
  },

  patchConfig(patch: Record<string, unknown>): Promise<DaemonStateResponse> {
    return apiJson('/v1/config', {
      method: 'PATCH',
      body: JSON.stringify(patch),
    });
  },

  patchSessionSettings(
    sessionId: string,
    patch: SessionOverrides
  ): Promise<DaemonStateResponse> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/settings`, {
      method: 'PATCH',
      body: JSON.stringify(patch),
    });
  },

  testProvider(body: {
    provider: ProviderKind;
    url?: string;
    api_key?: string;
    model?: string;
  }): Promise<ConnectionTestResult> {
    return apiJson('/v1/providers/test', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  testWebSearch(body: {
    backend?: WebSearchBackend;
    searxng_url?: string;
    gemini_grounding_model?: string;
    gemini_api_key?: string;
    query?: string;
  }): Promise<{
    ok?: boolean;
    backend?: string;
    results?: Array<{ title: string; url: string; snippet: string }>;
    answer?: string;
    error?: string;
    latency_ms?: number;
  }> {
    return apiJson('/v1/web/test', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  // ── Skills & Capability Router Management ──
  listSkills(sessionId?: string): Promise<SkillsListPayload> {
    const q = sessionId ? `?session_id=${encodeURIComponent(sessionId)}` : '';
    return apiJson(`/v1/skills${q}`);
  },

  getSkill(name: string, sessionId?: string): Promise<{ ok: boolean; skill: SkillDetail }> {
    const q = sessionId ? `?session_id=${encodeURIComponent(sessionId)}` : '';
    return apiJson(`/v1/skills/${encodeURIComponent(name)}${q}`);
  },

  importSkill(
    source: string,
    sessionId?: string
  ): Promise<
    SkillsListPayload & {
      imported_count: number;
      imported: SkillSummary[];
      auto_disabled_count: number;
    }
  > {
    const q = sessionId ? `?session_id=${encodeURIComponent(sessionId)}` : '';
    return apiJson(`/v1/skills/import${q}`, {
      method: 'POST',
      body: JSON.stringify({ source }),
    });
  },

  toggleSkill(
    name: string,
    enabled: boolean,
    sessionId?: string
  ): Promise<SkillsListPayload> {
    const q = sessionId ? `?session_id=${encodeURIComponent(sessionId)}` : '';
    return apiJson(`/v1/skills/${encodeURIComponent(name)}${q}`, {
      method: 'PATCH',
      body: JSON.stringify({ enabled }),
    });
  },

  deleteSkill(name: string, sessionId?: string): Promise<SkillsListPayload> {
    const q = sessionId ? `?session_id=${encodeURIComponent(sessionId)}` : '';
    return apiJson(`/v1/skills/${encodeURIComponent(name)}${q}`, {
      method: 'DELETE',
    });
  },

  pinSessionSkill(
    sessionId: string,
    name: string,
    mode: 'on' | 'off' | 'auto'
  ): Promise<SkillsListPayload> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/skills/pin`, {
      method: 'POST',
      body: JSON.stringify({ name, mode }),
    });
  },

  resetSessionSkills(sessionId: string): Promise<SkillsListPayload> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/skills/reset`, {
      method: 'POST',
    });
  },

  pinSessionToolGroup(
    sessionId: string,
    group: ToolGroup,
    mode: 'on' | 'off' | 'auto'
  ): Promise<SkillsListPayload> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/tools/groups`, {
      method: 'POST',
      body: JSON.stringify({ group, mode }),
    });
  },

  dismissSkillSuggestion(
    sessionId: string,
    suggestedName: string
  ): Promise<SkillsListPayload> {
    return apiJson(
      `/v1/sessions/${encodeURIComponent(sessionId)}/skills/dismiss-suggestion`,
      {
        method: 'POST',
        body: JSON.stringify({ suggested_name: suggestedName }),
      }
    );
  },

  // ── Multi-Device Presence & Local Lock ──
  presenceHeartbeat(
    clientId: string,
    sessionId: string
  ): Promise<{
    ok: boolean;
    local_lock: LocalLockConflict | null;
    connected_devices_count: number;
    running_sessions_count: number;
  }> {
    return apiJson('/v1/presence/heartbeat', {
      method: 'POST',
      body: JSON.stringify({ client_id: clientId, session_id: sessionId }),
    });
  },

  presenceLeaveBeacon(clientId: string): void {
    const payload = JSON.stringify({ client_id: clientId });
    if (navigator.sendBeacon) {
      navigator.sendBeacon('/v1/presence/leave', new Blob([payload], { type: 'text/plain' }));
    } else {
      fetch('/v1/presence/leave', {
        method: 'POST',
        credentials: 'same-origin',
        keepalive: true,
        headers: { 'Content-Type': 'application/json' },
        body: payload,
      }).catch(() => {});
    }
  },

  getPresence(): Promise<{ ok: boolean; presence: PresenceSnapshot }> {
    return apiJson('/v1/presence');
  },

  releaseLocalLock(): Promise<{ ok: boolean; released: boolean }> {
    return apiJson('/v1/local-lock/release', { method: 'POST' });
  },

  forceStopLocalLock(): Promise<{ ok: boolean; stopped_session_id: string | null }> {
    return apiJson('/v1/local-lock/force-stop', { method: 'POST' });
  },

  // ── HITL & Run Controls ──
  respondHitl(actionId: string, body: HitlResponse): Promise<{ ok: boolean }> {
    return apiJson(`/v1/actions/${encodeURIComponent(actionId)}/respond`, {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  interruptRun(sessionId?: string): Promise<{ ok: boolean }> {
    if (sessionId) {
      return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/interrupt`, {
        method: 'POST',
      });
    }
    return apiJson('/v1/runs/interrupt', { method: 'POST' });
  },

  redirectRun(feedback: string, sessionId?: string): Promise<{ ok: boolean }> {
    if (sessionId) {
      return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/redirect`, {
        method: 'POST',
        body: JSON.stringify({ feedback }),
      });
    }
    return apiJson('/v1/runs/redirect', {
      method: 'POST',
      body: JSON.stringify({ feedback }),
    });
  },

  resetSession(): Promise<{ ok: boolean; session_id: string }> {
    return apiJson('/v1/session/reset', { method: 'POST' });
  },

  listSessions(limit = 50): Promise<{ sessions: SessionSummary[]; active_session_id: string }> {
    return apiJson(`/v1/sessions?limit=${limit}`);
  },

  createSession(title?: string): Promise<SessionSummary> {
    return apiJson('/v1/sessions', {
      method: 'POST',
      body: JSON.stringify(title ? { title } : {}),
    });
  },

  activateSession(id: string): Promise<SessionRecord> {
    return apiJson(`/v1/sessions/${encodeURIComponent(id)}/activate`, {
      method: 'POST',
    });
  },

  renameSession(id: string, title: string): Promise<{ ok: boolean }> {
    return apiJson(`/v1/sessions/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify({ title }),
    });
  },

  deleteSession(id: string): Promise<{ ok: boolean; active_session_id: string }> {
    return apiJson(`/v1/sessions/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    });
  },

  getWorkspaceTree(
    maxDepth = 4,
    maxNodes = 600,
    sessionId?: string
  ): Promise<{ root: string; nodes: TreeNode[] }> {
    const qs = new URLSearchParams({
      max_depth: String(maxDepth),
      max_nodes: String(maxNodes),
    });
    if (sessionId) qs.set('session_id', sessionId);
    return apiJson(`/v1/workspace/tree?${qs.toString()}`);
  },

  previewFile(
    path: string,
    maxBytes = 128_000,
    sessionId?: string
  ): Promise<FilePreviewResponse> {
    const qs = new URLSearchParams({
      path,
      max_bytes: String(maxBytes),
    });
    if (sessionId) qs.set('session_id', sessionId);
    return apiJson(`/v1/workspace/preview?${qs.toString()}`);
  },

  browseDirectories(path?: string, sessionId?: string): Promise<BrowseResponse> {
    const qs = new URLSearchParams();
    if (path) qs.set('path', path);
    if (sessionId) qs.set('session_id', sessionId);
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return apiJson(`/v1/workspace/browse${suffix}`);
  },

  setWorkspaceRoot(path: string, sessionId?: string): Promise<DaemonStateResponse> {
    return apiJson('/v1/workspace/root', {
      method: 'POST',
      body: JSON.stringify(sessionId ? { path, session_id: sessionId } : { path }),
    });
  },

  listMemory(params?: {
    q?: string;
    scope?: 'project' | 'all';
    sessionId?: string;
    limit?: number;
  }): Promise<{ count: number; items: MemoryItem[] }> {
    const qs = new URLSearchParams();
    if (params?.q) qs.set('q', params.q);
    if (params?.scope) qs.set('scope', params.scope);
    if (params?.sessionId) qs.set('session_id', params.sessionId);
    if (params?.limit) qs.set('limit', String(params.limit));
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return apiJson(`/v1/memory${suffix}`);
  },

  deleteMemory(id: string): Promise<{ ok: boolean }> {
    return apiJson(`/v1/memory/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    });
  },

  clearMemory(
    scope: 'project' | 'all' = 'project',
    sessionId?: string
  ): Promise<{ ok: boolean; deleted: number }> {
    return apiJson('/v1/memory/clear', {
      method: 'POST',
      body: JSON.stringify(sessionId ? { scope, session_id: sessionId } : { scope }),
    });
  },

  // ── v2.0 Streaming Uploads, Commentable Artifacts, Schedules & Voice ──
  async uploadFiles(
    sessionId: string,
    files: File[]
  ): Promise<{ ok: boolean; count: number; attachments: AttachmentRef[] }> {
    const fd = new FormData();
    for (const f of files) {
      fd.append('file', f, f.name);
    }
    const resp = await fetch(`/v1/sessions/${encodeURIComponent(sessionId)}/uploads`, {
      method: 'POST',
      credentials: 'same-origin',
      body: fd,
    });
    if (resp.status === 401) throw new AuthError('Unauthorized');
    if (!resp.ok) {
      const txt = await resp.text();
      let msg = `Upload failed (HTTP ${resp.status})`;
      try {
        msg = (JSON.parse(txt) as { error?: string }).error || msg;
      } catch {
        if (txt) msg = txt;
      }
      throw new Error(msg);
    }
    return resp.json();
  },

  listUploads(sessionId: string): Promise<{ ok: boolean; attachments: AttachmentRef[] }> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/uploads`);
  },

  deleteUpload(sessionId: string, uploadId: string): Promise<{ ok: boolean }> {
    return apiJson(
      `/v1/sessions/${encodeURIComponent(sessionId)}/uploads/${encodeURIComponent(uploadId)}`,
      { method: 'DELETE' }
    );
  },

  copyUploadToWorkspace(
    sessionId: string,
    uploadId: string
  ): Promise<{ ok: boolean; destination: string; bytes: number }> {
    return apiJson(
      `/v1/sessions/${encodeURIComponent(sessionId)}/uploads/${encodeURIComponent(uploadId)}/copy-to-workspace`,
      { method: 'POST' }
    );
  },

  listArtifacts(sessionId: string): Promise<{ ok: boolean; artifacts: ArtifactRecord[] }> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/artifacts`);
  },

  createArtifact(
    sessionId: string,
    body: { title: string; kind?: string; content: string }
  ): Promise<{ ok: boolean; artifact: ArtifactRecord }> {
    return apiJson(`/v1/sessions/${encodeURIComponent(sessionId)}/artifacts`, {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  reviewArtifact(
    sessionId: string,
    artifactId: string,
    body: {
      comments: Array<{ quote: string; comment: string }>;
      approved: boolean;
      general_note?: string;
    }
  ): Promise<{ ok: boolean; artifact: ArtifactRecord; review_prompt: string }> {
    return apiJson(
      `/v1/sessions/${encodeURIComponent(sessionId)}/artifacts/${encodeURIComponent(artifactId)}/review`,
      { method: 'POST', body: JSON.stringify(body) }
    );
  },

  deleteArtifact(sessionId: string, artifactId: string): Promise<{ ok: boolean }> {
    return apiJson(
      `/v1/sessions/${encodeURIComponent(sessionId)}/artifacts/${encodeURIComponent(artifactId)}`,
      { method: 'DELETE' }
    );
  },

  listSchedules(): Promise<{ ok: boolean; schedules: ScheduleRecord[] }> {
    return apiJson('/v1/schedules');
  },

  createSchedule(body: {
    name: string;
    prompt: string;
    trigger_kind: 'cron' | 'once';
    cron_expr?: string;
    run_at_utc?: string;
    assistant_mode?: 'light' | 'deep';
    web_enabled?: boolean;
    allow_writes?: boolean;
    reuse_session?: boolean;
  }): Promise<{ ok: boolean; schedule: ScheduleRecord }> {
    return apiJson('/v1/schedules', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  patchSchedule(
    id: string,
    body: { enabled?: boolean; allow_writes?: boolean }
  ): Promise<{ ok: boolean; schedule: ScheduleRecord }> {
    return apiJson(`/v1/schedules/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(body),
    });
  },

  deleteSchedule(id: string): Promise<{ ok: boolean }> {
    return apiJson(`/v1/schedules/${encodeURIComponent(id)}`, { method: 'DELETE' });
  },

  listScheduleRuns(id: string): Promise<{ ok: boolean; runs: ScheduleRunRecord[] }> {
    return apiJson(`/v1/schedules/${encodeURIComponent(id)}/runs`);
  },

  runScheduleNow(id: string): Promise<{ ok: boolean; triggered: string }> {
    return apiJson(`/v1/schedules/${encodeURIComponent(id)}/run-now`, { method: 'POST' });
  },

  voiceStatus(): Promise<{ ok: boolean; voice: VoiceStatus }> {
    return apiJson('/v1/voice/status');
  },

  async voiceTranscribe(blob: Blob, filename = 'recording.webm'): Promise<{ ok: boolean; text: string }> {
    const resp = await fetch('/v1/voice/transcribe', {
      method: 'POST',
      credentials: 'same-origin',
      headers: {
        'Content-Type': blob.type || 'audio/webm',
        'X-Audio-Filename': filename,
      },
      body: blob,
    });
    if (resp.status === 401) throw new AuthError('Unauthorized');
    const data = await resp.json().catch(() => ({ ok: false, error: `HTTP ${resp.status}` }));
    if (!resp.ok || !data.ok) {
      throw new Error(data.error || `Transcription failed (HTTP ${resp.status})`);
    }
    return data;
  },

  async voiceSpeak(
    text: string,
    opts?: { voice?: string; speed?: number; signal?: AbortSignal }
  ): Promise<Blob> {
    const resp = await fetch('/v1/voice/speak', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        text,
        voice: opts?.voice,
        speed: opts?.speed,
      }),
      signal: opts?.signal,
    });
    if (resp.status === 401) throw new AuthError('Unauthorized');
    if (!resp.ok) {
      const txt = await resp.text();
      let msg = `TTS failed (HTTP ${resp.status})`;
      try {
        msg = (JSON.parse(txt) as { error?: string }).error || msg;
      } catch {
        if (txt) msg = txt;
      }
      throw new Error(msg);
    }
    return resp.blob();
  },

  /**
   * Stream an agent run via strict incremental UTF-8 TextDecoder (zero UTF-8 mojibake across chunks).
   */
  async streamRun(
    prompt: string,
    sessionId: string | undefined,
    clientId: string | undefined,
    onEvent: (ev: AgentEvent) => void,
    signal?: AbortSignal,
    attachments?: AttachmentRef[]
  ): Promise<void> {
    const resp = await fetch('/v1/runs', {
      method: 'POST',
      credentials: 'same-origin',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'text/event-stream',
      },
      body: JSON.stringify({
        prompt,
        session_id: sessionId,
        client_id: clientId,
        attachments: attachments && attachments.length > 0 ? attachments : undefined,
      }),
      signal,
    });

    if (resp.status === 401) {
      throw new AuthError('Unauthorized');
    }
    if (resp.status === 409) {
      const txt = await resp.text();
      try {
        const parsed = JSON.parse(txt) as {
          code?: string;
          error?: string;
          lock?: LocalLockConflict;
        };
        if (parsed.code === 'local_model_busy' && parsed.lock) {
          throw new LocalModelBusyError(
            parsed.error || 'Local model is currently in use.',
            parsed.lock
          );
        }
        throw new Error(parsed.error || 'HTTP 409 Conflict');
      } catch (e) {
        if (e instanceof LocalModelBusyError) throw e;
        throw new Error(txt || 'HTTP 409 Conflict');
      }
    }
    if (!resp.ok) {
      const txt = await resp.text();
      let msg = `HTTP ${resp.status}`;
      try {
        msg = (JSON.parse(txt) as { error?: string }).error || msg;
      } catch {
        if (txt) msg = txt;
      }
      throw new Error(msg);
    }

    await consumeSseStream(resp, onEvent);
  },

  /**
   * Reconnect to an already-running session's SSE event stream (for mobile lock/reload recovery).
   */
  async subscribeSessionEvents(
    sessionId: string,
    onEvent: (ev: AgentEvent) => void,
    signal?: AbortSignal
  ): Promise<boolean> {
    const resp = await fetch(`/v1/sessions/${encodeURIComponent(sessionId)}/events`, {
      method: 'GET',
      credentials: 'same-origin',
      headers: { Accept: 'text/event-stream' },
      signal,
    });
    if (resp.status === 404) {
      return false;
    }
    if (resp.status === 401) {
      throw new AuthError('Unauthorized');
    }
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    await consumeSseStream(resp, onEvent);
    return true;
  },
};

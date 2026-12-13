import type {
  AgentEvent,
  AuthStatus,
  BrowseResponse,
  ConnectionTestResult,
  DaemonStateResponse,
  FilePreviewResponse,
  HitlResponse,
  MemoryItem,
  ProviderKind,
  ServerInfo,
  SessionRecord,
  SessionSummary,
  TreeNode,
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
  const data = text ? JSON.parse(text) : {};
  if (!resp.ok) {
    throw new Error(data.error || `HTTP ${resp.status}`);
  }
  return data as T;
}

export class AuthError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AuthError';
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

  getState(): Promise<DaemonStateResponse> {
    return apiJson('/v1/state');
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

  respondHitl(actionId: string, body: HitlResponse): Promise<{ ok: boolean }> {
    return apiJson(`/v1/actions/${encodeURIComponent(actionId)}/respond`, {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  interruptRun(): Promise<{ ok: boolean }> {
    return apiJson('/v1/runs/interrupt', { method: 'POST' });
  },

  redirectRun(feedback: string): Promise<{ ok: boolean }> {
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

  getWorkspaceTree(maxDepth = 4, maxNodes = 600): Promise<{ root: string; nodes: TreeNode[] }> {
    return apiJson(`/v1/workspace/tree?max_depth=${maxDepth}&max_nodes=${maxNodes}`);
  },

  previewFile(path: string, maxBytes = 128_000): Promise<FilePreviewResponse> {
    return apiJson(
      `/v1/workspace/preview?path=${encodeURIComponent(path)}&max_bytes=${maxBytes}`
    );
  },

  browseDirectories(path?: string): Promise<BrowseResponse> {
    const q = path ? `?path=${encodeURIComponent(path)}` : '';
    return apiJson(`/v1/workspace/browse${q}`);
  },

  setWorkspaceRoot(path: string): Promise<DaemonStateResponse> {
    return apiJson('/v1/workspace/root', {
      method: 'POST',
      body: JSON.stringify({ path }),
    });
  },

  listMemory(params?: {
    q?: string;
    scope?: 'project' | 'all';
    limit?: number;
  }): Promise<{ count: number; items: MemoryItem[] }> {
    const qs = new URLSearchParams();
    if (params?.q) qs.set('q', params.q);
    if (params?.scope) qs.set('scope', params.scope);
    if (params?.limit) qs.set('limit', String(params.limit));
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return apiJson(`/v1/memory${suffix}`);
  },

  deleteMemory(id: string): Promise<{ ok: boolean }> {
    return apiJson(`/v1/memory/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    });
  },

  clearMemory(scope: 'project' | 'all' = 'project'): Promise<{ ok: boolean; deleted: number }> {
    return apiJson('/v1/memory/clear', {
      method: 'POST',
      body: JSON.stringify({ scope }),
    });
  },

  /**
   * Stream an agent run via strict incremental UTF-8 TextDecoder (zero UTF-8 mojibake across chunks).
   */
  async streamRun(
    prompt: string,
    sessionId: string | undefined,
    onEvent: (ev: AgentEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const resp = await fetch('/v1/runs', {
      method: 'POST',
      credentials: 'same-origin',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'text/event-stream',
      },
      body: JSON.stringify({ prompt, session_id: sessionId }),
      signal,
    });

    if (resp.status === 401) {
      throw new AuthError('Unauthorized');
    }
    if (!resp.ok) {
      const txt = await resp.text();
      let msg = `HTTP ${resp.status}`;
      try {
        msg = JSON.parse(txt).error || msg;
      } catch {
        if (txt) msg = txt;
      }
      throw new Error(msg);
    }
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
  },
};

import type { AgentEvent, ChatMessage, TimelineItem } from './types';

let counter = 0;
export function nextTimelineId(prefix = 'tl'): string {
  counter += 1;
  return `${prefix}_${Date.now()}_${counter}`;
}

export function historyToTimeline(history: ChatMessage[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  for (const msg of history) {
    if (msg.role === 'user' && msg.content.trim()) {
      items.push({
        id: nextTimelineId('user'),
        kind: 'user',
        content: msg.content,
      });
    } else if (msg.role === 'assistant' && msg.content.trim()) {
      items.push({
        id: nextTimelineId('asst'),
        kind: 'assistant',
        content: msg.content,
        streaming: false,
      });
    }
  }
  return items;
}

/**
 * Replay stored `sessions.db` `timeline_events` into rich TimelineItems (preserving thoughts,
 * tool calls, plans, Critic verdicts, Capability Router pills, AskUser Q&A, and steers).
 * Falls back cleanly to `historyToTimeline` for legacy sessions that only stored user/assistant pairs.
 */
export function storedEventsToTimeline(
  events: unknown[] | undefined | null,
  fallbackHistory: ChatMessage[]
): TimelineItem[] {
  if (!Array.isArray(events) || events.length === 0) {
    return historyToTimeline(fallbackHistory);
  }
  const hasRich = events.some((e) => {
    if (!e || typeof e !== 'object') return false;
    const t = (e as Record<string, unknown>).type;
    return typeof t === 'string' && t !== 'user_prompt' && t !== 'assistant_reply';
  });
  if (!hasRich) {
    return historyToTimeline(fallbackHistory);
  }

  let items: TimelineItem[] = [];
  for (const raw of events) {
    if (!raw || typeof raw !== 'object') continue;
    const obj = raw as Record<string, unknown>;
    const t = obj.type;
    if (typeof t !== 'string') continue;

    // Legacy user_prompt / assistant_reply mixed into an older session before v1.6.1 upgrade
    if (t === 'user_prompt' && typeof obj.content === 'string' && obj.content.trim()) {
      items = [
        ...sealOpenBlocks(items),
        {
          id: nextTimelineId('user'),
          kind: 'user',
          content: obj.content,
          timestamp: typeof obj.timestamp === 'string' ? obj.timestamp : undefined,
        },
      ];
      continue;
    }
    if (t === 'assistant_reply' && typeof obj.content === 'string' && obj.content.trim()) {
      items = [
        ...sealOpenBlocks(items),
        {
          id: nextTimelineId('asst'),
          kind: 'assistant',
          content: obj.content,
          streaming: false,
        },
      ];
      continue;
    }
    if (t === 'hitl_resolved' && typeof obj.action_id === 'string') {
      items = markHitlResolved(items, obj.action_id, {
        approved: typeof obj.approved === 'boolean' ? obj.approved : true,
        feedback: typeof obj.feedback === 'string' ? obj.feedback : undefined,
        answer: typeof obj.answer === 'string' ? obj.answer : undefined,
      });
      continue;
    }
    items = applyAgentEvent(items, obj as AgentEvent);
  }
  return sealOpenBlocks(items, true);
}

/**
 * Seal any open streaming thinking/assistant blocks so chronological order stays exact
 * across multi-tool turns. When `finalizeRun` is true, also resolves stale running ToolCards
 * and pending HITL cards left behind by an interrupted/aborted run.
 */
export function sealOpenBlocks(items: TimelineItem[], finalizeRun = false): TimelineItem[] {
  let changed = false;
  const next = items.map((item) => {
    if ((item.kind === 'assistant' || item.kind === 'thinking') && item.streaming) {
      changed = true;
      return { ...item, streaming: false };
    }
    if (finalizeRun) {
      if (item.kind === 'tool' && item.status === 'running') {
        changed = true;
        return { ...item, status: 'error' as const };
      }
      if (item.kind === 'tool_approval' && item.status === 'pending') {
        changed = true;
        return { ...item, status: 'rejected' as const, feedback: 'Run ended before approval.' };
      }
      if (item.kind === 'plan_approval' && item.status === 'pending') {
        changed = true;
        return { ...item, status: 'rejected' as const, feedback: 'Run ended before approval.' };
      }
      if (item.kind === 'ask_user' && item.status === 'pending') {
        changed = true;
        return { ...item, status: 'answered' as const, answer: '(cancelled)' };
      }
    }
    return item;
  });
  return changed ? next : items;
}

function lastUserIndex(items: TimelineItem[]): number {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    if (items[i].kind === 'user') return i;
  }
  return -1;
}

export function applyAgentEvent(prev: TimelineItem[], ev: AgentEvent): TimelineItem[] {
  switch (ev.type) {
    case 'run_start': {
      // On SSE reconnect/replay, restore the active user prompt bubble if not already appended optimistically
      const last = prev[prev.length - 1];
      if (last && last.kind === 'user' && last.content === ev.prompt) {
        return prev;
      }
      if (!ev.prompt.trim()) return prev;
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('user'),
          kind: 'user',
          content: ev.prompt,
          timestamp: ev.timestamp,
        },
      ];
    }

    case 'thinking': {
      const last = prev[prev.length - 1];
      if (last && last.kind === 'thinking' && last.streaming) {
        const updated = [...prev];
        updated[updated.length - 1] = {
          ...last,
          content: last.content + ev.content,
        };
        return updated;
      }
      const sealed = sealOpenBlocks(prev);
      return [
        ...sealed,
        {
          id: nextTimelineId('think'),
          kind: 'thinking',
          content: ev.content,
          streaming: true,
        },
      ];
    }

    case 'token': {
      const last = prev[prev.length - 1];
      if (last && last.kind === 'assistant' && last.streaming) {
        const updated = [...prev];
        updated[updated.length - 1] = {
          ...last,
          content: last.content + ev.content,
        };
        return updated;
      }
      const sealed = sealOpenBlocks(prev);
      return [
        ...sealed,
        {
          id: nextTimelineId('asst'),
          kind: 'assistant',
          content: ev.content,
          streaming: true,
        },
      ];
    }

    case 'memory_recalled': {
      if (!ev.items.length) return prev;
      return [
        ...sealOpenBlocks(prev),
        { id: nextTimelineId('mem'), kind: 'memory', items: ev.items },
      ];
    }

    case 'route_selected': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('route'),
          kind: 'route',
          route: ev.route,
          reason: ev.reason,
        },
      ];
    }

    case 'plan_created': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('plan'),
          kind: 'plan',
          complexity: ev.complexity,
          reasoning: ev.reasoning,
          subtasks: ev.subtasks,
        },
      ];
    }

    case 'plan_updated': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('replan'),
          kind: 'plan',
          complexity: 'revised',
          reasoning: ev.reason,
          subtasks: ev.subtasks,
          isReplan: true,
        },
      ];
    }

    case 'plan_approval_required': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('plan_hitl'),
          kind: 'plan_approval',
          actionId: ev.action_id,
          complexity: ev.complexity,
          reasoning: ev.reasoning,
          subtasks: ev.subtasks,
          status: 'pending',
        },
      ];
    }

    case 'subtask_start': {
      const sealed = sealOpenBlocks(prev);
      const runStartIdx = lastUserIndex(sealed);
      const next = sealed.map((item, idx) => {
        if (idx > runStartIdx && item.kind === 'plan') {
          return {
            ...item,
            subtasks: item.subtasks.map((st) =>
              st.id === ev.subtask.id ? { ...st, status: 'running' as const } : st
            ),
          };
        }
        return item;
      });
      return [
        ...next,
        {
          id: nextTimelineId('subtask'),
          kind: 'subtask',
          subtask: ev.subtask,
        },
      ];
    }

    case 'subtask_status_changed': {
      const runStartIdx = lastUserIndex(prev);
      return prev.map((item, idx) => {
        if (idx <= runStartIdx) return item;
        if (item.kind === 'plan') {
          return {
            ...item,
            subtasks: item.subtasks.map((st) =>
              st.id === ev.subtask_id ? { ...st, status: ev.status } : st
            ),
          };
        }
        if (item.kind === 'subtask' && item.subtask.id === ev.subtask_id) {
          return {
            ...item,
            subtask: { ...item.subtask, status: ev.status },
          };
        }
        return item;
      });
    }

    case 'tool_approval_required': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('tool_hitl'),
          kind: 'tool_approval',
          actionId: ev.action_id,
          name: ev.name,
          args: ev.args,
          diffPreview: ev.diff_preview ?? null,
          status: 'pending',
        },
      ];
    }

    case 'tool_executing': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('tool'),
          kind: 'tool',
          name: ev.name,
          args: ev.args,
          status: 'running',
        },
      ];
    }

    case 'tool_result': {
      // `AskUserCard` already displays the question + user's answer cleanly
      if (ev.name === 'ask_user') {
        return prev;
      }
      const sealed = sealOpenBlocks(prev);
      for (let i = sealed.length - 1; i >= 0; i -= 1) {
        const it = sealed[i];
        if (it.kind === 'tool' && it.name === ev.name && it.status === 'running') {
          const updated = [...sealed];
          updated[i] = {
            ...it,
            status: ev.ok ? 'ok' : 'error',
            result: ev.result,
          };
          return updated;
        }
      }
      return [
        ...sealed,
        {
          id: nextTimelineId('tool'),
          kind: 'tool',
          name: ev.name,
          args: {},
          status: ev.ok ? 'ok' : 'error',
          result: ev.result,
        },
      ];
    }

    case 'ask_user': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('ask'),
          kind: 'ask_user',
          actionId: ev.action_id,
          question: ev.question,
          options: ev.options ?? [],
          multiSelect: Boolean(ev.multi_select),
          status: 'pending',
        },
      ];
    }

    case 'artifact_updated': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('artifact'),
          kind: 'artifact',
          artifact: ev.artifact,
        },
      ];
    }

    case 'user_steered': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('steer'),
          kind: 'user_steered',
          message: ev.message,
          timestamp: ev.timestamp,
        },
      ];
    }

    case 'subtask_evaluated': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('critic'),
          kind: 'critic',
          subtaskId: ev.subtask_id,
          attempt: ev.attempt,
          satisfied: ev.satisfied,
          reason: ev.reason,
          nextAction: ev.next_action,
          needsReplan: ev.needs_replan,
        },
      ];
    }

    case 'user_notification': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('notif'),
          kind: 'notification',
          title: ev.title,
          message: ev.message,
        },
      ];
    }

    case 'context_compacted': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('ctx'),
          kind: 'context_compacted',
          rollingSummaryChars: ev.rolling_summary_chars,
          maskedObservations: ev.masked_observations,
        },
      ];
    }

    case 'skill_loaded': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('skill'),
          kind: 'skill_loaded',
          name: ev.name,
          source: ev.source,
        },
      ];
    }

    case 'capabilities_routed': {
      return [
        ...sealOpenBlocks(prev),
        {
          id: nextTimelineId('cap_route'),
          kind: 'capabilities_routed',
          phase: ev.phase,
          activeSkills: ev.active_skills ?? [],
          injectedSkills: ev.injected_skills ?? [],
          activeToolGroups: ev.active_tool_groups ?? [],
          reasoning: ev.reasoning ?? '',
          missingSuggestions: ev.missing_suggestions ?? [],
        },
      ];
    }

    case 'interrupted': {
      return [
        ...sealOpenBlocks(prev, true),
        {
          id: nextTimelineId('int'),
          kind: 'banner',
          level: 'warning',
          message: ev.message || 'Execution interrupted.',
        },
      ];
    }

    case 'error': {
      return [
        ...sealOpenBlocks(prev, true),
        {
          id: nextTimelineId('err'),
          kind: 'banner',
          level: 'error',
          message: ev.error,
        },
      ];
    }

    case 'complete': {
      return sealOpenBlocks(prev, true);
    }

    default:
      return prev;
  }
}

export function markHitlResolved(
  items: TimelineItem[],
  actionId: string,
  decision: { approved?: boolean; feedback?: string; answer?: string }
): TimelineItem[] {
  return items.map((item) => {
    if (item.kind === 'tool_approval' && item.actionId === actionId) {
      return {
        ...item,
        status: decision.approved ? 'approved' : 'rejected',
        feedback: decision.feedback,
      };
    }
    if (item.kind === 'plan_approval' && item.actionId === actionId) {
      return {
        ...item,
        status: decision.approved ? 'approved' : 'rejected',
        feedback: decision.feedback,
      };
    }
    if (item.kind === 'ask_user' && item.actionId === actionId) {
      return {
        ...item,
        status: 'answered',
        answer: decision.answer,
      };
    }
    return item;
  });
}

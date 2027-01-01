import type {
  ContextCompaction,
  DurableEventEnvelope,
  Message,
  ModelUsageRecordedEvent,
  SessionRecord,
  SessionSummary,
  SessionUsage,
  StreamDeltaPayload,
  StreamToolCall,
  TodoList,
  TokenUsage,
} from "../../api/types";

export const EMPTY_SESSION_USAGE: SessionUsage = {
  total: {
    prompt_tokens: 0,
    completion_tokens: 0,
    total_tokens: 0,
    cached_tokens: 0,
    cache_creation_tokens: 0,
    reasoning_tokens: 0,
  },
  last_context: null,
};

export type ConnectionStatus =
  | "connecting"
  | "open"
  | "reconnecting"
  | "disconnected";

export interface StreamState {
  session_id: string;
  turn_id: string;
  text: string;
  reasoning: string;
  /** Live tool calls in first-seen order; ephemeral until the message lands. */
  tool_calls: StreamToolCall[];
  last_stream_index: number;
}

/** Client-only snapshot of an assistant reply interrupted by cancellation. */
export interface StoppedRunState {
  session_id: string;
  turn_id: string;
  text: string;
  reasoning: string;
}

export interface ChatState {
  sessions: Record<string, SessionRecord>;
  sessionOrder: string[];
  streams: Record<string, StreamState>;
  /** Latest cancelled reply per session; not persisted by the backend. */
  stoppedRuns: Record<string, StoppedRunState>;
  /** Highest durable seq observed per session; sequences are session-local. */
  lastDurableSeqBySession: Record<string, number>;
  /** Turns that already reached a terminal event, per session. */
  closedTurnsBySession: Record<string, Record<string, true>>;
  connectionStatus: ConnectionStatus;
}

export type ChatAction =
  | { type: "sessions_loaded"; sessions: SessionSummary[] }
  | { type: "session_loaded"; record: SessionRecord }
  | { type: "session_summary_updated"; summary: SessionSummary }
  | {
      type: "compaction_applied";
      sessionId: string;
      compaction: ContextCompaction;
    }
  | {
      type: "todos_updated";
      sessionId: string;
      todos: TodoList;
    }
  | { type: "session_removed"; sessionId: string }
  | { type: "dismiss_stopped_run"; sessionId: string }
  | { type: "durable_event"; envelope: DurableEventEnvelope }
  | { type: "stream_delta"; delta: StreamDeltaPayload }
  | { type: "stream_delta_batch"; deltas: StreamDeltaPayload[] }
  | { type: "resync_reset"; sessionId: string; highWaterSeq: number }
  | { type: "connection_changed"; status: ConnectionStatus };

export const initialChatState: ChatState = {
  sessions: {},
  sessionOrder: [],
  streams: {},
  stoppedRuns: {},
  lastDurableSeqBySession: {},
  closedTurnsBySession: {},
  connectionStatus: "connecting",
};

/**
 * Detects a durable sequence gap (`envelope.seq > seenSeq + 1`) for an
 * already-initialized session. When true, the caller must resync from the
 * session snapshot instead of silently dropping intermediate events.
 */
export function hasDurableSeqGap(
  state: ChatState,
  envelope: DurableEventEnvelope,
): boolean {
  const id = envelope.session_id;
  const seenSeq = Math.max(
    state.lastDurableSeqBySession[id] ?? 0,
    state.sessions[id]?.last_seq ?? 0,
  );
  return seenSeq > 0 && envelope.seq > seenSeq + 1;
}

/**
 * Pure policy deciding whether a durable event should surface a live error toast.
 * Historical replays, duplicate seqs, and background sessions never trigger toasts.
 */
export function shouldNotifyTurnFailure(
  envelope: DurableEventEnvelope,
  activeSessionId: string | null,
  state: ChatState,
): string | null {
  if (envelope.event.type !== "turn_failed") return null;
  if (!activeSessionId || envelope.session_id !== activeSessionId) return null;
  const lastDurableSeq =
    state.lastDurableSeqBySession[envelope.session_id] ?? 0;
  if (envelope.seq <= lastDurableSeq) {
    return null;
  }
  const existing = state.sessions[envelope.session_id];
  if (existing && envelope.seq <= existing.last_seq) {
    return null;
  }
  return `Turn ${envelope.event.turn_id} failed: ${envelope.event.error}`;
}

function removeStreamForSession(
  streams: Record<string, StreamState>,
  sessionId: string,
): Record<string, StreamState> {
  const next: Record<string, StreamState> = {};
  for (const [turnId, stream] of Object.entries(streams)) {
    if (stream.session_id !== sessionId) {
      next[turnId] = stream;
    }
  }
  return next;
}

function removeStreamByTurn(
  streams: Record<string, StreamState>,
  turnId: string,
): Record<string, StreamState> {
  if (!(turnId in streams)) return streams;
  const next = { ...streams };
  delete next[turnId];
  return next;
}

function removeStoppedRun(
  runs: Record<string, StoppedRunState>,
  sessionId: string,
): Record<string, StoppedRunState> {
  if (!(sessionId in runs)) return runs;
  const next = { ...runs };
  delete next[sessionId];
  return next;
}

/**
 * Adds a single call's usage to cumulative usage.
 */
export function accumulateTokenUsage(
  previous: TokenUsage,
  delta: TokenUsage,
): TokenUsage {
  return {
    prompt_tokens: previous.prompt_tokens + delta.prompt_tokens,
    completion_tokens: previous.completion_tokens + delta.completion_tokens,
    total_tokens: previous.total_tokens + delta.total_tokens,
    cached_tokens: (previous.cached_tokens ?? 0) + (delta.cached_tokens ?? 0),
    cache_creation_tokens:
      (previous.cache_creation_tokens ?? 0) +
      (delta.cache_creation_tokens ?? 0),
    reasoning_tokens:
      (previous.reasoning_tokens ?? 0) + (delta.reasoning_tokens ?? 0),
  };
}

/**
 * Extracts a single call's usage from a `model_usage_recorded` event.
 */
export function usageFromRecordedEvent(
  event: ModelUsageRecordedEvent,
): TokenUsage {
  return {
    prompt_tokens: event.prompt_tokens,
    completion_tokens: event.completion_tokens,
    total_tokens: event.total_tokens,
    cached_tokens: event.cached_tokens ?? 0,
    cache_creation_tokens: event.cache_creation_tokens ?? 0,
    reasoning_tokens: event.reasoning_tokens ?? 0,
  };
}

/**
 * Replaces a live tool call with the same `call_id` in place, or appends it,
 * so repeated deltas update one bubble entry without reordering the list.
 */
export function upsertToolCall(
  toolCalls: StreamToolCall[],
  toolCall: StreamToolCall,
): StreamToolCall[] {
  const index = toolCalls.findIndex((item) => item.call_id === toolCall.call_id);
  if (index === -1) {
    return [...toolCalls, toolCall];
  }
  const next = [...toolCalls];
  next[index] = toolCall;
  return next;
}

function applyDurableEvent(
  state: ChatState,
  envelope: DurableEventEnvelope,
): ChatState {
  const id = envelope.session_id;
  const seenSeq = state.lastDurableSeqBySession[id] ?? 0;
  if (envelope.seq <= seenSeq) {
    return state;
  }

  const lastDurableSeqBySession = {
    ...state.lastDurableSeqBySession,
    [id]: envelope.seq,
  };
  const { event, timestamp } = envelope;

  if (event.type === "session_deleted") {
    if (!(id in state.sessions)) {
      return { ...state, lastDurableSeqBySession };
    }
    const nextSessions = { ...state.sessions };
    delete nextSessions[id];
    const nextClosedTurns = { ...state.closedTurnsBySession };
    delete nextClosedTurns[id];
    return {
      ...state,
      lastDurableSeqBySession,
      sessions: nextSessions,
      sessionOrder: state.sessionOrder.filter((item) => item !== id),
      streams: removeStreamForSession(state.streams, id),
      stoppedRuns: removeStoppedRun(state.stoppedRuns, id),
      closedTurnsBySession: nextClosedTurns,
    };
  }

  if (event.type === "session_created") {
    if (id in state.sessions) {
      return { ...state, lastDurableSeqBySession };
    }
    const created: SessionRecord = {
      summary: {
        id,
        title: event.title,
        status: "active",
        turn_status: "idle",
        provider_id: event.provider_id,
        model: event.model,
        preset_id: event.preset_id ?? "standard",
        workspace_root: event.workspace_root,
        workspace_managed: false,
        extra_roots: event.extra_roots ?? [],
        system_prompt_override: event.system_prompt_override,
        created_at: timestamp,
        updated_at: timestamp,
      },
      messages: [],
      usage: EMPTY_SESSION_USAGE,
      last_seq: envelope.seq,
      compaction: null,
      active_turn_id: null,
    };
    return {
      ...state,
      lastDurableSeqBySession,
      sessions: { ...state.sessions, [id]: created },
      sessionOrder: [...state.sessionOrder, id],
    };
  }

  const existing = state.sessions[id];
  if (!existing) {
    return { ...state, lastDurableSeqBySession };
  }

  // Skip re-applying events already covered by the loaded session snapshot.
  if (envelope.seq <= existing.last_seq) {
    return { ...state, lastDurableSeqBySession };
  }

  let messages = existing.messages;
  let usage = existing.usage ?? EMPTY_SESSION_USAGE;
  let turn_status = existing.summary.turn_status;
  let streams = state.streams;
  let stoppedRuns = state.stoppedRuns;
  let compaction = existing.compaction ?? null;
  let todos = existing.todos;
  let activeTurnId = existing.active_turn_id ?? null;
  let closedTurnsBySession = state.closedTurnsBySession;
  const closeTurn = (turnId: string) => {
    closedTurnsBySession = {
      ...closedTurnsBySession,
      [id]: {
        ...(closedTurnsBySession[id] ?? {}),
        [turnId]: true,
      },
    };
  };

  switch (event.type) {
    case "turn_started": {
      turn_status = "running";
      activeTurnId = event.turn_id;
      const userMessage: Message = {
        ...event.user_message,
        turn_id: event.user_message.turn_id ?? event.turn_id,
      };
      messages = [...messages, userMessage];
      stoppedRuns = removeStoppedRun(stoppedRuns, id);
      break;
    }
    case "message_added": {
      const message: Message = {
        ...event.message,
        turn_id: event.message.turn_id ?? event.turn_id,
      };
      messages = [...messages, message];
      if (message.role === "assistant") {
        streams = removeStreamByTurn(streams, event.turn_id);
      }
      break;
    }
    case "model_usage_recorded": {
      const callUsage = usageFromRecordedEvent(event);
      // The single-call snapshot always exposes all detail counters as
      // numbers so the UI can display "0" honestly for legacy callers.
      const lastContextUsage: TokenUsage = {
        ...callUsage,
        cached_tokens: callUsage.cached_tokens ?? 0,
        cache_creation_tokens: callUsage.cache_creation_tokens ?? 0,
        reasoning_tokens: callUsage.reasoning_tokens ?? 0,
      };
      usage = {
        total: accumulateTokenUsage(usage.total, callUsage),
        last_context: {
          turn_id: event.turn_id,
          provider_id: event.provider_id,
          model_id: event.model_id,
          usage: lastContextUsage,
        },
      };
      break;
    }
    case "subagent_usage_recorded": {
      usage = {
        total: accumulateTokenUsage(usage.total, {
          prompt_tokens: event.prompt_tokens,
          completion_tokens: event.completion_tokens,
          total_tokens: event.total_tokens,
          cached_tokens: event.cached_tokens,
          cache_creation_tokens: event.cache_creation_tokens,
          reasoning_tokens: event.reasoning_tokens,
        }),
        last_context: usage.last_context,
      };
      break;
    }
    case "turn_completed":
      turn_status = "completed";
      streams = removeStreamByTurn(streams, event.turn_id);
      if (activeTurnId === event.turn_id) activeTurnId = null;
      closeTurn(event.turn_id);
      break;
    case "turn_cancelled": {
      turn_status = "cancelled";
      {
        const partial = state.streams[event.turn_id];
        // Cancelled turns persist partial output as a durable assistant
        // message before this event. Only fall back to the transient stream
        // snapshot when no durable partial exists, so the UI never shows both.
        const hasDurablePartial = messages.some(
          (message) =>
            message.turn_id === event.turn_id &&
            message.role === "assistant",
        );
        stoppedRuns = removeStoppedRun(stoppedRuns, id);
        if (partial && !hasDurablePartial) {
          stoppedRuns = {
            ...stoppedRuns,
            [id]: {
              session_id: id,
              turn_id: event.turn_id,
              text: partial.text,
              reasoning: partial.reasoning,
            },
          };
        }
      }
      streams = removeStreamByTurn(streams, event.turn_id);
      if (activeTurnId === event.turn_id) activeTurnId = null;
      closeTurn(event.turn_id);
      break;
    }
    case "turn_failed":
      turn_status = "failed";
      streams = removeStreamByTurn(streams, event.turn_id);
      if (activeTurnId === event.turn_id) activeTurnId = null;
      closeTurn(event.turn_id);
      break;
    case "conversation_rewound": {
      const keep = Math.max(0, Math.min(event.keep_messages, messages.length));
      messages = messages.slice(0, keep);
      if (compaction && compaction.compacted_messages > keep) {
        compaction = null;
      }
      stoppedRuns = removeStoppedRun(stoppedRuns, id);
      streams = removeStreamForSession(streams, id);
      activeTurnId = null;
      break;
    }
    case "branch_prepared": {
      if (event.parent_turn_id) {
        // Retain all messages up to and including the parent turn.
        let lastParentIdx = -1;
        for (let i = messages.length - 1; i >= 0; i -= 1) {
          if (messages[i]?.turn_id === event.parent_turn_id) {
            lastParentIdx = i;
            break;
          }
        }
        messages = lastParentIdx >= 0 ? messages.slice(0, lastParentIdx + 1) : [];
      } else {
        messages = [];
      }
      if (compaction && compaction.compacted_messages > messages.length) {
        compaction = null;
      }
      stoppedRuns = removeStoppedRun(stoppedRuns, id);
      streams = removeStreamForSession(streams, id);
      activeTurnId = null;
      break;
    }
    case "branch_selected": {
      stoppedRuns = removeStoppedRun(stoppedRuns, id);
      streams = removeStreamForSession(streams, id);
      activeTurnId = null;
      break;
    }
    case "tool_call_started":
    case "tool_call_finished":
      break;
    case "context_compacted":
      compaction = {
        summary: event.summary,
        compacted_messages: event.compacted_messages,
        tokens_before: event.tokens_before,
        tokens_after: event.tokens_after,
      };
      break;
    case "model_changed":
    case "session_updated":
      break;
    case "todo_updated":
      if (event.todos.revision >= (todos?.revision ?? 0)) {
        todos = event.todos;
      }
      break;
  }

  const summaryOverrides =
    event.type === "model_changed"
      ? { provider_id: event.provider_id, model: event.model }
      : event.type === "session_updated"
        ? {
            title: event.title ?? undefined,
            status: event.status,
            provider_id: event.provider_id,
            model: event.model,
            preset_id: event.preset_id,
            workspace_root: event.workspace_root,
            extra_roots: event.extra_roots ?? [],
            system_prompt_override: event.system_prompt_override,
          }
        : {};
  const updated: SessionRecord = {
    summary: {
      ...existing.summary,
      turn_status,
      updated_at: timestamp,
      ...summaryOverrides,
    },
    messages,
    branches: existing.branches,
    tree_nodes: existing.tree_nodes,
    usage,
    last_seq: Math.max(existing.last_seq, envelope.seq),
    compaction,
    todos,
    active_turn_id: activeTurnId,
  };

  return {
    ...state,
    lastDurableSeqBySession,
    sessions: { ...state.sessions, [id]: updated },
    streams,
    stoppedRuns,
    closedTurnsBySession,
  };
}

function applyStreamDelta(
  state: ChatState,
  delta: StreamDeltaPayload,
): ChatState {
  if (state.closedTurnsBySession[delta.session_id]?.[delta.turn_id]) {
    return state;
  }
  const existing = state.streams[delta.turn_id];
  if (existing && delta.stream_index <= existing.last_stream_index) {
    return state;
  }
  const base: StreamState = existing ?? {
    session_id: delta.session_id,
    turn_id: delta.turn_id,
    text: "",
    reasoning: "",
    tool_calls: [],
    last_stream_index: -1,
  };
  // Older in-memory stream fixtures may predate `tool_calls`.
  const baseToolCalls = base.tool_calls ?? [];
  const toolCalls =
    delta.kind === "tool_call" && delta.tool_call
      ? upsertToolCall(baseToolCalls, delta.tool_call)
      : baseToolCalls;
  const nextStream: StreamState = {
    ...base,
    last_stream_index: delta.stream_index,
    tool_calls: toolCalls,
    text: delta.kind === "text" ? base.text + delta.delta : base.text,
    reasoning:
      delta.kind === "reasoning"
        ? base.reasoning + delta.delta
        : base.reasoning,
  };
  return {
    ...state,
    streams: {
      ...state.streams,
      [delta.turn_id]: nextStream,
    },
  };
}

export function chatReducer(state: ChatState, action: ChatAction): ChatState {
  switch (action.type) {
    case "sessions_loaded": {
      const nextSessions: Record<string, SessionRecord> = {};
      const nextOrder: string[] = [];
      for (const summary of action.sessions) {
        const existing = state.sessions[summary.id];
        nextSessions[summary.id] = {
          summary,
          messages: existing ? existing.messages : [],
          branches: existing?.branches,
          tree_nodes: existing?.tree_nodes,
          usage: existing ? existing.usage : EMPTY_SESSION_USAGE,
          last_seq: existing ? existing.last_seq : 0,
          compaction: existing ? (existing.compaction ?? null) : null,
          todos: existing?.todos,
          active_turn_id: existing ? (existing.active_turn_id ?? null) : null,
        };
        nextOrder.push(summary.id);
      }
      return {
        ...state,
        sessions: nextSessions,
        sessionOrder: nextOrder,
      };
    }
    case "session_loaded": {
      const id = action.record.summary.id;
      const existing = state.sessions[id];
      // A response from an older snapshot request must not roll back state
      // already advanced by live durable events on the active stream.
      if (existing && existing.last_seq > action.record.last_seq) {
        return state;
      }
      // Prefer the snapshot's explicit field (including null). A legacy
      // snapshot without the field falls back to the live value only while it
      // still reports a running turn; otherwise the session is idle.
      const snapshotActiveTurnId =
        action.record.active_turn_id !== undefined
          ? action.record.active_turn_id
          : action.record.summary.turn_status === "running"
            ? (existing?.active_turn_id ?? null)
            : null;
      const mergedTodos =
        existing?.todos &&
        existing.todos.revision > (action.record.todos?.revision ?? 0)
          ? existing.todos
          : action.record.todos;
      const record: SessionRecord = {
        ...action.record,
        todos: mergedTodos,
        active_turn_id: snapshotActiveTurnId ?? null,
      };
      const nextOrder = state.sessionOrder.includes(id)
        ? state.sessionOrder
        : [...state.sessionOrder, id];
      return {
        ...state,
        sessions: { ...state.sessions, [id]: record },
        sessionOrder: nextOrder,
        lastDurableSeqBySession: {
          ...state.lastDurableSeqBySession,
          [id]: Math.max(
            state.lastDurableSeqBySession[id] ?? 0,
            action.record.last_seq,
          ),
        },
      };
    }
    case "session_summary_updated": {
      const existing = state.sessions[action.summary.id];
      if (!existing) return state;
      return {
        ...state,
        sessions: {
          ...state.sessions,
          [action.summary.id]: {
            ...existing,
            summary: action.summary,
            active_turn_id: existing.active_turn_id ?? null,
          },
        },
      };
    }
    case "compaction_applied": {
      const existing = state.sessions[action.sessionId];
      if (!existing) return state;
      return {
        ...state,
        sessions: {
          ...state.sessions,
          [action.sessionId]: {
            ...existing,
            compaction: action.compaction,
            active_turn_id: existing.active_turn_id ?? null,
          },
        },
      };
    }
    case "todos_updated": {
      const existing = state.sessions[action.sessionId];
      if (!existing) return state;
      if (action.todos.revision < (existing.todos?.revision ?? 0)) {
        return state;
      }
      return {
        ...state,
        sessions: {
          ...state.sessions,
          [action.sessionId]: {
            ...existing,
            todos: action.todos,
          },
        },
      };
    }
    case "session_removed": {
      const nextSessions = { ...state.sessions };
      delete nextSessions[action.sessionId];
      const nextClosedTurns = { ...state.closedTurnsBySession };
      delete nextClosedTurns[action.sessionId];
      return {
        ...state,
        sessions: nextSessions,
        sessionOrder: state.sessionOrder.filter(
          (item) => item !== action.sessionId,
        ),
        streams: removeStreamForSession(state.streams, action.sessionId),
        stoppedRuns: removeStoppedRun(state.stoppedRuns, action.sessionId),
        closedTurnsBySession: nextClosedTurns,
      };
    }
    case "dismiss_stopped_run":
      return {
        ...state,
        stoppedRuns: removeStoppedRun(state.stoppedRuns, action.sessionId),
      };
    case "durable_event":
      return applyDurableEvent(state, action.envelope);
    case "stream_delta":
      return applyStreamDelta(state, action.delta);
    case "stream_delta_batch": {
      let next = state;
      for (const delta of action.deltas) {
        next = applyStreamDelta(next, delta);
      }
      return next;
    }
    case "resync_reset":
      return {
        ...state,
        streams: removeStreamForSession(state.streams, action.sessionId),
        stoppedRuns: removeStoppedRun(state.stoppedRuns, action.sessionId),
        lastDurableSeqBySession: {
          ...state.lastDurableSeqBySession,
          [action.sessionId]: Math.max(
            state.lastDurableSeqBySession[action.sessionId] ?? 0,
            action.highWaterSeq,
          ),
        },
      };
    case "connection_changed":
      return {
        ...state,
        connectionStatus: action.status,
      };
  }
}

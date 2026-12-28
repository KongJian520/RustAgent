import type {
  DurableEventEnvelope,
  SessionRecord,
  SessionSummary,
  StreamDeltaPayload,
} from "../../api/types";

export type ConnectionStatus = "connecting" | "open" | "reconnecting";

export interface StreamState {
  session_id: string;
  turn_id: string;
  text: string;
  reasoning: string;
  last_stream_index: number;
}

export interface ChatState {
  sessions: Record<string, SessionRecord>;
  sessionOrder: string[];
  streams: Record<string, StreamState>;
  lastDurableSeq: number;
  connectionStatus: ConnectionStatus;
  error: string | null;
}

export type ChatAction =
  | { type: "sessions_loaded"; sessions: SessionSummary[] }
  | { type: "session_loaded"; record: SessionRecord }
  | { type: "session_removed"; sessionId: string }
  | { type: "durable_event"; envelope: DurableEventEnvelope }
  | { type: "stream_delta"; delta: StreamDeltaPayload }
  | { type: "resync_reset"; highWaterSeq: number }
  | { type: "connection_changed"; status: ConnectionStatus }
  | { type: "error_set"; error: string | null };

export const initialChatState: ChatState = {
  sessions: {},
  sessionOrder: [],
  streams: {},
  lastDurableSeq: 0,
  connectionStatus: "connecting",
  error: null,
};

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

function applyDurableEvent(
  state: ChatState,
  envelope: DurableEventEnvelope,
): ChatState {
  if (envelope.seq <= state.lastDurableSeq) {
    return state;
  }

  const lastDurableSeq = envelope.seq;
  const { session_id: id, event, timestamp } = envelope;

  if (event.type === "session_deleted") {
    const nextSessions = { ...state.sessions };
    delete nextSessions[id];
    return {
      ...state,
      lastDurableSeq,
      sessions: nextSessions,
      sessionOrder: state.sessionOrder.filter((item) => item !== id),
      streams: removeStreamForSession(state.streams, id),
    };
  }

  if (event.type === "session_created") {
    if (id in state.sessions) {
      return { ...state, lastDurableSeq };
    }
    const created: SessionRecord = {
      summary: {
        id,
        title: event.title,
        status: "active",
        turn_status: "idle",
        provider_id: event.provider_id,
        model: event.model,
        created_at: timestamp,
        updated_at: timestamp,
      },
      messages: [],
      last_seq: envelope.seq,
    };
    return {
      ...state,
      lastDurableSeq,
      sessions: { ...state.sessions, [id]: created },
      sessionOrder: [...state.sessionOrder, id],
    };
  }

  const existing = state.sessions[id];
  if (!existing) {
    return { ...state, lastDurableSeq };
  }

  let messages = existing.messages;
  let turn_status = existing.summary.turn_status;
  let streams = state.streams;
  let error = state.error;

  switch (event.type) {
    case "turn_started":
      turn_status = "running";
      messages = [...messages, event.user_message];
      break;
    case "message_added":
      messages = [...messages, event.message];
      if (event.message.role === "assistant") {
        streams = removeStreamByTurn(streams, event.turn_id);
      }
      break;
    case "turn_completed":
      turn_status = "completed";
      streams = removeStreamByTurn(streams, event.turn_id);
      break;
    case "turn_cancelled":
      turn_status = "cancelled";
      streams = removeStreamByTurn(streams, event.turn_id);
      break;
    case "turn_failed":
      turn_status = "failed";
      streams = removeStreamByTurn(streams, event.turn_id);
      error = `Turn ${event.turn_id} failed: ${event.error}`;
      break;
    case "tool_call_started":
    case "tool_call_finished":
      break;
  }

  const updated: SessionRecord = {
    summary: {
      ...existing.summary,
      turn_status,
      updated_at: timestamp,
    },
    messages,
    last_seq: Math.max(existing.last_seq, envelope.seq),
  };

  return {
    ...state,
    lastDurableSeq,
    sessions: { ...state.sessions, [id]: updated },
    streams,
    error,
  };
}

function applyStreamDelta(
  state: ChatState,
  delta: StreamDeltaPayload,
): ChatState {
  const existing = state.streams[delta.turn_id];
  if (existing && delta.stream_index <= existing.last_stream_index) {
    return state;
  }
  const base: StreamState = existing ?? {
    session_id: delta.session_id,
    turn_id: delta.turn_id,
    text: "",
    reasoning: "",
    last_stream_index: -1,
  };
  const nextStream: StreamState = {
    ...base,
    last_stream_index: delta.stream_index,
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
          last_seq: existing ? existing.last_seq : 0,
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
      const nextOrder = state.sessionOrder.includes(id)
        ? state.sessionOrder
        : [...state.sessionOrder, id];
      return {
        ...state,
        sessions: { ...state.sessions, [id]: action.record },
        sessionOrder: nextOrder,
      };
    }
    case "session_removed": {
      const nextSessions = { ...state.sessions };
      delete nextSessions[action.sessionId];
      return {
        ...state,
        sessions: nextSessions,
        sessionOrder: state.sessionOrder.filter(
          (item) => item !== action.sessionId,
        ),
        streams: removeStreamForSession(state.streams, action.sessionId),
      };
    }
    case "durable_event":
      return applyDurableEvent(state, action.envelope);
    case "stream_delta":
      return applyStreamDelta(state, action.delta);
    case "resync_reset":
      return {
        ...state,
        streams: {},
        lastDurableSeq: Math.max(state.lastDurableSeq, action.highWaterSeq),
      };
    case "connection_changed":
      return {
        ...state,
        connectionStatus: action.status,
      };
    case "error_set":
      return {
        ...state,
        error: action.error,
      };
  }
}

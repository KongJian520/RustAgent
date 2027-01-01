import type {
  ApprovalResolvedPayload,
  DurableEventEnvelope,
  PendingApproval,
  ResyncPayload,
  StreamDeltaPayload,
  StreamToolCall,
} from "./types";

export interface EventStreamOptions {
  sessionId: string;
  afterSeq?: number;
  onOpen?: () => void;
  onError?: (event: Event) => void;
  /** Fired when `EventSource` enters `CLOSED` (readyState === 2) and will not auto-reconnect. */
  onClosed?: (event: Event) => void;
  onSessionEvent?: (envelope: DurableEventEnvelope) => void;
  onStreamDelta?: (delta: StreamDeltaPayload) => void;
  onResync?: (payload: ResyncPayload) => void;
  onApprovalRequested?: (approval: PendingApproval) => void;
  onApprovalResolved?: (payload: ApprovalResolvedPayload) => void;
  onParseError?: (eventName: string, rawData: string, error: unknown) => void;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isMessageLike(value: unknown): boolean {
  if (!isObject(value)) return false;
  const role = value.role;
  return (
    (role === "system" ||
      role === "user" ||
      role === "assistant" ||
      role === "tool") &&
    Array.isArray(value.parts)
  );
}

function isSessionStatus(value: unknown): boolean {
  return value === "active" || value === "archived";
}

function isSessionEvent(value: unknown): boolean {
  if (!isObject(value) || typeof value.type !== "string") return false;
  switch (value.type) {
    case "session_created":
      return (
        typeof value.provider_id === "string" &&
        typeof value.model === "string" &&
        typeof value.workspace_root === "string"
      );
    case "session_deleted":
      return true;
    case "turn_started":
      return (
        typeof value.turn_id === "string" && isMessageLike(value.user_message)
      );
    case "tool_call_started":
      return (
        typeof value.turn_id === "string" &&
        isFiniteNumber(value.step) &&
        typeof value.call_id === "string" &&
        typeof value.name === "string"
      );
    case "tool_call_finished":
      return (
        typeof value.turn_id === "string" &&
        isFiniteNumber(value.step) &&
        typeof value.call_id === "string" &&
        typeof value.content === "string" &&
        typeof value.is_error === "boolean"
      );
    case "message_added":
      return typeof value.turn_id === "string" && isMessageLike(value.message);
    case "model_usage_recorded":
      return (
        typeof value.turn_id === "string" &&
        typeof value.provider_id === "string" &&
        typeof value.model_id === "string" &&
        isFiniteNumber(value.prompt_tokens) &&
        isFiniteNumber(value.completion_tokens) &&
        isFiniteNumber(value.total_tokens)
      );
    case "subagent_usage_recorded":
      return (
        typeof value.turn_id === "string" &&
        isFiniteNumber(value.prompt_tokens) &&
        isFiniteNumber(value.completion_tokens) &&
        isFiniteNumber(value.total_tokens)
      );
    case "turn_completed":
      return (
        typeof value.turn_id === "string" &&
        (value.outcome === "completed" ||
          value.outcome === "max_steps_reached") &&
        typeof value.final_text === "string" &&
        isFiniteNumber(value.steps_executed) &&
        isFiniteNumber(value.prompt_tokens) &&
        isFiniteNumber(value.completion_tokens) &&
        isFiniteNumber(value.total_tokens)
      );
    case "turn_cancelled":
      return typeof value.turn_id === "string";
    case "turn_failed":
      return (
        typeof value.turn_id === "string" && typeof value.error === "string"
      );
    case "conversation_rewound":
      return isFiniteNumber(value.keep_messages);
    case "branch_prepared":
      return (
        value.parent_turn_id === undefined ||
        typeof value.parent_turn_id === "string"
      );
    case "branch_selected":
    case "branch_pruned":
      return typeof value.turn_id === "string";
    case "todo_updated":
      return (
        isObject(value.todos) &&
        isFiniteNumber(value.todos.revision) &&
        Array.isArray(value.todos.items)
      );
    case "context_compacted":
      return (
        typeof value.summary === "string" &&
        isFiniteNumber(value.compacted_messages) &&
        isFiniteNumber(value.tokens_before) &&
        isFiniteNumber(value.tokens_after)
      );
    case "model_changed":
      return (
        typeof value.provider_id === "string" &&
        typeof value.model === "string"
      );
    case "session_updated":
      return (
        (value.title === null || typeof value.title === "string") &&
        isSessionStatus(value.status) &&
        typeof value.provider_id === "string" &&
        typeof value.model === "string" &&
        typeof value.preset_id === "string" &&
        typeof value.workspace_root === "string"
      );
    default:
      return false;
  }
}

function isDurableEnvelope(value: unknown): value is DurableEventEnvelope {
  return (
    isObject(value) &&
    isFiniteNumber(value.seq) &&
    typeof value.session_id === "string" &&
    typeof value.timestamp === "string" &&
    isSessionEvent(value.event)
  );
}

function isStreamToolCall(value: unknown): value is StreamToolCall {
  return (
    isObject(value) &&
    typeof value.call_id === "string" &&
    typeof value.name === "string"
  );
}

function isStreamDeltaKind(
  value: unknown,
): value is StreamDeltaPayload["kind"] {
  return value === "text" || value === "reasoning" || value === "tool_call";
}

function isStreamDelta(value: unknown): value is StreamDeltaPayload {
  if (
    !isObject(value) ||
    typeof value.session_id !== "string" ||
    typeof value.turn_id !== "string" ||
    typeof value.stream_index !== "number" ||
    typeof value.step !== "number" ||
    !isStreamDeltaKind(value.kind) ||
    typeof value.delta !== "string"
  ) {
    return false;
  }
  if (value.kind === "tool_call") {
    return isStreamToolCall(value.tool_call);
  }
  // Text/reasoning deltas predate `tool_call`; accept it only when well formed.
  return value.tool_call === undefined || isStreamToolCall(value.tool_call);
}

function isResyncPayload(value: unknown): value is ResyncPayload {
  return (
    isObject(value) &&
    typeof value.reason === "string" &&
    typeof value.high_water_seq === "number"
  );
}

/**
 * Builds the SSE URL for `/api/sessions/{sessionId}/events`.
 *
 * `afterSeq` is a session-local durable event sequence. When omitted, the
 * backend defaults to `Last-Event-ID` or `0`.
 */
export function buildEventsUrl(sessionId: string, afterSeq?: number): string {
  const base = `/api/sessions/${encodeURIComponent(sessionId)}/events`;
  if (afterSeq === undefined) {
    return base;
  }
  return `${base}?after_seq=${encodeURIComponent(String(afterSeq))}`;
}

/**
 * Opens an `EventSource` connection and parses typed backend events.
 *
 * Returns a cleanup function that closes the underlying connection.
 */
export function openEventStream(options: EventStreamOptions): () => void {
  const source = new EventSource(
    buildEventsUrl(options.sessionId, options.afterSeq),
  );

  source.onopen = () => {
    options.onOpen?.();
  };

  source.onerror = (event) => {
    const closedState =
      typeof EventSource !== "undefined" &&
      typeof EventSource.CLOSED === "number"
        ? EventSource.CLOSED
        : 2;
    if (source.readyState === closedState) {
      options.onClosed?.(event);
      return;
    }
    options.onError?.(event);
  };

  source.addEventListener("session_event", (event) => {
    const raw = (event as MessageEvent<string>).data;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (!isDurableEnvelope(parsed)) {
        options.onParseError?.(
          "session_event",
          raw,
          new Error("Invalid durable event payload"),
        );
        return;
      }
      options.onSessionEvent?.(parsed);
    } catch (error) {
      options.onParseError?.("session_event", raw, error);
    }
  });

  source.addEventListener("stream_delta", (event) => {
    const raw = (event as MessageEvent<string>).data;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (!isStreamDelta(parsed)) {
        options.onParseError?.(
          "stream_delta",
          raw,
          new Error("Invalid stream delta payload"),
        );
        return;
      }
      options.onStreamDelta?.(parsed);
    } catch (error) {
      options.onParseError?.("stream_delta", raw, error);
    }
  });

  source.addEventListener("resync", (event) => {
    const raw = (event as MessageEvent<string>).data;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (!isResyncPayload(parsed)) {
        options.onParseError?.(
          "resync",
          raw,
          new Error("Invalid resync payload"),
        );
        return;
      }
      options.onResync?.(parsed);
    } catch (error) {
      options.onParseError?.("resync", raw, error);
    }
  });

  source.addEventListener("approval_requested", (event) => {
    const raw = (event as MessageEvent<string>).data;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (isPendingApproval(parsed)) {
        options.onApprovalRequested?.(parsed);
      }
    } catch (error) {
      options.onParseError?.("approval_requested", raw, error);
    }
  });

  source.addEventListener("approval_resolved", (event) => {
    const raw = (event as MessageEvent<string>).data;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (isApprovalResolvedPayload(parsed)) {
        options.onApprovalResolved?.(parsed);
      }
    } catch (error) {
      options.onParseError?.("approval_resolved", raw, error);
    }
  });

  return () => {
    source.close();
  };
}

function isPendingApproval(value: unknown): value is PendingApproval {
  if (!isObject(value)) return false;
  return (
    typeof value.approval_id === "string" &&
    typeof value.session_id === "string" &&
    typeof value.turn_id === "string" &&
    typeof value.call_id === "string" &&
    typeof value.tool_name === "string" &&
    typeof value.tool_source === "string" &&
    typeof value.created_at === "string"
  );
}

function isApprovalResolvedPayload(
  value: unknown,
): value is ApprovalResolvedPayload {
  if (!isObject(value)) return false;
  return (
    typeof value.session_id === "string" &&
    typeof value.approval_id === "string" &&
    typeof value.decision === "string"
  );
}

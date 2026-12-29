import type {
  DurableEventEnvelope,
  ResyncPayload,
  StreamDeltaPayload,
  StreamToolCall,
} from "./types";

export interface EventStreamOptions {
  sessionId: string;
  afterSeq?: number;
  onOpen?: () => void;
  onError?: (event: Event) => void;
  onSessionEvent?: (envelope: DurableEventEnvelope) => void;
  onStreamDelta?: (delta: StreamDeltaPayload) => void;
  onResync?: (payload: ResyncPayload) => void;
  onParseError?: (eventName: string, rawData: string, error: unknown) => void;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

const DURABLE_EVENT_TYPES = new Set([
  "session_created",
  "session_deleted",
  "turn_started",
  "tool_call_started",
  "tool_call_finished",
  "message_added",
  "model_usage_recorded",
  "turn_completed",
  "turn_cancelled",
  "turn_failed",
  "conversation_rewound",
  "context_compacted",
  "model_changed",
  "session_updated",
]);

function isDurableEnvelope(value: unknown): value is DurableEventEnvelope {
  return (
    isObject(value) &&
    typeof value.seq === "number" &&
    typeof value.session_id === "string" &&
    typeof value.timestamp === "string" &&
    isObject(value.event) &&
    typeof value.event.type === "string" &&
    DURABLE_EVENT_TYPES.has(value.event.type)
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

  return () => {
    source.close();
  };
}

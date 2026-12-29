import { afterEach, describe, expect, it, vi } from "vitest";
import { buildEventsUrl, openEventStream } from "./events";

class FakeEventSource {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 2;
  static lastInstance: FakeEventSource | null = null;
  url: string;
  readyState = FakeEventSource.CONNECTING;
  closed = false;
  onopen: (() => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  listeners = new Map<string, Array<(event: MessageEvent<string>) => void>>();

  constructor(url: string) {
    this.url = url;
    FakeEventSource.lastInstance = this;
  }

  addEventListener(
    name: string,
    handler: (event: MessageEvent<string>) => void,
  ) {
    const list = this.listeners.get(name) ?? [];
    list.push(handler);
    this.listeners.set(name, list);
  }

  emit(name: string, data: string) {
    const event = { data } as MessageEvent<string>;
    for (const handler of this.listeners.get(name) ?? []) {
      handler(event);
    }
  }

  close() {
    this.closed = true;
  }
}

afterEach(() => {
  FakeEventSource.lastInstance = null;
  vi.unstubAllGlobals();
});

describe("events API", () => {
  it("builds per-session URLs with optional after_seq", () => {
    expect(buildEventsUrl("s1")).toBe("/api/sessions/s1/events");
    expect(buildEventsUrl("s1", 0)).toBe(
      "/api/sessions/s1/events?after_seq=0",
    );
    expect(buildEventsUrl("s1", 42)).toBe(
      "/api/sessions/s1/events?after_seq=42",
    );
    expect(buildEventsUrl("a/b", 7)).toBe(
      "/api/sessions/a%2Fb/events?after_seq=7",
    );
  });

  it("opens the session-scoped stream, parses events, and closes on cleanup", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const onSessionEvent = vi.fn();
    const onStreamDelta = vi.fn();
    const onResync = vi.fn();
    const onParseError = vi.fn();

    const close = openEventStream({
      sessionId: "s1",
      afterSeq: 5,
      onSessionEvent,
      onStreamDelta,
      onResync,
      onParseError,
    });

    const source = FakeEventSource.lastInstance;
    expect(source?.url).toBe("/api/sessions/s1/events?after_seq=5");

    source?.emit(
      "session_event",
      JSON.stringify({
        seq: 6,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:00Z",
        event: { type: "session_deleted" },
      }),
    );
    expect(onSessionEvent).toHaveBeenCalledTimes(1);

    source?.emit(
      "session_event",
      JSON.stringify({
        seq: 7,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "context_compacted",
          summary: "earlier turns",
          compacted_messages: 4,
          tokens_before: 1200,
          tokens_after: 300,
        },
      }),
    );
    expect(onSessionEvent).toHaveBeenCalledTimes(2);
    expect(onSessionEvent).toHaveBeenLastCalledWith(
      expect.objectContaining({
        seq: 7,
        event: {
          type: "context_compacted",
          summary: "earlier turns",
          compacted_messages: 4,
          tokens_before: 1200,
          tokens_after: 300,
        },
      }),
    );

    source?.emit(
      "session_event",
      JSON.stringify({
        seq: 8,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: { type: "conversation_rewound", keep_messages: 2 },
      }),
    );
    expect(onSessionEvent).toHaveBeenCalledTimes(3);
    expect(onSessionEvent).toHaveBeenLastCalledWith(
      expect.objectContaining({
        seq: 8,
        event: { type: "conversation_rewound", keep_messages: 2 },
      }),
    );

    source?.emit(
      "stream_delta",
      JSON.stringify({
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "hi",
      }),
    );
    expect(onStreamDelta).toHaveBeenCalledTimes(1);

    source?.emit(
      "resync",
      JSON.stringify({ reason: "lagged", high_water_seq: 9 }),
    );
    expect(onResync).toHaveBeenCalledWith({
      reason: "lagged",
      high_water_seq: 9,
    });

    source?.emit("stream_delta", "{not-json");
    expect(onParseError).toHaveBeenCalledTimes(1);

    close();
    expect(source?.closed).toBe(true);
  });

  it("rejects unknown durable event types instead of advancing state", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const onSessionEvent = vi.fn();
    const onParseError = vi.fn();
    const close = openEventStream({
      sessionId: "s1",
      onSessionEvent,
      onParseError,
    });
    const source = FakeEventSource.lastInstance;
    source?.emit(
      "session_event",
      JSON.stringify({
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:00Z",
        event: { type: "future_unknown_event" },
      }),
    );
    expect(onSessionEvent).not.toHaveBeenCalled();
    expect(onParseError).toHaveBeenCalledTimes(1);
    close();
  });

  it("passes through session_created and session_updated workspace fields", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const onSessionEvent = vi.fn();
    const close = openEventStream({ sessionId: "s1", onSessionEvent });
    const source = FakeEventSource.lastInstance;

    const created = {
      seq: 1,
      session_id: "s1",
      timestamp: "2026-12-28T00:00:00Z",
      event: {
        type: "session_created",
        provider_id: "openai",
        model: "gpt-4o",
        preset_id: "standard",
        workspace_root: "/tmp/work",
        system_prompt_override: "Be terse.",
        title: "Hello",
      },
    };
    source?.emit("session_event", JSON.stringify(created));
    expect(onSessionEvent).toHaveBeenLastCalledWith(created);

    const updated = {
      seq: 2,
      session_id: "s1",
      timestamp: "2026-12-28T00:00:01Z",
      event: {
        type: "session_updated",
        title: null,
        status: "archived",
        provider_id: "openai",
        model: "gpt-4o",
        preset_id: "minimal",
        workspace_root: "/tmp/work-2",
      },
    };
    source?.emit("session_event", JSON.stringify(updated));
    expect(onSessionEvent).toHaveBeenLastCalledWith(updated);
    close();
  });

  it("accepts well-formed tool_call deltas and rejects malformed ones", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const onStreamDelta = vi.fn();
    const onParseError = vi.fn();
    const close = openEventStream({
      sessionId: "s1",
      onStreamDelta,
      onParseError,
    });
    const source = FakeEventSource.lastInstance;
    const base = {
      session_id: "s1",
      turn_id: "turn-1",
      stream_index: 2,
      step: 1,
    };

    // Text deltas keep their original shape; tool_call is optional there.
    source?.emit(
      "stream_delta",
      JSON.stringify({ ...base, kind: "text", delta: "hi" }),
    );
    expect(onStreamDelta).toHaveBeenCalledTimes(1);

    const toolCallDelta = {
      ...base,
      stream_index: 3,
      kind: "tool_call",
      delta: "",
      tool_call: {
        call_id: "call-1",
        name: "read",
        arguments: { path: "README.md" },
      },
    };
    source?.emit("stream_delta", JSON.stringify(toolCallDelta));
    expect(onStreamDelta).toHaveBeenCalledTimes(2);
    expect(onStreamDelta).toHaveBeenLastCalledWith(toolCallDelta);

    // Text/reasoning deltas may carry a well-formed tool_call as well.
    const reasoningWithToolCall = {
      ...base,
      stream_index: 4,
      kind: "reasoning",
      delta: "thinking",
      tool_call: {
        call_id: "call-2",
        name: "write",
        arguments: { path: "a.txt", content: "x" },
      },
    };
    source?.emit("stream_delta", JSON.stringify(reasoningWithToolCall));
    expect(onStreamDelta).toHaveBeenCalledTimes(3);

    // tool_call kind requires a tool_call object with string call_id/name.
    const malformed = [
      { ...base, kind: "tool_call", delta: "" },
      {
        ...base,
        kind: "tool_call",
        delta: "",
        tool_call: { name: "read", arguments: {} },
      },
      {
        ...base,
        kind: "tool_call",
        delta: "",
        tool_call: { call_id: 7, name: "read", arguments: {} },
      },
      {
        ...base,
        kind: "tool_call",
        delta: "",
        tool_call: "call-1",
      },
      // Non-tool_call kinds must not carry a malformed tool_call either.
      {
        ...base,
        kind: "text",
        delta: "hi",
        tool_call: { call_id: "call-1", name: 42 },
      },
      // Unknown kinds remain rejected.
      { ...base, kind: "tool_result", delta: "" },
    ];
    for (const payload of malformed) {
      source?.emit("stream_delta", JSON.stringify(payload));
    }
    expect(onStreamDelta).toHaveBeenCalledTimes(3);
    expect(onParseError).toHaveBeenCalledTimes(malformed.length);
    close();
  });

  it("distinguishes EventSource.CLOSED from transient reconnect errors", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const onError = vi.fn();
    const onClosed = vi.fn();
    const close = openEventStream({
      sessionId: "s1",
      onError,
      onClosed,
    });
    const source = FakeEventSource.lastInstance;
    expect(source).not.toBeNull();

    // Transient drop (readyState === CONNECTING) reports onError only.
    source!.readyState = FakeEventSource.CONNECTING;
    source!.onerror?.(new Event("error"));
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onClosed).not.toHaveBeenCalled();

    // Terminal closure (readyState === CLOSED) reports onClosed instead.
    source!.readyState = FakeEventSource.CLOSED;
    source!.onerror?.(new Event("error"));
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onClosed).toHaveBeenCalledTimes(1);
    close();
  });

  it("rejects durable events missing variant-specific required fields", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const onSessionEvent = vi.fn();
    const onParseError = vi.fn();
    const close = openEventStream({
      sessionId: "s1",
      onSessionEvent,
      onParseError,
    });
    const source = FakeEventSource.lastInstance;

    const malformedEvents = [
      { type: "turn_started", turn_id: "t1" }, // missing user_message
      { type: "message_added", turn_id: "t1", message: { role: "assistant" } }, // missing parts array
      { type: "turn_failed", turn_id: "t1" }, // missing error string
      { type: "conversation_rewound", keep_messages: "2" }, // non-number
      {
        type: "session_updated",
        title: null,
        status: "unknown",
        provider_id: "openai",
        model: "gpt-4o",
        preset_id: "standard",
        workspace_root: "/w",
      },
    ];

    for (let i = 0; i < malformedEvents.length; i += 1) {
      source?.emit(
        "session_event",
        JSON.stringify({
          seq: i + 1,
          session_id: "s1",
          timestamp: "2026-12-29T00:00:00Z",
          event: malformedEvents[i],
        }),
      );
    }

    expect(onSessionEvent).not.toHaveBeenCalled();
    expect(onParseError).toHaveBeenCalledTimes(malformedEvents.length);
    close();
  });
});

import { afterEach, describe, expect, it, vi } from "vitest";
import { buildEventsUrl, openEventStream } from "./events";

class FakeEventSource {
  static lastInstance: FakeEventSource | null = null;
  url: string;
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
});

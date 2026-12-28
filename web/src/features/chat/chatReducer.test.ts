import { describe, expect, it } from "vitest";
import { chatReducer, initialChatState } from "./chatReducer";

describe("chatReducer", () => {
  it("deduplicates durable events and isolates ephemeral deltas", () => {
    let state = chatReducer(initialChatState, {
      type: "durable_event",
      envelope: {
        seq: 1,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:00Z",
        event: {
          type: "session_created",
          provider_id: "openai",
          model: "gpt-4.1",
        },
      },
    });
    expect(state.lastDurableSeq).toBe(1);
    expect(state.sessions.s1?.summary.turn_status).toBe("idle");

    // Duplicate seq=1 ignored.
    const dup = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 1,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:00Z",
        event: {
          type: "session_created",
          provider_id: "openai",
          model: "gpt-4.1",
        },
      },
    });
    expect(dup).toBe(state);

    // Ephemeral deltas never advance lastDurableSeq or touch messages.
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "hel",
      },
    });
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 1,
        step: 1,
        kind: "text",
        delta: "lo",
      },
    });
    expect(state.lastDurableSeq).toBe(1);
    expect(state.sessions.s1?.messages).toHaveLength(0);
    expect(state.streams["turn-1"]?.text).toBe("hello");

    // Assistant message_added clears the temporary streaming bubble.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "message_added",
          turn_id: "turn-1",
          message: {
            role: "assistant",
            parts: [{ type: "text", text: "hello" }],
          },
        },
      },
    });
    expect(state.lastDurableSeq).toBe(2);
    expect(state.streams["turn-1"]).toBeUndefined();
    expect(state.sessions.s1?.messages).toHaveLength(1);
  });

  it("clears streams on cancel, delete, and resync", () => {
    let state = chatReducer(initialChatState, {
      type: "durable_event",
      envelope: {
        seq: 1,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:00Z",
        event: {
          type: "session_created",
          provider_id: "openai",
          model: "gpt-4.1",
        },
      },
    });
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 0,
        step: 1,
        kind: "reasoning",
        delta: "thinking",
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: { type: "turn_cancelled", turn_id: "turn-1" },
      },
    });
    expect(state.sessions.s1?.summary.turn_status).toBe("cancelled");
    expect(state.streams["turn-1"]).toBeUndefined();

    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-2",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "partial",
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: { type: "session_deleted" },
      },
    });
    expect(state.sessions.s1).toBeUndefined();
    expect(state.streams["turn-2"]).toBeUndefined();

    state = chatReducer(state, { type: "resync_reset", highWaterSeq: 10 });
    expect(state.lastDurableSeq).toBe(10);
  });
});

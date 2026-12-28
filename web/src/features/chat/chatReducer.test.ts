import { describe, expect, it } from "vitest";
import {
  chatReducer,
  EMPTY_SESSION_USAGE,
  initialChatState,
  shouldNotifyTurnFailure,
} from "./chatReducer";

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
          preset_id: "standard",
        },
      },
    });
    expect(state.lastDurableSeq).toBe(1);
    expect(state.sessions.s1?.summary.turn_status).toBe("idle");
    expect(state.sessions.s1?.summary.preset_id).toBe("standard");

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
          preset_id: "standard",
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
          preset_id: "standard",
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

  it("tracks last_context separately from cumulative total and deduplicates replay", () => {
    let state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: {
        summary: {
          id: "s1",
          status: "active",
          turn_status: "idle",
          provider_id: "openai",
          model: "model-a",
          preset_id: "standard",
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: {
          total: { prompt_tokens: 2000, completion_tokens: 300, total_tokens: 2300 },
          last_context: {
            turn_id: "turn-1",
            provider_id: "openai",
            model_id: "model-a",
            usage: { prompt_tokens: 2000, completion_tokens: 300, total_tokens: 2300 },
          },
        },
        last_seq: 3,
      },
    });
    expect(state.sessions.s1?.usage.last_context?.usage.total_tokens).toBe(2300);

    // Stream delta must NOT modify usage.
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-2",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "hello",
      },
    });
    expect(state.sessions.s1?.usage.total.total_tokens).toBe(2300);

    // Durable model_usage_recorded updates total (cumulative) and last_context (single call).
    const usageEnvelope = {
      seq: 4,
      session_id: "s1",
      timestamp: "2026-12-28T00:00:05Z",
      event: {
        type: "model_usage_recorded" as const,
        turn_id: "turn-2",
        provider_id: "openai",
        model_id: "model-a",
        prompt_tokens: 8000,
        completion_tokens: 400,
        total_tokens: 8400,
      },
    };
    state = chatReducer(state, {
      type: "durable_event",
      envelope: usageEnvelope,
    });
    expect(state.sessions.s1?.usage.total).toEqual({
      prompt_tokens: 10000,
      completion_tokens: 700,
      total_tokens: 10700,
    });
    expect(state.sessions.s1?.usage.last_context?.usage.total_tokens).toBe(8400);

    // Replaying the same seq must NOT double-count usage.
    const replayed = chatReducer(state, {
      type: "durable_event",
      envelope: usageEnvelope,
    });
    expect(replayed).toBe(state);
    expect(replayed.sessions.s1?.usage.total.total_tokens).toBe(10700);
  });

  it("enforces D4 live notification and session-isolation lifecycle rules", () => {
    // Load two sessions: s1 (snapshot at seq 5) and s2 (snapshot at seq 5).
    let state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: {
        summary: {
          id: "s1",
          status: "active",
          turn_status: "failed",
          provider_id: "openai",
          model: "model-a",
          preset_id: "standard",
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        last_seq: 5,
      },
    });
    state = chatReducer(state, {
      type: "session_loaded",
      record: {
        summary: {
          id: "s2",
          status: "active",
          turn_status: "running",
          provider_id: "openai",
          model: "model-a",
          preset_id: "standard",
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        last_seq: 5,
      },
    });

    // 1. Refresh replay of historical turn_failed (seq <= snapshot last_seq) -> NO toast.
    const oldFailed = {
      seq: 3,
      session_id: "s1",
      timestamp: "2026-12-28T00:00:01Z",
      event: {
        type: "turn_failed" as const,
        turn_id: "turn-1",
        error: "old failure",
      },
    };
    expect(shouldNotifyTurnFailure(oldFailed, "s1", state, 5)).toBeNull();
    // Applying it must not mutate s1's messages/state either.
    const afterOld = chatReducer(state, {
      type: "durable_event",
      envelope: oldFailed,
    });
    expect(afterOld.sessions.s1?.last_seq).toBe(5);

    // 2. Active session receives NEW live turn_failed (seq 6 > 5) -> toast!
    const liveActiveFailed = {
      seq: 6,
      session_id: "s2",
      timestamp: "2026-12-28T00:00:02Z",
      event: {
        type: "turn_failed" as const,
        turn_id: "turn-2",
        error: "upstream timeout",
      },
    };
    expect(shouldNotifyTurnFailure(liveActiveFailed, "s2", state, 5)).toBe(
      "Turn turn-2 failed: upstream timeout",
    );

    // 3. Background session failure while viewing s1 -> NO toast!
    expect(shouldNotifyTurnFailure(liveActiveFailed, "s1", state, 5)).toBeNull();

    // 4. Applying liveActiveFailed advances lastDurableSeq; duplicate seq 6 -> ignored & NO toast.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: liveActiveFailed,
    });
    expect(shouldNotifyTurnFailure(liveActiveFailed, "s2", state, 5)).toBeNull();

    // 5. After resync to highWaterSeq=20, historical failures <= 20 -> NO toast.
    state = chatReducer(state, { type: "resync_reset", highWaterSeq: 20 });
    const postResyncHistorical = {
      seq: 18,
      session_id: "s2",
      timestamp: "2026-12-28T00:00:03Z",
      event: {
        type: "turn_failed" as const,
        turn_id: "turn-3",
        error: "resynced historical error",
      },
    };
    expect(
      shouldNotifyTurnFailure(postResyncHistorical, "s2", state, 20),
    ).toBeNull();

    // 6. Late SSE event for old session s1 after user switched to s2 does not touch s2.
    const s2Before = state.sessions.s2;
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 21,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:04Z",
        event: {
          type: "message_added",
          turn_id: "turn-4",
          message: { role: "assistant", parts: [{ type: "text", text: "for s1" }] },
        },
      },
    });
    expect(state.sessions.s2).toBe(s2Before);
    expect(state.sessions.s1?.messages).toHaveLength(1);
  });

  it("records compaction without adding messages and keeps it across list reloads", () => {
    let state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: {
        summary: {
          id: "s1",
          status: "active",
          turn_status: "idle",
          provider_id: "openai",
          model: "model-a",
          preset_id: "minimal",
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [
          { role: "user", parts: [{ type: "text", text: "hi" }] },
          { role: "assistant", parts: [{ type: "text", text: "hello" }] },
        ],
        usage: EMPTY_SESSION_USAGE,
        last_seq: 2,
        compaction: null,
      },
    });
    expect(state.sessions.s1?.summary.preset_id).toBe("minimal");
    const messagesBefore = state.sessions.s1?.messages;

    // Immediate local apply after POST /compact succeeds.
    state = chatReducer(state, {
      type: "compaction_applied",
      sessionId: "s1",
      compaction: {
        summary: "interim",
        compacted_messages: 1,
        tokens_before: 100,
        tokens_after: 40,
      },
    });
    expect(state.sessions.s1?.compaction?.summary).toBe("interim");
    expect(state.sessions.s1?.messages).toBe(messagesBefore);
    expect(state.sessions.s1?.last_seq).toBe(2);

    const compactedEnvelope = {
      seq: 3,
      session_id: "s1",
      timestamp: "2026-12-28T00:00:02Z",
      event: {
        type: "context_compacted" as const,
        summary: "Earlier conversation summary",
        compacted_messages: 2,
        tokens_before: 1200,
        tokens_after: 300,
      },
    };
    state = chatReducer(state, {
      type: "durable_event",
      envelope: compactedEnvelope,
    });
    expect(state.sessions.s1?.compaction).toEqual({
      summary: "Earlier conversation summary",
      compacted_messages: 2,
      tokens_before: 1200,
      tokens_after: 300,
    });
    expect(state.sessions.s1?.messages).toBe(messagesBefore);
    expect(state.sessions.s1?.messages).toHaveLength(2);
    expect(state.sessions.s1?.last_seq).toBe(3);
    expect(state.lastDurableSeq).toBe(3);

    // Duplicate replay of the durable event is ignored.
    const replayed = chatReducer(state, {
      type: "durable_event",
      envelope: compactedEnvelope,
    });
    expect(replayed).toBe(state);

    // A session list reload keeps the loaded messages and compaction snapshot.
    const summary = state.sessions.s1?.summary;
    state = chatReducer(state, {
      type: "sessions_loaded",
      sessions: summary ? [summary] : [],
    });
    expect(state.sessions.s1?.summary.preset_id).toBe("minimal");
    expect(state.sessions.s1?.messages).toBe(messagesBefore);
    expect(state.sessions.s1?.compaction?.summary).toBe(
      "Earlier conversation summary",
    );
  });
});

import { describe, expect, it } from "vitest";
import type {
  DurableEventEnvelope,
  SessionEvent,
  SessionRecord,
  SessionSummary,
} from "../../api/types";
import {
  accumulateTokenUsage,
  chatReducer,
  EMPTY_SESSION_USAGE,
  hasDurableSeqGap,
  initialChatState,
  shouldNotifyTurnFailure,
  upsertToolCall,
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
          workspace_root: "/workspace",
        },
      },
    });
    expect(state.lastDurableSeqBySession.s1).toBe(1);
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
          workspace_root: "/workspace",
        },
      },
    });
    expect(dup).toBe(state);

    // Ephemeral deltas never advance durable seqs or touch messages.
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
    expect(state.lastDurableSeqBySession.s1).toBe(1);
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
    expect(state.lastDurableSeqBySession.s1).toBe(2);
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
          workspace_root: "/workspace",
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
    expect(state.stoppedRuns.s1).toMatchObject({
      turn_id: "turn-1",
      reasoning: "thinking",
    });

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
    expect(state.stoppedRuns.s1).toBeUndefined();

    state = chatReducer(state, {
      type: "resync_reset",
      sessionId: "s1",
      highWaterSeq: 10,
    });
    expect(state.lastDurableSeqBySession.s1).toBe(10);
  });

  it("keeps a cancelled partial reply until dismissed or a new turn starts", () => {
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
          workspace_root: "/workspace",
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
        kind: "text",
        delta: "half-written ",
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
        delta: "answer",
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
    expect(state.stoppedRuns.s1?.text).toBe("half-written answer");
    expect(state.streams["turn-1"]).toBeUndefined();

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: {
          type: "turn_started",
          turn_id: "turn-2",
          user_message: {
            role: "user",
            parts: [{ type: "text", text: "next" }],
          },
        },
      },
    });
    expect(state.stoppedRuns.s1).toBeUndefined();

    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-2",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "second partial",
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 4,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:03Z",
        event: { type: "turn_cancelled", turn_id: "turn-2" },
      },
    });
    expect(state.stoppedRuns.s1?.text).toBe("second partial");

    state = chatReducer(state, {
      type: "dismiss_stopped_run",
      sessionId: "s1",
    });
    expect(state.stoppedRuns.s1).toBeUndefined();
  });

  it("applies model changes and ignores late deltas for terminal turns", () => {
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
          workspace_root: "/workspace",
        },
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "model_changed",
          provider_id: "openai",
          model: "gpt-other",
        },
      },
    });
    expect(state.sessions.s1?.summary.model).toBe("gpt-other");

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: {
          type: "turn_started",
          turn_id: "turn-1",
          user_message: {
            role: "user",
            parts: [{ type: "text", text: "hello" }],
          },
        },
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 4,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:03Z",
        event: {
          type: "turn_completed",
          turn_id: "turn-1",
          outcome: "completed",
          final_text: "hi",
          steps_executed: 1,
          prompt_tokens: 3,
          completion_tokens: 2,
          total_tokens: 5,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
    });

    // A delta that was buffered during replay and arrives after the terminal
    // event must not recreate a ghost streaming bubble.
    const afterTerminal = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "late",
      },
    });
    expect(afterTerminal.streams["turn-1"]).toBeUndefined();
    expect(afterTerminal).toBe(state);
  });

  it("applies session metadata updates including workspace and prompt override", () => {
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
          workspace_root: "/workspace",
          system_prompt_override: "Original prompt",
          title: "Old title",
        },
      },
    });
    expect(state.sessions.s1?.summary.workspace_root).toBe("/workspace");
    expect(state.sessions.s1?.summary.system_prompt_override).toBe(
      "Original prompt",
    );
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "session_updated",
          title: "New title",
          status: "archived",
          provider_id: "openai",
          model: "gpt-other",
          preset_id: "minimal",
          workspace_root: "/workspace/next",
          system_prompt_override: "New prompt",
        },
      },
    });
    expect(state.sessions.s1?.summary.title).toBe("New title");
    expect(state.sessions.s1?.summary.status).toBe("archived");
    expect(state.sessions.s1?.summary.model).toBe("gpt-other");
    expect(state.sessions.s1?.summary.preset_id).toBe("minimal");
    expect(state.sessions.s1?.summary.workspace_root).toBe("/workspace/next");
    expect(state.sessions.s1?.summary.system_prompt_override).toBe(
      "New prompt",
    );

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: {
          type: "session_updated",
          title: null,
          status: "active",
          provider_id: "openai",
          model: "gpt-other",
          preset_id: "minimal",
          workspace_root: "/workspace/next",
        },
      },
    });
    expect(state.sessions.s1?.summary.title).toBeUndefined();
    expect(state.sessions.s1?.summary.status).toBe("active");
    expect(state.sessions.s1?.summary.workspace_root).toBe("/workspace/next");
    expect(state.sessions.s1?.summary.system_prompt_override).toBeUndefined();
  });

  it("preserves user image parts when a turn starts", () => {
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
          workspace_root: "/workspace",
        },
      },
    });
    const userMessage = {
      role: "user" as const,
      parts: [
        { type: "text" as const, text: "look" },
        {
          type: "image" as const,
          mime_type: "image/png",
          data_base64: "QUJD",
          name: "shot.png",
        },
      ],
    };
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "turn_started",
          turn_id: "turn-1",
          user_message: userMessage,
        },
      },
    });
    expect(state.sessions.s1?.messages).toEqual([
      { ...userMessage, turn_id: "turn-1" },
    ]);
    expect(state.sessions.s1?.summary.turn_status).toBe("running");
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");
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
          workspace_root: "/workspace",
          workspace_managed: false,
          extra_roots: [],
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: {
          total: {
            prompt_tokens: 2000,
            completion_tokens: 300,
            total_tokens: 2300,
            cached_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
          },
          last_context: {
            turn_id: "turn-1",
            provider_id: "openai",
            model_id: "model-a",
            usage: {
              prompt_tokens: 2000,
              completion_tokens: 300,
              total_tokens: 2300,
              cached_tokens: 0,
              cache_creation_tokens: 0,
              reasoning_tokens: 0,
            },
          },
        },
        compaction: null,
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
        cached_tokens: 0,
        cache_creation_tokens: 0,
        reasoning_tokens: 0,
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
      cached_tokens: 0,
      cache_creation_tokens: 0,
      reasoning_tokens: 0,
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
          workspace_root: "/workspace",
          workspace_managed: false,
          extra_roots: [],
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        compaction: null,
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
          workspace_root: "/workspace",
          workspace_managed: false,
          extra_roots: [],
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        compaction: null,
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
    expect(shouldNotifyTurnFailure(oldFailed, "s1", state)).toBeNull();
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
    expect(shouldNotifyTurnFailure(liveActiveFailed, "s2", state)).toBe(
      "Turn turn-2 failed: upstream timeout",
    );

    // 3. Background session failure while viewing s1 -> NO toast!
    expect(shouldNotifyTurnFailure(liveActiveFailed, "s1", state)).toBeNull();

    // 4. Applying liveActiveFailed advances s2's durable seq; duplicate seq 6 -> ignored & NO toast.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: liveActiveFailed,
    });
    expect(shouldNotifyTurnFailure(liveActiveFailed, "s2", state)).toBeNull();

    // 5. After resyncing s2 to highWaterSeq=20, historical failures <= 20 -> NO toast.
    state = chatReducer(state, {
      type: "resync_reset",
      sessionId: "s2",
      highWaterSeq: 20,
    });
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
    expect(shouldNotifyTurnFailure(postResyncHistorical, "s2", state)).toBeNull();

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
          workspace_root: "/workspace",
          workspace_managed: false,
          extra_roots: [],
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
    expect(state.lastDurableSeqBySession.s1).toBe(3);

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

  it("keeps durable seq dedupe and resync floors per session", () => {
    let state = chatReducer(initialChatState, {
      type: "durable_event",
      envelope: {
        seq: 1,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:00Z",
        event: {
          type: "session_created",
          provider_id: "openai",
          model: "model-a",
          preset_id: "standard",
          workspace_root: "/workspace",
        },
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "turn_started",
          turn_id: "turn-s1",
          user_message: {
            role: "user",
            parts: [{ type: "text", text: "hi" }],
          },
        },
      },
    });
    expect(state.lastDurableSeqBySession.s1).toBe(2);

    // s2's session-local sequence starts at 1 even though s1 already reached 2.
    const s2Created: DurableEventEnvelope = {
      seq: 1,
      session_id: "s2",
      timestamp: "2026-12-28T00:00:02Z",
      event: {
        type: "session_created",
        provider_id: "openai",
        model: "model-a",
        preset_id: "standard",
        workspace_root: "/workspace",
      },
    };
    state = chatReducer(state, {
      type: "durable_event",
      envelope: s2Created,
    });
    expect(state.sessions.s2?.last_seq).toBe(1);
    expect(state.lastDurableSeqBySession).toEqual({ s1: 2, s2: 1 });

    // Duplicate seq within a session is ignored without touching other sessions.
    expect(
      chatReducer(state, { type: "durable_event", envelope: s2Created }),
    ).toBe(state);

    // A failure at s2 seq 2 is live for active s2 despite s1 covering seq 2.
    const s2Failed: DurableEventEnvelope = {
      seq: 2,
      session_id: "s2",
      timestamp: "2026-12-28T00:00:03Z",
      event: { type: "turn_failed", turn_id: "turn-s2", error: "boom" },
    };
    expect(shouldNotifyTurnFailure(s2Failed, "s2", state)).toBe(
      "Turn turn-s2 failed: boom",
    );
    state = chatReducer(state, { type: "durable_event", envelope: s2Failed });
    expect(state.sessions.s2?.summary.turn_status).toBe("failed");
    expect(state.lastDurableSeqBySession).toEqual({ s1: 2, s2: 2 });
    expect(shouldNotifyTurnFailure(s2Failed, "s2", state)).toBeNull();

    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-s1",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "s1 stream",
      },
    });
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s2",
        turn_id: "turn-s2",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "s2 stream",
      },
    });

    // Resyncing s2 clears only s2 streams and raises only s2's replay floor.
    state = chatReducer(state, {
      type: "resync_reset",
      sessionId: "s2",
      highWaterSeq: 10,
    });
    expect(state.streams["turn-s2"]).toBeUndefined();
    expect(state.streams["turn-s1"]?.text).toBe("s1 stream");
    expect(state.lastDurableSeqBySession).toEqual({ s1: 2, s2: 10 });

    const s2Historical: DurableEventEnvelope = {
      seq: 9,
      session_id: "s2",
      timestamp: "2026-12-28T00:00:04Z",
      event: {
        type: "message_added",
        turn_id: "turn-s2",
        message: {
          role: "assistant",
          parts: [{ type: "text", text: "stale" }],
        },
      },
    };
    expect(
      chatReducer(state, { type: "durable_event", envelope: s2Historical }),
    ).toBe(state);

    const s2Live: DurableEventEnvelope = {
      seq: 11,
      session_id: "s2",
      timestamp: "2026-12-28T00:00:05Z",
      event: {
        type: "message_added",
        turn_id: "turn-s2",
        message: {
          role: "assistant",
          parts: [{ type: "text", text: "fresh" }],
        },
      },
    };
    state = chatReducer(state, { type: "durable_event", envelope: s2Live });
    expect(state.sessions.s2?.last_seq).toBe(11);
    expect(state.lastDurableSeqBySession).toEqual({ s1: 2, s2: 11 });

    // Resyncing s1 does not disturb s2's independent cursor.
    state = chatReducer(state, {
      type: "resync_reset",
      sessionId: "s1",
      highWaterSeq: 3,
    });
    expect(state.lastDurableSeqBySession).toEqual({ s1: 3, s2: 11 });
  });

  it("ignores a stale session snapshot that arrives after live events", () => {
    const snapshotAtSeq3 = {
      summary: {
        id: "s1",
        status: "active" as const,
        turn_status: "running" as const,
        provider_id: "openai",
        model: "model-a",
        preset_id: "standard",
        workspace_root: "/workspace",
        workspace_managed: false,
        extra_roots: [],
        created_at: "2026-12-28T00:00:00Z",
        updated_at: "2026-12-28T00:00:00Z",
      },
      messages: [
        { role: "user" as const, parts: [{ type: "text" as const, text: "hi" }] },
      ],
      usage: EMPTY_SESSION_USAGE,
      compaction: null,
      last_seq: 3,
    };
    let state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: snapshotAtSeq3,
    });
    expect(state.lastDurableSeqBySession.s1).toBe(3);

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 4,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:04Z",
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
    expect(state.sessions.s1?.last_seq).toBe(4);
    expect(state.sessions.s1?.messages).toHaveLength(2);
    expect(state.lastDurableSeqBySession.s1).toBe(4);

    // A slow refresh response with last_seq 3 must not roll back seq 4.
    const afterStaleSnapshot = chatReducer(state, {
      type: "session_loaded",
      record: snapshotAtSeq3,
    });
    expect(afterStaleSnapshot).toBe(state);
    expect(afterStaleSnapshot.sessions.s1?.messages).toHaveLength(2);
  });

  it("applies session metadata updates without dropping loaded messages", () => {
    const state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: {
        summary: {
          id: "s1",
          title: "Original",
          status: "active",
          turn_status: "completed",
          provider_id: "openai",
          model: "model-a",
          preset_id: "standard",
          workspace_root: "/workspace",
          workspace_managed: false,
          extra_roots: [],
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [
          { role: "user", parts: [{ type: "text", text: "hello" }] },
          {
            role: "assistant",
            parts: [{ type: "text", text: "hi" }],
          },
        ],
        usage: EMPTY_SESSION_USAGE,
        compaction: null,
        last_seq: 2,
      },
    });

    const updated = chatReducer(state, {
      type: "session_summary_updated",
      summary: {
        id: "s1",
        title: "Renamed",
        status: "archived",
        turn_status: "completed",
        provider_id: "openai",
        model: "model-a",
        preset_id: "standard",
        workspace_root: "/workspace",
        workspace_managed: false,
        extra_roots: [],
        created_at: "2026-12-28T00:00:00Z",
        updated_at: "2026-12-28T00:01:00Z",
      },
    });

    expect(updated.sessions.s1?.summary.title).toBe("Renamed");
    expect(updated.sessions.s1?.summary.status).toBe("archived");
    expect(updated.sessions.s1?.messages).toHaveLength(2);
    expect(updated.sessionOrder).toEqual(["s1"]);
    expect(updated.lastDurableSeqBySession.s1).toBe(2);
    expect(updated).not.toBe(state);
  });

  it("upserts live tool-call deltas without polluting text or reasoning", () => {
    let state = chatReducer(initialChatState, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "Checking ",
      },
    });
    expect(state.streams["turn-1"]?.tool_calls).toEqual([]);
    expect(state.streams["turn-1"]?.text).toBe("Checking ");

    const toolDelta = (
      streamIndex: number,
      callId: string,
      name: string,
      args: unknown,
    ) => ({
      type: "stream_delta" as const,
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: streamIndex,
        step: 1,
        kind: "tool_call" as const,
        delta: "",
        tool_call: { call_id: callId, name, arguments: args },
      },
    });

    state = chatReducer(state, toolDelta(1, "call-1", "read", { path: "a.ts" }));
    state = chatReducer(state, toolDelta(2, "call-2", "write", { path: "b.ts" }));
    // A repeated call_id replaces the existing entry in place, preserving order.
    state = chatReducer(
      state,
      toolDelta(3, "call-1", "read", { path: "a.ts", offset: 10 }),
    );
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 4,
        step: 1,
        kind: "reasoning",
        delta: "thinking",
      },
    });
    state = chatReducer(state, toolDelta(5, "call-3", "edit", { path: "c.ts" }));

    const stream = state.streams["turn-1"];
    expect(stream?.tool_calls).toEqual([
      {
        call_id: "call-1",
        name: "read",
        arguments: { path: "a.ts", offset: 10 },
      },
      { call_id: "call-2", name: "write", arguments: { path: "b.ts" } },
      { call_id: "call-3", name: "edit", arguments: { path: "c.ts" } },
    ]);
    expect(stream?.text).toBe("Checking ");
    expect(stream?.reasoning).toBe("thinking");
    expect(stream?.last_stream_index).toBe(5);

    // A stale stream index that replays an older tool-call payload is ignored.
    const stale = chatReducer(
      state,
      toolDelta(3, "call-1", "read", { path: "stale.ts" }),
    );
    expect(stale).toBe(state);
  });

  it("accumulates usage details into total and normalizes last_context", () => {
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
          workspace_root: "/workspace",
          workspace_managed: false,
          extra_roots: [],
          created_at: "2026-12-28T00:00:00Z",
          updated_at: "2026-12-28T00:00:00Z",
        },
        messages: [],
        usage: {
          total: {
            prompt_tokens: 1000,
            completion_tokens: 100,
            total_tokens: 1100,
            cached_tokens: 400,
            cache_creation_tokens: 50,
            reasoning_tokens: 20,
          },
          last_context: null,
        },
        compaction: null,
        last_seq: 1,
      },
    });

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "model_usage_recorded",
          turn_id: "turn-1",
          provider_id: "openai",
          model_id: "model-a",
          prompt_tokens: 8000,
          completion_tokens: 400,
          total_tokens: 8400,
          cached_tokens: 7000,
          cache_creation_tokens: 300,
          reasoning_tokens: 120,
        },
      },
    });
    expect(state.sessions.s1?.usage.total).toEqual({
      prompt_tokens: 9000,
      completion_tokens: 500,
      total_tokens: 9500,
      cached_tokens: 7400,
      cache_creation_tokens: 350,
      reasoning_tokens: 140,
    });
    expect(state.sessions.s1?.usage.last_context?.usage).toEqual({
      prompt_tokens: 8000,
      completion_tokens: 400,
      total_tokens: 8400,
      cached_tokens: 7000,
      cache_creation_tokens: 300,
      reasoning_tokens: 120,
    });

    // A legacy event without detail counters keeps accumulated details intact
    // and reports the single-call details honestly as zero.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: {
          type: "model_usage_recorded",
          turn_id: "turn-2",
          provider_id: "openai",
          model_id: "model-a",
          prompt_tokens: 100,
          completion_tokens: 10,
          total_tokens: 110,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
    });
    expect(state.sessions.s1?.usage.total).toEqual({
      prompt_tokens: 9100,
      completion_tokens: 510,
      total_tokens: 9610,
      cached_tokens: 7400,
      cache_creation_tokens: 350,
      reasoning_tokens: 140,
    });
    expect(state.sessions.s1?.usage.last_context?.usage).toEqual({
      prompt_tokens: 100,
      completion_tokens: 10,
      total_tokens: 110,
      cached_tokens: 0,
      cache_creation_tokens: 0,
      reasoning_tokens: 0,
    });
  });

  it("tracks active turn ids and backfills turn ids on durable messages", () => {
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
          workspace_root: "/workspace",
        },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBeNull();

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "turn_started",
          turn_id: "turn-1",
          user_message: {
            role: "user",
            parts: [{ type: "text", text: "hello" }],
          },
        },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");
    expect(state.sessions.s1?.messages[0]).toMatchObject({
      role: "user",
      turn_id: "turn-1",
    });

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: {
          type: "message_added",
          turn_id: "turn-1",
          message: {
            role: "assistant",
            parts: [{ type: "text", text: "hi" }],
          },
        },
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 4,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:03Z",
        event: {
          type: "message_added",
          turn_id: "turn-1",
          message: {
            role: "tool",
            parts: [
              {
                type: "tool_result",
                call_id: "c1",
                name: "read",
                content: "x",
                is_error: false,
              },
            ],
          },
        },
      },
    });
    expect(state.sessions.s1?.messages[1]).toMatchObject({
      role: "assistant",
      turn_id: "turn-1",
    });
    expect(state.sessions.s1?.messages[2]).toMatchObject({
      role: "tool",
      turn_id: "turn-1",
    });

    // An explicit turn_id already present on the message is preserved.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 5,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:04Z",
        event: {
          type: "message_added",
          turn_id: "turn-1",
          message: {
            role: "assistant",
            parts: [{ type: "text", text: "second step" }],
            turn_id: "turn-1",
          },
        },
      },
    });
    expect(state.sessions.s1?.messages[3]?.turn_id).toBe("turn-1");

    // A terminal event for a different turn must not clear the active turn.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 6,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:05Z",
        event: { type: "turn_cancelled", turn_id: "turn-other" },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 7,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:06Z",
        event: {
          type: "turn_completed",
          turn_id: "turn-1",
          outcome: "completed",
          final_text: "hi",
          steps_executed: 2,
          prompt_tokens: 3,
          completion_tokens: 2,
          total_tokens: 5,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBeNull();
    expect(state.sessions.s1?.summary.turn_status).toBe("completed");
  });

  it("clears active_turn_id when the matching turn reaches any terminal event", () => {
    const terminals: SessionEvent[] = [
      {
        type: "turn_completed",
        turn_id: "turn-1",
        outcome: "completed",
        final_text: "done",
        steps_executed: 1,
        prompt_tokens: 1,
        completion_tokens: 1,
        total_tokens: 2,
        cached_tokens: 0,
        cache_creation_tokens: 0,
        reasoning_tokens: 0,
      },
      { type: "turn_cancelled", turn_id: "turn-1" },
      { type: "turn_failed", turn_id: "turn-1", error: "boom" },
    ];

    for (const terminal of terminals) {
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
            workspace_root: "/workspace",
          },
        },
      });
      state = chatReducer(state, {
        type: "durable_event",
        envelope: {
          seq: 2,
          session_id: "s1",
          timestamp: "2026-12-28T00:00:01Z",
          event: {
            type: "turn_started",
            turn_id: "turn-1",
            user_message: {
              role: "user",
              parts: [{ type: "text", text: "hi" }],
            },
          },
        },
      });
      expect(state.sessions.s1?.active_turn_id).toBe("turn-1");
      state = chatReducer(state, {
        type: "durable_event",
        envelope: {
          seq: 3,
          session_id: "s1",
          timestamp: "2026-12-28T00:00:02Z",
          event: terminal,
        },
      });
      expect(state.sessions.s1?.active_turn_id).toBeNull();
    }
  });

  it("applies conversation_rewound without disturbing other sessions", () => {
    const summaryFor = (
      id: string,
      turn_status: SessionSummary["turn_status"] = "completed",
    ): SessionSummary => ({
      id,
      status: "active",
      turn_status,
      provider_id: "openai",
      model: "model-a",
      preset_id: "standard",
      workspace_root: "/workspace",
      workspace_managed: false,
      extra_roots: [],
      created_at: "2026-12-28T00:00:00Z",
      updated_at: "2026-12-28T00:00:00Z",
    });
    const s1Record: SessionRecord = {
      summary: summaryFor("s1"),
      messages: [
        { role: "user", parts: [{ type: "text", text: "m0" }] },
        { role: "assistant", parts: [{ type: "text", text: "m1" }] },
        { role: "user", parts: [{ type: "text", text: "m2" }] },
        { role: "assistant", parts: [{ type: "text", text: "m3" }] },
      ],
      usage: EMPTY_SESSION_USAGE,
      last_seq: 5,
      compaction: {
        summary: "old",
        compacted_messages: 2,
        tokens_before: 100,
        tokens_after: 40,
      },
      active_turn_id: "turn-stale",
    };
    const s2Record: SessionRecord = {
      summary: summaryFor("s2"),
      messages: [{ role: "user", parts: [{ type: "text", text: "other" }] }],
      usage: EMPTY_SESSION_USAGE,
      last_seq: 1,
      compaction: null,
      active_turn_id: null,
    };

    let state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: s1Record,
    });
    state = chatReducer(state, {
      type: "session_loaded",
      record: s2Record,
    });
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-legacy",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "partial",
      },
    });
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s1",
        turn_id: "turn-live",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "live",
      },
    });
    state = chatReducer(state, {
      type: "stream_delta",
      delta: {
        session_id: "s2",
        turn_id: "turn-s2",
        stream_index: 0,
        step: 1,
        kind: "text",
        delta: "other",
      },
    });

    // Legacy cancellation fallback plus a mismatched terminal keep the active
    // turn id intact.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 6,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: { type: "turn_cancelled", turn_id: "turn-legacy" },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-stale");
    expect(state.stoppedRuns.s1?.turn_id).toBe("turn-legacy");
    expect(state.streams["turn-live"]).toBeDefined();

    // Rewind to 2 messages: compaction still applies (2 <= 2) and survives.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 7,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: { type: "conversation_rewound", keep_messages: 2 },
      },
    });
    expect(state.sessions.s1?.messages).toHaveLength(2);
    expect(state.sessions.s1?.compaction?.summary).toBe("old");
    expect(state.sessions.s1?.active_turn_id).toBeNull();
    expect(state.stoppedRuns.s1).toBeUndefined();
    expect(state.streams["turn-live"]).toBeUndefined();
    // Other sessions keep their messages, streams, and active turn state.
    expect(state.sessions.s2?.messages).toHaveLength(1);
    expect(state.streams["turn-s2"]).toBeDefined();

    // Rewind to 1 message: the compaction covered messages that are gone.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 8,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:03Z",
        event: { type: "conversation_rewound", keep_messages: 1 },
      },
    });
    expect(state.sessions.s1?.messages).toHaveLength(1);
    expect(state.sessions.s1?.compaction).toBeNull();
    expect(state.lastDurableSeqBySession.s1).toBe(8);
  });

  it("keeps active_turn_id across snapshots, list reloads, and metadata updates", () => {
    const runningSummary: SessionSummary = {
      id: "s1",
      title: "Title",
      status: "active",
      turn_status: "running",
      provider_id: "openai",
      model: "model-a",
      preset_id: "standard",
      workspace_root: "/workspace",
      workspace_managed: false,
      extra_roots: [],
      created_at: "2026-12-28T00:00:00Z",
      updated_at: "2026-12-28T00:00:00Z",
    };
    let state = chatReducer(initialChatState, {
      type: "session_loaded",
      record: {
        summary: runningSummary,
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        last_seq: 5,
        compaction: null,
        active_turn_id: "turn-1",
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    state = chatReducer(state, {
      type: "sessions_loaded",
      sessions: [runningSummary],
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    state = chatReducer(state, {
      type: "session_summary_updated",
      summary: { ...runningSummary, title: "Renamed" },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 6,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:06Z",
        event: {
          type: "model_changed",
          provider_id: "openai",
          model: "model-b",
        },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 7,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:07Z",
        event: {
          type: "session_updated",
          title: "Updated",
          status: "active",
          provider_id: "openai",
          model: "model-b",
          preset_id: "standard",
          workspace_root: "/workspace",
        },
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    // A legacy snapshot without the field keeps the live value while it still
    // reports a running turn...
    state = chatReducer(state, {
      type: "session_loaded",
      record: {
        summary: runningSummary,
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        last_seq: 8,
        compaction: null,
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBe("turn-1");

    // ...but an explicit null from a terminal snapshot clears it.
    state = chatReducer(state, {
      type: "session_loaded",
      record: {
        summary: { ...runningSummary, turn_status: "completed" },
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        last_seq: 9,
        compaction: null,
        active_turn_id: null,
      },
    });
    expect(state.sessions.s1?.active_turn_id).toBeNull();

    // Fresh legacy snapshots and list-discovered sessions default to null.
    const legacyFresh = chatReducer(initialChatState, {
      type: "session_loaded",
      record: {
        summary: { ...runningSummary, turn_status: "completed" },
        messages: [],
        usage: EMPTY_SESSION_USAGE,
        compaction: null,
        last_seq: 1,
      },
    });
    expect(legacyFresh.sessions.s1?.active_turn_id).toBeNull();
    const listFresh = chatReducer(initialChatState, {
      type: "sessions_loaded",
      sessions: [runningSummary],
    });
    expect(listFresh.sessions.s1?.active_turn_id).toBeNull();
  });

  it("shows cancelled partial output from the durable message without a stopped-run fallback", () => {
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
          workspace_root: "/workspace",
        },
      },
    });
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:01Z",
        event: {
          type: "turn_started",
          turn_id: "turn-1",
          user_message: {
            role: "user",
            parts: [{ type: "text", text: "hello" }],
          },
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
        kind: "text",
        delta: "half answer",
      },
    });

    // Backend persists the partial assistant output before TurnCancelled.
    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:02Z",
        event: {
          type: "message_added",
          turn_id: "turn-1",
          message: {
            role: "assistant",
            parts: [{ type: "text", text: "half answer" }],
            turn_id: "turn-1",
          },
        },
      },
    });
    expect(state.streams["turn-1"]).toBeUndefined();

    state = chatReducer(state, {
      type: "durable_event",
      envelope: {
        seq: 4,
        session_id: "s1",
        timestamp: "2026-12-28T00:00:03Z",
        event: { type: "turn_cancelled", turn_id: "turn-1" },
      },
    });
    expect(state.stoppedRuns.s1).toBeUndefined();
    expect(state.sessions.s1?.active_turn_id).toBeNull();
    expect(state.sessions.s1?.summary.turn_status).toBe("cancelled");
    expect(state.sessions.s1?.messages).toHaveLength(2);
    expect(state.sessions.s1?.messages[1]).toMatchObject({
      role: "assistant",
      turn_id: "turn-1",
    });
  });
});

describe("token usage helpers", () => {
  it("accumulates all token usage counters", () => {
    expect(
      accumulateTokenUsage(
        {
          prompt_tokens: 10,
          completion_tokens: 2,
          total_tokens: 12,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
        {
          prompt_tokens: 5,
          completion_tokens: 1,
          total_tokens: 6,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      ),
    ).toEqual({
      prompt_tokens: 15,
      completion_tokens: 3,
      total_tokens: 18,
      cached_tokens: 0,
      cache_creation_tokens: 0,
      reasoning_tokens: 0,
    });

    expect(
      accumulateTokenUsage(
        {
          prompt_tokens: 10,
          completion_tokens: 2,
          total_tokens: 12,
          cached_tokens: 4,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
        {
          prompt_tokens: 5,
          completion_tokens: 1,
          total_tokens: 6,
          cached_tokens: 0,
          cache_creation_tokens: 3,
          reasoning_tokens: 1,
        },
      ),
    ).toEqual({
      prompt_tokens: 15,
      completion_tokens: 3,
      total_tokens: 18,
      cached_tokens: 4,
      cache_creation_tokens: 3,
      reasoning_tokens: 1,
    });
  });

  it("replaces matching live tool calls in place and appends new ones", () => {
    const first = { call_id: "c1", name: "read", arguments: { path: "a" } };
    const second = { call_id: "c2", name: "read", arguments: { path: "b" } };
    const updatedFirst = {
      call_id: "c1",
      name: "read",
      arguments: { path: "a", offset: 5 },
    };
    const appended = upsertToolCall([first], second);
    expect(appended).toEqual([first, second]);
    expect(upsertToolCall(appended, updatedFirst)).toEqual([
      updatedFirst,
      second,
    ]);
  });
});

describe("stream_delta_batch", () => {
  it("coalesces multiple stream deltas identically to sequential dispatches while keeping session references stable", () => {
    const base = chatReducer(initialChatState, {
      type: "durable_event",
      envelope: {
        seq: 1,
        session_id: "s1",
        timestamp: "2026-12-29T00:00:00Z",
        event: {
          type: "session_created",
          provider_id: "openai",
          model: "gpt-4o",
          preset_id: "standard",
          workspace_root: "/workspace",
        },
      },
    });

    const deltas = [
      {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 0,
        step: 1,
        kind: "reasoning" as const,
        delta: "think ",
      },
      {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 1,
        step: 1,
        kind: "text" as const,
        delta: "Hello",
      },
      // Duplicate stream_index should be ignored inside the batch.
      {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 1,
        step: 1,
        kind: "text" as const,
        delta: "DUPLICATE",
      },
      {
        session_id: "s1",
        turn_id: "turn-1",
        stream_index: 2,
        step: 1,
        kind: "text" as const,
        delta: " world",
      },
    ];

    const batched = chatReducer(base, {
      type: "stream_delta_batch",
      deltas,
    });
    const sequential = deltas.reduce(
      (acc, delta) => chatReducer(acc, { type: "stream_delta", delta }),
      base,
    );

    expect(batched).toEqual(sequential);
    expect(batched.streams["turn-1"]?.reasoning).toBe("think ");
    expect(batched.streams["turn-1"]?.text).toBe("Hello world");
    expect(batched.streams["turn-1"]?.last_stream_index).toBe(2);
    // Session map and order references remain unchanged so SessionListContext
    // and orderedSessions memoization stay completely stable during streaming.
    expect(batched.sessions).toBe(base.sessions);
    expect(batched.sessionOrder).toBe(base.sessionOrder);
  });

  it("detects durable sequence gaps without flagging initial, contiguous, or duplicate events", () => {
    const firstEnvelope: DurableEventEnvelope = {
      seq: 1,
      session_id: "s1",
      timestamp: "2026-12-29T00:00:00Z",
      event: {
        type: "session_created",
        provider_id: "openai",
        model: "gpt-4o",
        preset_id: "standard",
        workspace_root: "/workspace",
      },
    };
    expect(hasDurableSeqGap(initialChatState, firstEnvelope)).toBe(false);

    const afterSeq1 = chatReducer(initialChatState, {
      type: "durable_event",
      envelope: firstEnvelope,
    });
    const contiguous: DurableEventEnvelope = {
      seq: 2,
      session_id: "s1",
      timestamp: "2026-12-29T00:00:01Z",
      event: { type: "turn_cancelled", turn_id: "t1" },
    };
    const duplicate: DurableEventEnvelope = {
      seq: 1,
      session_id: "s1",
      timestamp: "2026-12-29T00:00:01Z",
      event: { type: "turn_cancelled", turn_id: "t1" },
    };
    const gapped: DurableEventEnvelope = {
      seq: 4,
      session_id: "s1",
      timestamp: "2026-12-29T00:00:02Z",
      event: { type: "turn_cancelled", turn_id: "t1" },
    };

    expect(hasDurableSeqGap(afterSeq1, contiguous)).toBe(false);
    expect(hasDurableSeqGap(afterSeq1, duplicate)).toBe(false);
    expect(hasDurableSeqGap(afterSeq1, gapped)).toBe(true);
  });

  it("accumulates subagent_usage_recorded into total without overwriting last_context", () => {
    const withSession = chatReducer(initialChatState, {
      type: "durable_event",
      envelope: {
        seq: 1,
        session_id: "s1",
        timestamp: "2027-01-01T00:00:00Z",
        event: {
          type: "session_created",
          provider_id: "p1",
          model: "m1",
          preset_id: "standard",
          workspace_root: "/workspace",
        },
      },
    });
    const withParentUsage = chatReducer(withSession, {
      type: "durable_event",
      envelope: {
        seq: 2,
        session_id: "s1",
        timestamp: "2027-01-01T00:00:01Z",
        event: {
          type: "model_usage_recorded",
          turn_id: "t1",
          provider_id: "p1",
          model_id: "m1",
          prompt_tokens: 100,
          completion_tokens: 20,
          total_tokens: 120,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
    });
    const withSubagentUsage = chatReducer(withParentUsage, {
      type: "durable_event",
      envelope: {
        seq: 3,
        session_id: "s1",
        timestamp: "2027-01-01T00:00:02Z",
        event: {
          type: "subagent_usage_recorded",
          turn_id: "t1",
          prompt_tokens: 300,
          completion_tokens: 50,
          total_tokens: 350,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
    });

    const usage = withSubagentUsage.sessions.s1?.usage;
    expect(usage?.total.total_tokens).toBe(470);
    expect(usage?.total.prompt_tokens).toBe(400);
    expect(usage?.total.completion_tokens).toBe(70);
    expect(usage?.last_context?.usage.total_tokens).toBe(120);
  });
});

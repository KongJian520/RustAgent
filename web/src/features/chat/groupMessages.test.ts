import { describe, expect, it } from "vitest";
import {
  groupMessages,
  isAssistantGroupInRunningTurn,
  shouldHideAssistantActions,
} from "./groupMessages";

describe("groupMessages", () => {
  it("merges multi-step assistant and tool messages into a single assistant turn", () => {
    const groups = groupMessages([
      {
        role: "user",
        parts: [{ type: "text", text: "what time is it?" }],
      },
      {
        role: "assistant",
        parts: [
          { type: "reasoning", text: "Let me call current_time." },
          {
            type: "tool_call",
            call_id: "c1",
            name: "current_time",
            arguments: {},
          },
        ],
        usage: {
          prompt_tokens: 351,
          completion_tokens: 39,
          total_tokens: 390,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
      {
        role: "tool",
        parts: [
          {
            type: "tool_result",
            call_id: "c1",
            name: "current_time",
            content: "2026-12-28T03:07:26Z",
            is_error: false,
          },
        ],
      },
      {
        role: "assistant",
        parts: [{ type: "text", text: "It is 03:07:26 UTC." }],
        usage: {
          prompt_tokens: 399,
          completion_tokens: 27,
          total_tokens: 426,
          cached_tokens: 0,
          cache_creation_tokens: 0,
          reasoning_tokens: 0,
        },
      },
    ]);

    expect(groups).toHaveLength(2);
    expect(groups[0]?.kind).toBe("user");
    const turn = groups[1];
    expect(turn?.kind).toBe("assistant_turn");
    if (turn?.kind === "assistant_turn") {
      expect(turn.stepCount).toBe(2);
      expect(turn.lastUsage?.total_tokens).toBe(426);
      expect(turn.totalTokens).toBe(816);
      expect(turn.items).toEqual([
        { kind: "reasoning", text: "Let me call current_time." },
        {
          kind: "tool",
          call_id: "c1",
          name: "current_time",
          arguments: {},
          result: { content: "2026-12-28T03:07:26Z", is_error: false },
        },
        { kind: "text", text: "It is 03:07:26 UTC." },
      ]);
    }
  });

  it("keeps text and reasoning intact when image parts are present", () => {
    const image = {
      type: "image" as const,
      mime_type: "image/png",
      data_base64: "QUJD",
      name: "shot.png",
    };
    const groups = groupMessages([
      {
        role: "user",
        parts: [{ type: "text", text: "what is this?" }, image],
      },
      {
        role: "assistant",
        parts: [
          { type: "reasoning", text: "Let me look." },
          { ...image, name: undefined },
          { type: "text", text: "It is a screenshot." },
        ],
      },
    ]);

    expect(groups).toHaveLength(2);
    expect(groups[0]?.kind).toBe("user");
    if (groups[0]?.kind === "user") {
      expect(groups[0].message.parts).toEqual([
        { type: "text", text: "what is this?" },
        image,
      ]);
    }
    const turn = groups[1];
    expect(turn?.kind).toBe("assistant_turn");
    if (turn?.kind === "assistant_turn") {
      expect(turn.items).toEqual([
        { kind: "reasoning", text: "Let me look." },
        { kind: "text", text: "It is a screenshot." },
      ]);
    }
  });

  it("hides actions only for the assistant turn that is still running", () => {
    const groups = groupMessages([
      { role: "user", parts: [{ type: "text", text: "first" }] },
      {
        role: "assistant",
        parts: [{ type: "text", text: "first answer" }],
      },
      { role: "user", parts: [{ type: "text", text: "second" }] },
      {
        role: "assistant",
        parts: [{ type: "tool_call", call_id: "c1", name: "read", arguments: {} }],
      },
      {
        role: "tool",
        parts: [
          {
            type: "tool_result",
            call_id: "c1",
            name: "read",
            content: "content",
            is_error: false,
          },
        ],
      },
    ]);

    expect(groups.map((group) => group.kind)).toEqual([
      "user",
      "assistant_turn",
      "user",
      "assistant_turn",
    ]);
    expect(isAssistantGroupInRunningTurn(groups, 1, true)).toBe(false);
    expect(isAssistantGroupInRunningTurn(groups, 3, true)).toBe(true);
    expect(isAssistantGroupInRunningTurn(groups, 3, false)).toBe(false);
    expect(isAssistantGroupInRunningTurn(groups, 0, true)).toBe(false);
  });

  it("treats assistant steps before the first user message as in flight while running", () => {
    const groups = groupMessages([
      {
        role: "assistant",
        parts: [{ type: "text", text: "partial" }],
      },
    ]);

    expect(isAssistantGroupInRunningTurn(groups, 0, true)).toBe(true);
    expect(isAssistantGroupInRunningTurn(groups, 0, false)).toBe(false);
  });

  it("aggregates every usage counter across assistant messages in a turn", () => {
    const groups = groupMessages([
      {
        role: "user",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "question" }],
      },
      {
        role: "assistant",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "step one" }],
        usage: {
          prompt_tokens: 100,
          completion_tokens: 20,
          total_tokens: 120,
          cached_tokens: 40,
          cache_creation_tokens: 0,
          reasoning_tokens: 5,
        },
      },
      {
        role: "tool",
        turn_id: "turn-1",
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
      {
        role: "assistant",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "step two" }],
        usage: {
          prompt_tokens: 200,
          completion_tokens: 30,
          total_tokens: 230,
          cached_tokens: 0,
          cache_creation_tokens: 10,
          reasoning_tokens: 0,
        },
      },
    ]);

    expect(groups).toHaveLength(2);
    expect(groups[0]?.kind).toBe("user");
    if (groups[0]?.kind === "user") {
      // User groups keep the durable message (and its turn id) untouched.
      expect(groups[0].message.turn_id).toBe("turn-1");
    }
    const turn = groups[1];
    expect(turn?.kind).toBe("assistant_turn");
    if (turn?.kind === "assistant_turn") {
      expect(turn.turnId).toBe("turn-1");
      expect(turn.totalUsage).toEqual({
        prompt_tokens: 300,
        completion_tokens: 50,
        total_tokens: 350,
        cached_tokens: 40,
        cache_creation_tokens: 10,
        reasoning_tokens: 5,
      });
      expect(turn.totalTokens).toBe(turn.totalUsage.total_tokens);
      expect(turn.totalTokens).toBe(350);
      expect(turn.lastUsage?.total_tokens).toBe(230);
      expect(turn.stepCount).toBe(2);
    }
  });

  it("initializes totalUsage to zeros when a turn has no assistant usage", () => {
    const groups = groupMessages([
      {
        role: "user",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "hi" }],
      },
      {
        role: "assistant",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "hi" }],
      },
    ]);

    const turn = groups[1];
    expect(turn?.kind).toBe("assistant_turn");
    if (turn?.kind === "assistant_turn") {
      expect(turn.turnId).toBe("turn-1");
      expect(turn.totalUsage).toEqual({
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        cached_tokens: 0,
        cache_creation_tokens: 0,
        reasoning_tokens: 0,
      });
      expect(turn.totalTokens).toBe(0);
      expect(turn.lastUsage).toBeNull();
    }
  });

  it("splits assistant groups when explicit turn ids differ without a user separator", () => {
    const groups = groupMessages([
      {
        role: "assistant",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "a1" }],
      },
      {
        role: "tool",
        turn_id: "turn-1",
        parts: [
          { type: "tool_call", call_id: "c1", name: "read", arguments: {} },
        ],
      },
      {
        role: "assistant",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "a2" }],
      },
      {
        role: "assistant",
        parts: [{ type: "text", text: "legacy tail" }],
      },
    ]);

    expect(groups).toHaveLength(2);
    const [first, second] = groups;
    expect(first?.kind).toBe("assistant_turn");
    expect(second?.kind).toBe("assistant_turn");
    if (first?.kind === "assistant_turn" && second?.kind === "assistant_turn") {
      expect(first.turnId).toBe("turn-1");
      expect(first.items).toEqual([
        { kind: "text", text: "a1" },
        { kind: "tool", call_id: "c1", name: "read", arguments: {} },
      ]);
      expect(second.turnId).toBe("turn-2");
      // A legacy (null-id) message stays adjacent to the current explicit turn.
      expect(second.items).toEqual([
        { kind: "text", text: "a2" },
        { kind: "text", text: "legacy tail" },
      ]);
    }
  });

  it("keeps legacy untagged groups separate from a following explicit turn", () => {
    const groups = groupMessages([
      { role: "user", parts: [{ type: "text", text: "old" }] },
      {
        role: "assistant",
        parts: [{ type: "text", text: "legacy answer" }],
      },
      {
        role: "assistant",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "new answer" }],
      },
    ]);

    expect(groups).toHaveLength(3);
    expect(groups[0]?.kind).toBe("user");
    expect(groups[1]?.kind).toBe("assistant_turn");
    expect(groups[2]?.kind).toBe("assistant_turn");
    if (groups[1]?.kind === "assistant_turn") {
      expect(groups[1].turnId).toBeNull();
    }
    if (groups[2]?.kind === "assistant_turn") {
      expect(groups[2].turnId).toBe("turn-2");
    }
  });
});

describe("shouldHideAssistantActions", () => {
  it("hides actions only for the group whose explicit turn id is active", () => {
    const groups = groupMessages([
      {
        role: "user",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "first" }],
      },
      {
        role: "assistant",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "first answer" }],
      },
      {
        role: "user",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "second" }],
      },
      {
        role: "assistant",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "partial" }],
      },
    ]);
    const active = { activeTurnId: "turn-2", turnRunning: true };

    expect(shouldHideAssistantActions(groups, 0, active)).toBe(false);
    expect(shouldHideAssistantActions(groups, 1, active)).toBe(false);
    expect(shouldHideAssistantActions(groups, 2, active)).toBe(false);
    expect(shouldHideAssistantActions(groups, 3, active)).toBe(true);

    // Explicit ids stay authoritative even if a caller passes a conservative
    // running flag (e.g. summary not yet refreshed).
    expect(
      shouldHideAssistantActions(groups, 3, {
        activeTurnId: "turn-2",
        turnRunning: false,
      }),
    ).toBe(true);
    expect(
      shouldHideAssistantActions(groups, 1, {
        activeTurnId: "turn-2",
        turnRunning: false,
      }),
    ).toBe(false);

    // Terminal/idle state reveals every action.
    const idle = { activeTurnId: null, turnRunning: false };
    expect(shouldHideAssistantActions(groups, 1, idle)).toBe(false);
    expect(shouldHideAssistantActions(groups, 3, idle)).toBe(false);
  });

  it("falls back to the positional running heuristic for legacy messages", () => {
    const legacyGroups = groupMessages([
      { role: "user", parts: [{ type: "text", text: "first" }] },
      {
        role: "assistant",
        parts: [{ type: "text", text: "first answer" }],
      },
      { role: "user", parts: [{ type: "text", text: "second" }] },
      {
        role: "assistant",
        parts: [{ type: "text", text: "partial" }],
      },
    ]);

    expect(
      shouldHideAssistantActions(legacyGroups, 1, {
        activeTurnId: null,
        turnRunning: true,
      }),
    ).toBe(false);
    expect(
      shouldHideAssistantActions(legacyGroups, 3, {
        activeTurnId: null,
        turnRunning: true,
      }),
    ).toBe(true);
    expect(
      shouldHideAssistantActions(legacyGroups, 3, {
        activeTurnId: null,
        turnRunning: false,
      }),
    ).toBe(false);
  });

  it("uses the positional fallback when an explicit-id group has no active turn id", () => {
    const groups = groupMessages([
      {
        role: "user",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "first" }],
      },
      {
        role: "assistant",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "first answer" }],
      },
      {
        role: "user",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "second" }],
      },
      {
        role: "assistant",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "partial" }],
      },
    ]);

    expect(
      shouldHideAssistantActions(groups, 1, {
        activeTurnId: null,
        turnRunning: true,
      }),
    ).toBe(false);
    expect(
      shouldHideAssistantActions(groups, 3, {
        activeTurnId: null,
        turnRunning: true,
      }),
    ).toBe(true);
    expect(
      shouldHideAssistantActions(groups, 3, {
        activeTurnId: null,
        turnRunning: false,
      }),
    ).toBe(false);
  });

  it("keeps earlier legacy groups actionable while a new explicit turn is active", () => {
    const groups = groupMessages([
      {
        role: "user",
        turn_id: "turn-1",
        parts: [{ type: "text", text: "old" }],
      },
      {
        role: "assistant",
        parts: [{ type: "text", text: "legacy answer" }],
      },
      {
        role: "user",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "current" }],
      },
      {
        role: "assistant",
        turn_id: "turn-2",
        parts: [{ type: "text", text: "running" }],
      },
    ]);

    expect(
      shouldHideAssistantActions(groups, 1, {
        activeTurnId: "turn-2",
        turnRunning: true,
      }),
    ).toBe(false);
    expect(
      shouldHideAssistantActions(groups, 3, {
        activeTurnId: "turn-2",
        turnRunning: true,
      }),
    ).toBe(true);
  });
});

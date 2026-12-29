import { describe, expect, it } from "vitest";
import { groupMessages } from "./groupMessages";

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
        usage: { prompt_tokens: 351, completion_tokens: 39, total_tokens: 390 },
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
        usage: { prompt_tokens: 399, completion_tokens: 27, total_tokens: 426 },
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
});

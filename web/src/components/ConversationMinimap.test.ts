import { describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import type { Message } from "../api/types";
import { buildTurns } from "./ConversationMinimap";

const translate = ((key: string, options?: Record<string, unknown>) => {
  switch (key) {
    case "turnPromptFallback":
      return `Turn ${String(options?.index)} prompt`;
    case "waitingForReply":
      return "Waiting for a reply…";
    case "calledTools":
      return `Called ${String(options?.total)} tools: ${String(options?.tools)}`;
    case "toolListSeparator":
      return ", ";
    default:
      return key;
  }
}) as unknown as TFunction;

describe("buildTurns", () => {
  it("builds one turn per user message and aggregates multi-step tool replies", () => {
    const messages: Message[] = [
      {
        role: "user",
        parts: [{ type: "text", text: "  first\n question  " }],
      },
      {
        role: "assistant",
        parts: [
          {
            type: "tool_call",
            call_id: "c1",
            name: "lookup",
            arguments: { query: "x" },
          },
        ],
      },
      {
        role: "tool",
        parts: [
          {
            type: "tool_result",
            call_id: "c1",
            name: "lookup",
            content: "result",
            is_error: false,
          },
        ],
      },
      {
        role: "assistant",
        parts: [{ type: "text", text: "Answer one" }],
      },
      {
        role: "user",
        parts: [{ type: "text", text: "second" }],
      },
      {
        role: "assistant",
        parts: [{ type: "reasoning", text: "still thinking" }],
      },
    ];

    const turns = buildTurns(messages, translate);

    expect(turns).toHaveLength(2);
    expect(turns[0]).toMatchObject({
      id: "turn-0",
      index: 0,
      prompt: "first question",
      replyPreview: "Called 1 tools: `lookup`\nAnswer one",
    });
    expect(turns[1]).toMatchObject({
      id: "turn-1",
      index: 1,
      prompt: "second",
      replyPreview: "still thinking",
    });
  });

  it("uses localized fallbacks for missing prompts and replies", () => {
    const messages: Message[] = [
      { role: "user", parts: [] },
      {
        role: "assistant",
        parts: [{ type: "tool_call", call_id: "c1", name: "first", arguments: {} }],
      },
    ];

    const turns = buildTurns(messages, translate);

    expect(turns).toHaveLength(1);
    expect(turns[0]?.prompt).toBe("Turn 1 prompt");
    expect(turns[0]?.replyPreview).toBe("Called 1 tools: `first`");
  });

  it("waits for a reply until an assistant message arrives", () => {
    const turns = buildTurns(
      [{ role: "user", parts: [{ type: "text", text: "hello" }] }],
      translate,
    );

    expect(turns[0]).toMatchObject({
      prompt: "hello",
      replyPreview: "Waiting for a reply…",
    });
  });
});

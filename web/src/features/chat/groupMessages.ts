import type { Message, TokenUsage } from "../../api/types";

export type AssistantStepItem =
  | { kind: "reasoning"; text: string }
  | {
      kind: "tool";
      call_id: string;
      name: string;
      arguments?: unknown;
      result?: { content: string; is_error: boolean };
    }
  | { kind: "text"; text: string };

export interface AssistantTurnGroup {
  kind: "assistant_turn";
  items: AssistantStepItem[];
  lastUsage: TokenUsage | null;
  totalTokens: number;
  stepCount: number;
}

export interface UserMessageGroup {
  kind: "user";
  message: Message;
}

export type ConversationGroup = UserMessageGroup | AssistantTurnGroup;

/**
 * Groups consecutive `assistant` and `tool` messages into a single unified
 * assistant turn, pairing each `tool_call` with its matching `tool_result`
 * by `call_id` while preserving chronological order.
 */
export function groupMessages(messages: Message[]): ConversationGroup[] {
  const groups: ConversationGroup[] = [];
  let current: AssistantTurnGroup | null = null;
  let toolByCallId = new Map<
    string,
    Extract<AssistantStepItem, { kind: "tool" }>
  >();

  const flushAssistant = () => {
    if (current && current.items.length > 0) {
      groups.push(current);
    }
    current = null;
    toolByCallId = new Map();
  };

  for (const message of messages) {
    if (message.role === "user") {
      flushAssistant();
      groups.push({ kind: "user", message });
      continue;
    }

    if (!current) {
      current = {
        kind: "assistant_turn",
        items: [],
        lastUsage: null,
        totalTokens: 0,
        stepCount: 0,
      };
    }

    if (message.role === "assistant") {
      current.stepCount += 1;
      if (message.usage) {
        current.lastUsage = message.usage;
        current.totalTokens += message.usage.total_tokens;
      }
    }

    for (const part of message.parts) {
      switch (part.type) {
        case "reasoning":
          if (part.text.trim().length > 0) {
            current.items.push({ kind: "reasoning", text: part.text });
          }
          break;
        case "text":
          if (part.text.length > 0) {
            current.items.push({ kind: "text", text: part.text });
          }
          break;
        case "image":
          // Inline images are user-input parts; assistant turns never render
          // them, but skipping keeps text/reasoning/tool ordering intact.
          break;
        case "tool_call": {
          const item: Extract<AssistantStepItem, { kind: "tool" }> = {
            kind: "tool",
            call_id: part.call_id,
            name: part.name,
            arguments: part.arguments,
          };
          toolByCallId.set(part.call_id, item);
          current.items.push(item);
          break;
        }
        case "tool_result": {
          const matched = toolByCallId.get(part.call_id);
          if (matched) {
            matched.result = {
              content: part.content,
              is_error: part.is_error,
            };
          } else {
            current.items.push({
              kind: "tool",
              call_id: part.call_id,
              name: part.name,
              result: {
                content: part.content,
                is_error: part.is_error,
              },
            });
          }
          break;
        }
      }
    }
  }

  flushAssistant();
  return groups;
}

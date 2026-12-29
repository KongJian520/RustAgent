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
  /** Explicit turn id for persisted turn messages; null for legacy records. */
  turnId: string | null;
  items: AssistantStepItem[];
  lastUsage: TokenUsage | null;
  totalTokens: number;
  /** Sum of every usage counter across all assistant messages in this turn. */
  totalUsage: TokenUsage;
  stepCount: number;
}

export interface UserMessageGroup {
  kind: "user";
  message: Message;
}

export type ConversationGroup = UserMessageGroup | AssistantTurnGroup;

export interface AssistantActionVisibility {
  activeTurnId: string | null | undefined;
  turnRunning: boolean;
}

function emptyTurnUsage(): TokenUsage {
  return {
    prompt_tokens: 0,
    completion_tokens: 0,
    total_tokens: 0,
    cached_tokens: 0,
    cache_creation_tokens: 0,
    reasoning_tokens: 0,
  };
}

/**
 * Reports whether `groups[index]` is the assistant turn still being produced.
 *
 * A running turn's assistant steps are persisted incrementally, so they look
 * like a finished group until the terminal event arrives. Only the group after
 * the last user message belongs to that in-flight turn.
 */
export function isAssistantGroupInRunningTurn(
  groups: ConversationGroup[],
  index: number,
  turnRunning: boolean,
): boolean {
  if (!turnRunning || groups[index]?.kind !== "assistant_turn") {
    return false;
  }
  for (let cursor = groups.length - 1; cursor >= 0; cursor -= 1) {
    if (groups[cursor]?.kind === "user") {
      return index > cursor;
    }
  }
  return true;
}

/**
 * Decides whether an assistant group's actions must stay hidden because its
 * turn is still active.
 *
 * Explicit turn ids are authoritative: an active turn id hides exactly the
 * group carrying that id, while every terminal turn stays actionable. When
 * either side lacks an explicit id (legacy snapshots/messages), fall back to
 * the positional adjacency heuristic gated on `turnRunning`.
 */
export function shouldHideAssistantActions(
  groups: ConversationGroup[],
  index: number,
  { activeTurnId, turnRunning }: AssistantActionVisibility,
): boolean {
  const group = groups[index];
  if (group?.kind !== "assistant_turn") {
    return false;
  }
  const activeId = activeTurnId ?? null;
  if (group.turnId !== null && activeId !== null) {
    return group.turnId === activeId;
  }
  return isAssistantGroupInRunningTurn(groups, index, turnRunning);
}

/**
 * Groups consecutive `assistant` and `tool` messages into a single unified
 * assistant turn, pairing each `tool_call` with its matching `tool_result`
 * by `call_id` while preserving chronological order. Messages carrying
 * explicit `turn_id`s split groups when the id changes; legacy messages without
 * ids fall back to adjacency.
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

    const messageTurnId = message.turn_id ?? null;
    // A non-null id that differs from the current group starts a new turn,
    // including when the current group is legacy (null turnId).
    if (current && messageTurnId !== null && current.turnId !== messageTurnId) {
      flushAssistant();
    }

    if (!current) {
      current = {
        kind: "assistant_turn",
        turnId: messageTurnId,
        items: [],
        lastUsage: null,
        totalTokens: 0,
        totalUsage: emptyTurnUsage(),
        stepCount: 0,
      };
    }

    if (message.role === "assistant") {
      current.stepCount += 1;
      if (message.usage) {
        const usage = message.usage;
        const total = current.totalUsage;
        current.lastUsage = message.usage;
        current.totalTokens += usage.total_tokens;
        total.prompt_tokens += usage.prompt_tokens ?? 0;
        total.completion_tokens += usage.completion_tokens ?? 0;
        total.total_tokens += usage.total_tokens ?? 0;
        total.cached_tokens =
          (total.cached_tokens ?? 0) + (usage.cached_tokens ?? 0);
        total.cache_creation_tokens =
          (total.cache_creation_tokens ?? 0) +
          (usage.cache_creation_tokens ?? 0);
        total.reasoning_tokens =
          (total.reasoning_tokens ?? 0) + (usage.reasoning_tokens ?? 0);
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

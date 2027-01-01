export const COMPACT_COMMAND = "/compact";
export const TODOS_COMMAND = "/todos";

export type ComposerCommand = "compact" | "todos" | null;

export interface SlashMenuItem {
  id: string;
  trigger: string;
  kind: "command" | "skill";
  description: string;
}

export interface ActiveSlashMatch {
  start: number;
  end: number;
  query: string;
}

/**
 * Recognizes slash commands intercepted by the composer before sending.
 * Matching is exact on the trimmed input so normal messages that merely
 * mention `/compact` or `/todos` are still sent to the model.
 */
export function parseComposerCommand(input: string): ComposerCommand {
  const trimmed = input.trim();
  if (trimmed === COMPACT_COMMAND) return "compact";
  if (trimmed === TODOS_COMMAND) return "todos";
  return null;
}

/**
 * Finds an active `/query` token immediately preceding `caretPos`.
 * Only triggers at the start of the text or right after whitespace so URLs
 * like `https://example.com/foo` never open the slash menu.
 */
export function extractActiveSlashQuery(
  draft: string,
  caretPos: number,
): ActiveSlashMatch | null {
  const clamped = Math.max(0, Math.min(caretPos, draft.length));
  const before = draft.slice(0, clamped);
  let i = before.length;
  while (i > 0) {
    const ch = before[i - 1];
    if (ch === "/") {
      const atBoundary = i === 1 || /\s/.test(before[i - 2] ?? "");
      if (!atBoundary) return null;
      return {
        start: i - 1,
        end: clamped,
        query: before.slice(i),
      };
    }
    if (!/[a-zA-Z0-9_-]/.test(ch ?? "")) {
      return null;
    }
    i -= 1;
  }
  return null;
}

export function filterSlashMenuItems(
  items: readonly SlashMenuItem[],
  query: string,
): SlashMenuItem[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return [...items];
  return items.filter(
    (item) =>
      item.trigger.toLowerCase().includes(normalized) ||
      item.description.toLowerCase().includes(normalized),
  );
}

export function applySlashMenuSelection(
  draft: string,
  match: ActiveSlashMatch,
  item: SlashMenuItem,
): { nextDraft: string; nextCaret: number } {
  const insertion =
    item.kind === "command" ? item.trigger : `${item.trigger} `;
  const nextDraft =
    draft.slice(0, match.start) + insertion + draft.slice(match.end);
  return {
    nextDraft,
    nextCaret: match.start + insertion.length,
  };
}

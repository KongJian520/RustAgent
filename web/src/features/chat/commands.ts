export const COMPACT_COMMAND = "/compact";

export type ComposerCommand = "compact" | null;

/**
 * Recognizes slash commands intercepted by the composer before sending.
 * Matching is exact on the trimmed input so normal messages that merely
 * mention `/compact` are still sent to the model.
 */
export function parseComposerCommand(input: string): ComposerCommand {
  return input.trim() === COMPACT_COMMAND ? "compact" : null;
}

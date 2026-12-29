/**
 * Derives a session title from the first message: the first non-empty line of
 * the text, falling back to the first attached image name (or `fallback`) when
 * the message is image-only. Titles are capped at 40 characters.
 */
export function deriveSessionTitle(
  content: string,
  images: readonly { name?: string }[],
  fallback: string,
): string {
  const trimmed = content.trim();
  const source =
    trimmed.length > 0 ? trimmed : images[0]?.name?.trim() || fallback;
  const firstLine = (source.split(/\r?\n/)[0] ?? "").trim();
  return firstLine.length > 40 ? `${firstLine.slice(0, 40)}…` : firstLine;
}

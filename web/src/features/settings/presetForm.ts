/** Maximum preset identifier length enforced by the backend `PresetId`. */
export const PRESET_ID_MAX_LENGTH = 32;

const PRESET_ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,31}$/;

/** A preset id must start alphanumeric and contain only `[A-Za-z0-9_-]`. */
export function isValidPresetId(value: string): boolean {
  return PRESET_ID_PATTERN.test(value);
}

/**
 * Suggests a non-colliding id for a duplicate of `sourceId`, shaped like
 * `<source>-custom` (then `-2`, `-3`, ...) while always fitting the 32-char
 * backend limit and avoiding ids already present in the catalogue.
 */
export function suggestDuplicatePresetId(
  sourceId: string,
  existingIds: readonly string[],
): string {
  const existing = new Set(existingIds);
  const customSuffix = "-custom";
  const raw = sourceId.trim();
  const sanitized = raw
    .replace(/[^A-Za-z0-9_-]/g, "-")
    .replace(/^[^A-Za-z0-9]+/, "");
  const maxStem = PRESET_ID_MAX_LENGTH - customSuffix.length;
  const trimmedStem = (sanitized || "preset").slice(0, maxStem);
  const stem = trimmedStem.replace(/-+$/, "") || "preset";
  const base = `${stem}${customSuffix}`;
  if (!existing.has(base)) return base;
  for (let index = 2; index < 10_000; index += 1) {
    const tail = `-${index}`;
    const candidateStem = stem
      .slice(0, maxStem - tail.length)
      .replace(/-+$/, "") || "preset";
    const candidate = `${candidateStem}${customSuffix}${tail}`;
    if (!existing.has(candidate)) return candidate;
  }
  // Practically unreachable; keep the result valid and bounded.
  return `preset-${Date.now().toString(36)}`.slice(0, PRESET_ID_MAX_LENGTH);
}

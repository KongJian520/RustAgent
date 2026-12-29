import type { PresetInfo } from "../../api/types";

export const DEFAULT_PRESET_ID = "standard";

/**
 * Chooses the preset selected when loading the preset list: prefer the
 * built-in `standard` preset when present, otherwise fall back to the first
 * preset advertised by the backend.
 */
export function resolveDefaultPresetId(
  presets: Pick<PresetInfo, "id">[],
): string {
  if (presets.some((preset) => preset.id === DEFAULT_PRESET_ID)) {
    return DEFAULT_PRESET_ID;
  }
  return presets[0]?.id ?? "";
}

export function findPreset(
  presets: PresetInfo[],
  presetId: string | undefined,
): PresetInfo | undefined {
  if (!presetId) return undefined;
  return presets.find((preset) => preset.id === presetId);
}

/**
 * Display label for a session's preset badge, falling back to the raw id when
 * the preset list has not loaded (or no longer contains the preset).
 */
export function resolvePresetLabel(
  presets: PresetInfo[],
  presetId: string | undefined,
): string {
  if (!presetId) return "";
  return findPreset(presets, presetId)?.name ?? presetId;
}

/**
 * Counts how many optional pre-session overrides (workspace root and system
 * prompt override) currently have non-whitespace values.
 */
export function countSessionOverrides(
  workspaceRoot: string,
  systemPromptOverride: string,
): number {
  return (
    (workspaceRoot.trim().length > 0 ? 1 : 0) +
    (systemPromptOverride.trim().length > 0 ? 1 : 0)
  );
}

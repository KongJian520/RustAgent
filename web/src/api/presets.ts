import { apiRequest } from "./client";
import type { PresetListResponse } from "./types";

export function listPresets(
  signal?: AbortSignal,
): Promise<PresetListResponse> {
  return apiRequest<PresetListResponse>("/api/presets", {
    signal,
  });
}

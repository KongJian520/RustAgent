import { apiRequest } from "./client";
import type {
  CreatePresetRequest,
  PresetInfo,
  PresetListResponse,
  UpdatePresetRequest,
} from "./types";

function presetPath(id: string): string {
  return `/api/presets/${encodeURIComponent(id)}`;
}

export function listPresets(
  signal?: AbortSignal,
): Promise<PresetListResponse> {
  return apiRequest<PresetListResponse>("/api/presets", {
    signal,
  });
}

export function createPreset(
  input: CreatePresetRequest,
  signal?: AbortSignal,
): Promise<PresetInfo> {
  return apiRequest<PresetInfo>("/api/presets", {
    method: "POST",
    body: input,
    signal,
  });
}

export function updatePreset(
  id: string,
  input: UpdatePresetRequest,
  signal?: AbortSignal,
): Promise<PresetInfo> {
  return apiRequest<PresetInfo>(presetPath(id), {
    method: "PUT",
    body: input,
    signal,
  });
}

export function deletePreset(id: string, signal?: AbortSignal): Promise<void> {
  return apiRequest<void>(presetPath(id), {
    method: "DELETE",
    signal,
  });
}

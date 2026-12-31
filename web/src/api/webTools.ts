import { apiRequest } from "./client";
import type { WebToolsConfig } from "./types";

export function getWebTools(signal?: AbortSignal): Promise<WebToolsConfig> {
  return apiRequest<WebToolsConfig>("/api/web-tools", { signal });
}

export function updateWebTools(
  config: WebToolsConfig,
  signal?: AbortSignal,
): Promise<WebToolsConfig> {
  return apiRequest<WebToolsConfig>("/api/web-tools", {
    method: "PUT",
    body: config,
    signal,
  });
}

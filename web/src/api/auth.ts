import { apiRequest } from "./client";
import type { AuthStatusResponse } from "./types";

export type { AuthStatusResponse };

export function getAuthStatus(
  signal?: AbortSignal,
): Promise<AuthStatusResponse> {
  return apiRequest<AuthStatusResponse>("/api/auth/status", { signal });
}

export function loginWithPassword(
  password: string,
  signal?: AbortSignal,
): Promise<AuthStatusResponse> {
  return apiRequest<AuthStatusResponse>("/api/auth/login", {
    method: "POST",
    body: { password },
    signal,
  });
}

export function logoutSession(signal?: AbortSignal): Promise<void> {
  return apiRequest<void>("/api/auth/logout", {
    method: "POST",
    signal,
  });
}

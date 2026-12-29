import { apiRequest } from "./client";

export interface AuthStatusResponse {
  auth_required: boolean;
  authenticated: boolean;
}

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

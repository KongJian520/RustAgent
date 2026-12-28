import { apiRequest } from "./client";
import type {
  CompactSessionResponse,
  ControlSessionRequest,
  CreateSessionRequest,
  SessionRecord,
  SessionSummary,
  SubmitInboxRequest,
  SubmitInboxResponse,
  UpdateSessionRequest,
} from "./types";

function sessionPath(id: string): string {
  return `/api/sessions/${encodeURIComponent(id)}`;
}

export function listSessions(signal?: AbortSignal): Promise<SessionSummary[]> {
  return apiRequest<SessionSummary[]>("/api/sessions", { signal });
}

export function createSession(
  input: CreateSessionRequest,
  signal?: AbortSignal,
): Promise<SessionSummary> {
  return apiRequest<SessionSummary>("/api/sessions", {
    method: "POST",
    body: input,
    signal,
  });
}

export function getSession(
  id: string,
  signal?: AbortSignal,
): Promise<SessionRecord> {
  return apiRequest<SessionRecord>(sessionPath(id), { signal });
}

export function deleteSession(
  id: string,
  signal?: AbortSignal,
): Promise<void> {
  return apiRequest<void>(sessionPath(id), {
    method: "DELETE",
    signal,
  });
}

export function updateSession(
  id: string,
  input: UpdateSessionRequest,
  signal?: AbortSignal,
): Promise<SessionSummary> {
  return apiRequest<SessionSummary>(sessionPath(id), {
    method: "PATCH",
    body: input,
    signal,
  });
}

export function submitInbox(
  id: string,
  input: SubmitInboxRequest,
  signal?: AbortSignal,
): Promise<SubmitInboxResponse> {
  return apiRequest<SubmitInboxResponse>(`${sessionPath(id)}/inbox`, {
    method: "POST",
    body: input,
    signal,
  });
}

export function controlSession(
  id: string,
  input: ControlSessionRequest,
  signal?: AbortSignal,
): Promise<void> {
  return apiRequest<void>(`${sessionPath(id)}/control`, {
    method: "POST",
    body: input,
    signal,
  });
}

export function compactSession(
  id: string,
  signal?: AbortSignal,
): Promise<CompactSessionResponse> {
  return apiRequest<CompactSessionResponse>(`${sessionPath(id)}/compact`, {
    method: "POST",
    signal,
  });
}

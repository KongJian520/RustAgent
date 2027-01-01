import {
  apiRequest,
  apiUploadWithProgress,
  type UploadProgress,
} from "./client";
import type {
  CompactSessionResponse,
  ControlSessionRequest,
  ControlSessionResponse,
  CreateSessionRequest,
  ReasoningEffort,
  RegenerateSessionResponse,
  SessionRecord,
  SessionSummary,
  SubmitInboxRequest,
  SubmitInboxResponse,
  TodoList,
  UpdateSessionRequest,
  UploadedFileResponse,
  UploadSessionFilesResponse,
  WithdrawQueuedResponse,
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

export function uploadSessionFiles(
  id: string,
  files: readonly File[],
  signal?: AbortSignal,
): Promise<UploadSessionFilesResponse> {
  const formData = new FormData();
  for (const file of files) {
    formData.append("files", file, file.name);
  }
  return apiRequest<UploadSessionFilesResponse>(`${sessionPath(id)}/files`, {
    method: "POST",
    body: formData,
    signal,
  });
}

export async function uploadSessionFileWithProgress(
  id: string,
  file: File,
  options?: {
    onProgress?: (progress: UploadProgress) => void;
    signal?: AbortSignal;
  },
): Promise<UploadedFileResponse> {
  const formData = new FormData();
  formData.append("files", file, file.name);
  const response = await apiUploadWithProgress<UploadSessionFilesResponse>(
    `${sessionPath(id)}/files`,
    {
      formData,
      onProgress: options?.onProgress,
      signal: options?.signal,
    },
  );
  const uploaded = response.files[0];
  if (!uploaded) {
    throw new Error("Server returned no uploaded file metadata");
  }
  return uploaded;
}

export function deleteSessionFile(
  id: string,
  filename: string,
  signal?: AbortSignal,
): Promise<void> {
  return apiRequest<void>(
    `${sessionPath(id)}/files/${encodeURIComponent(filename)}`,
    {
      method: "DELETE",
      signal,
    },
  );
}

export function controlSession(
  id: string,
  input: ControlSessionRequest,
  signal?: AbortSignal,
): Promise<ControlSessionResponse> {
  return apiRequest<ControlSessionResponse>(`${sessionPath(id)}/control`, {
    method: "POST",
    body: input,
    signal,
  });
}

export function withdrawQueuedMessage(
  id: string,
  turnId: string,
  signal?: AbortSignal,
): Promise<WithdrawQueuedResponse> {
  return apiRequest<WithdrawQueuedResponse>(
    `${sessionPath(id)}/inbox/${encodeURIComponent(turnId)}`,
    {
      method: "DELETE",
      signal,
    },
  );
}

export function clearSessionTodos(
  id: string,
  signal?: AbortSignal,
): Promise<TodoList> {
  return apiRequest<TodoList>(`${sessionPath(id)}/todos`, {
    method: "DELETE",
    signal,
  });
}

export function regenerateSession(
  id: string,
  turnIdOrOptions?:
    | string
    | {
        turnId?: string;
        content?: string;
        reasoningEffort?: ReasoningEffort;
      },
  signal?: AbortSignal,
): Promise<RegenerateSessionResponse> {
  const opts =
    typeof turnIdOrOptions === "string"
      ? { turnId: turnIdOrOptions }
      : (turnIdOrOptions ?? {});
  return apiRequest<RegenerateSessionResponse>(`${sessionPath(id)}/regenerate`, {
    method: "POST",
    body: {
      ...(opts.turnId ? { turn_id: opts.turnId } : {}),
      ...(opts.content !== undefined ? { content: opts.content } : {}),
      ...(opts.reasoningEffort
        ? { reasoning_effort: opts.reasoningEffort }
        : {}),
    },
    signal,
  });
}

export function selectBranch(
  id: string,
  turnId: string,
  signal?: AbortSignal,
): Promise<SessionRecord> {
  return apiRequest<SessionRecord>(`${sessionPath(id)}/branches/select`, {
    method: "POST",
    body: { turn_id: turnId },
    signal,
  });
}

export function forkBranch(
  id: string,
  parentTurnId: string,
  signal?: AbortSignal,
): Promise<SessionRecord> {
  return apiRequest<SessionRecord>(`${sessionPath(id)}/branches/fork`, {
    method: "POST",
    body: { parent_turn_id: parentTurnId },
    signal,
  });
}

export function pruneBranch(
  id: string,
  turnId: string,
  signal?: AbortSignal,
): Promise<SessionRecord> {
  return apiRequest<SessionRecord>(
    `${sessionPath(id)}/branches/${encodeURIComponent(turnId)}`,
    {
      method: "DELETE",
      signal,
    },
  );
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

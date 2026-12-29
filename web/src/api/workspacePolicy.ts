import { apiRequest } from "./client";
import type {
  UpdateWorkspacePolicyRequest,
  WorkspacePolicyResponse,
} from "./types";

export function getWorkspacePolicy(
  signal?: AbortSignal,
): Promise<WorkspacePolicyResponse> {
  return apiRequest<WorkspacePolicyResponse>("/api/workspace-policy", {
    signal,
  });
}

export function updateWorkspacePolicy(
  input: UpdateWorkspacePolicyRequest,
  signal?: AbortSignal,
): Promise<WorkspacePolicyResponse> {
  return apiRequest<WorkspacePolicyResponse>("/api/workspace-policy", {
    method: "PUT",
    body: input,
    signal,
  });
}

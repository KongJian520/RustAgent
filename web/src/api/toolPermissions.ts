import { apiRequest } from "./client";
import type {
  ApprovalDecision,
  PendingApproval,
  PendingApprovalListResponse,
  ToolAuditDecision,
  ToolAuditPage,
  ToolPermissionPolicy,
} from "./types";

export function getToolPermissions(
  signal?: AbortSignal,
): Promise<ToolPermissionPolicy> {
  return apiRequest<ToolPermissionPolicy>("/api/tool-permissions", { signal });
}

export function updateToolPermissions(
  policy: ToolPermissionPolicy,
  signal?: AbortSignal,
): Promise<ToolPermissionPolicy> {
  return apiRequest<ToolPermissionPolicy>("/api/tool-permissions", {
    method: "PUT",
    body: policy,
    signal,
  });
}

export function listSessionApprovals(
  sessionId: string,
  signal?: AbortSignal,
): Promise<PendingApprovalListResponse> {
  return apiRequest<PendingApprovalListResponse>(
    `/api/sessions/${encodeURIComponent(sessionId)}/approvals`,
    { signal },
  );
}

export function resolveSessionApproval(
  sessionId: string,
  approvalId: string,
  decision: ApprovalDecision,
  signal?: AbortSignal,
): Promise<PendingApproval> {
  return apiRequest<PendingApproval>(
    `/api/sessions/${encodeURIComponent(sessionId)}/approvals/${encodeURIComponent(approvalId)}`,
    {
      method: "POST",
      body: decision,
      signal,
    },
  );
}

export interface ListAuditLogsParams {
  sessionId?: string;
  toolName?: string;
  decision?: ToolAuditDecision;
  limit?: number;
  offset?: number;
}

export function listAuditLogs(
  params: ListAuditLogsParams = {},
  signal?: AbortSignal,
): Promise<ToolAuditPage> {
  const query = new URLSearchParams();
  if (params.sessionId) query.set("session_id", params.sessionId);
  if (params.toolName) query.set("tool_name", params.toolName);
  if (params.decision) query.set("decision", params.decision);
  if (params.limit !== undefined) query.set("limit", String(params.limit));
  if (params.offset !== undefined) query.set("offset", String(params.offset));
  const suffix = query.toString() ? `?${query.toString()}` : "";
  return apiRequest<ToolAuditPage>(`/api/audit-logs${suffix}`, { signal });
}

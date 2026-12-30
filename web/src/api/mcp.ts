import { apiRequest } from "./client";
import type {
  McpConfig,
  McpServerListResponse,
  McpTestResult,
} from "./types";

export function listMcpServers(
  signal?: AbortSignal,
): Promise<McpServerListResponse> {
  return apiRequest<McpServerListResponse>("/api/mcp-servers", { signal });
}

export function updateMcpServers(
  config: McpConfig,
  signal?: AbortSignal,
): Promise<McpServerListResponse> {
  return apiRequest<McpServerListResponse>("/api/mcp-servers", {
    method: "PUT",
    body: config,
    signal,
  });
}

export function testMcpServer(
  id: string,
  signal?: AbortSignal,
): Promise<McpTestResult> {
  return apiRequest<McpTestResult>(
    `/api/mcp-servers/${encodeURIComponent(id)}/test`,
    {
      method: "POST",
      signal,
    },
  );
}

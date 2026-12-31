import { apiRequest } from "./client";
import type { SkillListResponse, SkillsConfig } from "./types";

function skillsQuery(sessionId?: string | null): string {
  if (!sessionId) return "";
  return `?session_id=${encodeURIComponent(sessionId)}`;
}

export function listSkills(
  sessionId?: string | null,
  signal?: AbortSignal,
): Promise<SkillListResponse> {
  return apiRequest<SkillListResponse>(
    `/api/skills${skillsQuery(sessionId)}`,
    { signal },
  );
}

export function updateSkillsConfig(
  config: SkillsConfig,
  sessionId?: string | null,
  signal?: AbortSignal,
): Promise<SkillListResponse> {
  return apiRequest<SkillListResponse>(
    `/api/skills/config${skillsQuery(sessionId)}`,
    {
      method: "PUT",
      body: config,
      signal,
    },
  );
}

import type { WorkbenchSession } from "@ai-harness/workbench-core";

export type CandidateFlagStatus = "pending" | "verified" | "rejected";

export interface CandidateFlagItem {
  id: string;
  value: string;
  source: string;
  status: CandidateFlagStatus;
  note?: string;
  detectedAtMs: number;
  reviewedAtMs?: number;
}

export function getCandidateFlags(session?: WorkbenchSession): CandidateFlagItem[] {
  if (!session) return [];
  const raw = session.candidateFlags;
  return Array.isArray(raw) ? (raw as CandidateFlagItem[]) : [];
}

export function withCandidateFlags(
  session: WorkbenchSession,
  flags: CandidateFlagItem[],
): WorkbenchSession {
  return {
    ...session,
    candidateFlags: flags,
  };
}

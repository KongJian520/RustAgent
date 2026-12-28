import type { SessionSummary } from "../../api/types";

export type SessionGroupKey = "today" | "yesterday" | "earlier";

export interface SessionGroup {
  key: SessionGroupKey;
  sessions: SessionSummary[];
}

function sessionTimestamp(session: SessionSummary): number {
  const parsed = Date.parse(session.updated_at);
  return Number.isFinite(parsed) ? parsed : 0;
}

function startOfLocalDay(reference: Date, dayOffset = 0): number {
  return new Date(
    reference.getFullYear(),
    reference.getMonth(),
    reference.getDate() + dayOffset,
  ).getTime();
}

export function sortSessionsByRecency(
  sessions: SessionSummary[],
): SessionSummary[] {
  return [...sessions].sort(
    (left, right) => sessionTimestamp(right) - sessionTimestamp(left),
  );
}

/**
 * Builds the Cloud-style "Today / Yesterday / Earlier" groups for the active
 * sidebar list. Archived sessions are handled separately, and the query
 * matches the same title fallback the row displays.
 */
export function groupActiveSessions(
  sessions: SessionSummary[],
  query: string,
  now: Date = new Date(),
): SessionGroup[] {
  const normalizedQuery = query.trim().toLowerCase();
  const startOfToday = startOfLocalDay(now);
  const startOfYesterday = startOfLocalDay(now, -1);
  const buckets: Record<SessionGroupKey, SessionSummary[]> = {
    today: [],
    yesterday: [],
    earlier: [],
  };

  for (const session of sortSessionsByRecency(sessions)) {
    if (session.status === "archived") continue;

    const title = (session.title?.trim() || session.id).toLowerCase();
    if (normalizedQuery && !title.includes(normalizedQuery)) continue;

    const updatedAt = sessionTimestamp(session);
    if (updatedAt >= startOfToday) {
      buckets.today.push(session);
    } else if (updatedAt >= startOfYesterday) {
      buckets.yesterday.push(session);
    } else {
      buckets.earlier.push(session);
    }
  }

  const orderedKeys: SessionGroupKey[] = ["today", "yesterday", "earlier"];
  return orderedKeys
    .map((key) => ({ key, sessions: buckets[key] }))
    .filter((group) => group.sessions.length > 0);
}

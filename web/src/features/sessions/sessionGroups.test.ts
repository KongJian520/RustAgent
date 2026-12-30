import { describe, expect, it } from "vitest";
import type { SessionSummary } from "../../api/types";
import { groupActiveSessions, sortSessionsByRecency } from "./sessionGroups";

const now = new Date(2026, 11, 28, 15, 0, 0);

function makeSession(
  id: string,
  title: string,
  updatedAt: Date | string,
  status: SessionSummary["status"] = "active",
): SessionSummary {
  return {
    id,
    title,
    status,
    turn_status: "completed",
    provider_id: "acme",
    model: "acme-fast",
    preset_id: "standard",
    workspace_root: "/workspace/acme",
    workspace_managed: false,
    extra_roots: [],
    created_at: "2026-12-01T00:00:00.000Z",
    updated_at:
      updatedAt instanceof Date ? updatedAt.toISOString() : updatedAt,
  };
}

describe("groupActiveSessions", () => {
  it("groups active sessions into Today, Yesterday, and Earlier", () => {
    const sessions = [
      makeSession("old", "Old plan", new Date(2026, 11, 20, 10)),
      makeSession("today", "Today task", new Date(2026, 11, 28, 13)),
      makeSession("yesterday", "Yesterday note", new Date(2026, 11, 27, 10)),
      makeSession(
        "archived",
        "Archived task",
        new Date(2026, 11, 28, 14),
        "archived",
      ),
    ];

    const groups = groupActiveSessions(sessions, "", now);

    expect(groups.map((group) => group.key)).toEqual([
      "today",
      "yesterday",
      "earlier",
    ]);
    expect(groups.map((group) => group.sessions.map((item) => item.id))).toEqual([
      ["today"],
      ["yesterday"],
      ["old"],
    ]);
  });

  it("filters by the displayed title, case-insensitively, and drops empty groups", () => {
    const sessions = [
      makeSession("a", "Alpha roadmap", new Date(2026, 11, 28, 13)),
      makeSession("b", "Beta review", new Date(2026, 11, 28, 12)),
      makeSession("c", "Alpha archive", new Date(2026, 11, 20, 10)),
    ];

    const groups = groupActiveSessions(sessions, "  ALPHA ", now);

    expect(groups).toHaveLength(2);
    expect(groups[0]?.key).toBe("today");
    expect(groups[0]?.sessions.map((item) => item.id)).toEqual(["a"]);
    expect(groups[1]?.key).toBe("earlier");
    expect(groups[1]?.sessions.map((item) => item.id)).toEqual(["c"]);
    expect(groupActiveSessions(sessions, "missing", now)).toEqual([]);
  });

  it("falls back to the session id for untitled rows and stale timestamps", () => {
    const sessions = [
      makeSession("session-alpha", "", "not-a-date"),
      makeSession("session-beta", "   ", new Date(2026, 11, 28, 14)),
    ];

    const groups = groupActiveSessions(sessions, "alpha", now);

    expect(groups).toHaveLength(1);
    expect(groups[0]?.key).toBe("earlier");
    expect(groups[0]?.sessions.map((item) => item.id)).toEqual(["session-alpha"]);
  });

  it("sorts archived lists by most recent activity for the collapsed section", () => {
    const sessions = [
      makeSession("older", "Older", new Date(2026, 11, 20, 10), "archived"),
      makeSession("newer", "Newer", new Date(2026, 11, 27, 10), "archived"),
    ];

    expect(sortSessionsByRecency(sessions).map((item) => item.id)).toEqual([
      "newer",
      "older",
    ]);
  });
});

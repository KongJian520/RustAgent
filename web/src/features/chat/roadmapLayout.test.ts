import { describe, expect, it } from "vitest";
import { computeRoadmapLayout } from "./roadmapLayout";

describe("computeRoadmapLayout", () => {
  it("positions a multi-branch tree with active edges and leaf counts", () => {
    const layout = computeRoadmapLayout([
      {
        turn_id: "t1",
        user_preview: "Start",
        assistant_preview: "Choose left or right",
        tool_call_count: 0,
        is_active: true,
      },
      {
        turn_id: "t2a",
        parent_id: "t1",
        user_preview: "Go left",
        assistant_preview: "Forest",
        tool_call_count: 1,
        is_active: false,
      },
      {
        turn_id: "t2b",
        parent_id: "t1",
        user_preview: "Go right",
        assistant_preview: "River",
        tool_call_count: 0,
        is_active: true,
      },
      {
        turn_id: "t3b",
        parent_id: "t2b",
        user_preview: "Cross river",
        assistant_preview: "Castle",
        tool_call_count: 0,
        is_active: true,
      },
    ]);

    expect(layout.nodes).toHaveLength(4);
    expect(layout.edges).toHaveLength(3);
    expect(layout.leafCount).toBe(2);

    const t1 = layout.nodes.find((n) => n.node.turn_id === "t1");
    const t2a = layout.nodes.find((n) => n.node.turn_id === "t2a");
    const t2b = layout.nodes.find((n) => n.node.turn_id === "t2b");
    const t3b = layout.nodes.find((n) => n.node.turn_id === "t3b");
    expect(t1?.depth).toBe(0);
    expect(t2a?.depth).toBe(1);
    expect(t2b?.depth).toBe(1);
    expect(t3b?.depth).toBe(2);
    expect(t3b?.isActiveLeaf).toBe(true);
    expect(t2b?.isActiveLeaf).toBe(false);
    // Parent centered horizontally between its two children.
    expect(t1?.x).toBe(((t2a?.x ?? 0) + (t2b?.x ?? 0)) / 2);

    const activeEdges = layout.edges.filter((e) => e.isActive);
    expect(activeEdges.map((e) => e.id)).toEqual(["t1->t2b", "t2b->t3b"]);
  });

  it("handles empty input cleanly", () => {
    const layout = computeRoadmapLayout([]);
    expect(layout.nodes).toEqual([]);
    expect(layout.edges).toEqual([]);
    expect(layout.leafCount).toBe(0);
  });
});

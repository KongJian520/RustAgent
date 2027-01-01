import { describe, expect, it } from "vitest";
import { computeTodoProgress } from "./TodoBar";

describe("computeTodoProgress", () => {
  it("excludes cancelled items from activeTotal and anchors on in_progress", () => {
    const progress = computeTodoProgress({
      revision: 3,
      bound_turn_id: "turn-1",
      items: [
        { id: "1", content: "pending task", status: "pending" },
        { id: "2", content: "done task", status: "completed" },
        { id: "3", content: "active task", status: "in_progress" },
        { id: "4", content: "dropped task", status: "cancelled" },
      ],
    });
    expect(progress.completed).toBe(1);
    expect(progress.activeTotal).toBe(3);
    expect(progress.cancelled).toBe(1);
    expect(progress.activeItem?.id).toBe("3");
  });

  it("falls back to first pending item when none is in_progress", () => {
    const progress = computeTodoProgress({
      revision: 1,
      items: [
        { id: "1", content: "done", status: "completed" },
        { id: "2", content: "next up", status: "pending" },
      ],
    });
    expect(progress.activeItem?.id).toBe("2");
  });
});

import { describe, expect, it } from "vitest";
import {
  loadStoredDrafts,
  sanitizeDraftsForStorage,
  saveStoredDrafts,
} from "./draftStorage";

function createMemoryStorage() {
  const map = new Map<string, string>();
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
    removeItem: (key: string) => {
      map.delete(key);
    },
  };
}

describe("draftStorage", () => {
  it("persists non-empty drafts and removes storage when cleared", () => {
    const storage = createMemoryStorage();
    saveStoredDrafts(
      { "s-1": "hello draft", "s-2": "   ", __welcome__: "new idea" },
      storage,
    );
    expect(loadStoredDrafts(storage)).toEqual({
      "s-1": "hello draft",
      __welcome__: "new idea",
    });

    saveStoredDrafts({ "s-1": "" }, storage);
    expect(loadStoredDrafts(storage)).toEqual({});
  });

  it("handles malformed JSON gracefully", () => {
    const storage = createMemoryStorage();
    storage.setItem("harness-chat-drafts-v1", "{not-json");
    expect(loadStoredDrafts(storage)).toEqual({});
  });

  it("bounds stored draft count and length", () => {
    const many: Record<string, string> = {};
    for (let i = 0; i < 40; i += 1) {
      many[`s-${i}`] = `draft ${i}`;
    }
    const sanitized = sanitizeDraftsForStorage(many);
    expect(Object.keys(sanitized)).toHaveLength(30);
    expect(sanitized["s-39"]).toBe("draft 39");
  });
});

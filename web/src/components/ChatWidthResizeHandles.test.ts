import { describe, expect, it } from "vitest";
import { clampChatWidth } from "./ChatWidthResizeHandles";

describe("clampChatWidth", () => {
  it("keeps the chat column within the default width bounds", () => {
    expect(clampChatWidth(100)).toBe(560);
    expect(clampChatWidth(919.6)).toBe(920);
    expect(clampChatWidth(5000)).toBe(1360);
  });

  it("respects a tighter viewport limit", () => {
    expect(clampChatWidth(1000, 820)).toBe(820);
    expect(clampChatWidth(700, 820)).toBe(700);
  });
});

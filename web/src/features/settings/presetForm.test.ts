import { describe, expect, it } from "vitest";
import {
  isValidPresetId,
  PRESET_ID_MAX_LENGTH,
  suggestDuplicatePresetId,
} from "./presetForm";

describe("preset form helpers", () => {
  it("validates preset ids with the backend rules", () => {
    expect(isValidPresetId("standard")).toBe(true);
    expect(isValidPresetId("my-preset_2")).toBe(true);
    expect(isValidPresetId("A")).toBe(true);
    expect(isValidPresetId("a".repeat(32))).toBe(true);
    expect(isValidPresetId("a".repeat(33))).toBe(false);
    expect(isValidPresetId("")).toBe(false);
    expect(isValidPresetId("-leading")).toBe(false);
    expect(isValidPresetId("_leading")).toBe(false);
    expect(isValidPresetId("has space")).toBe(false);
    expect(isValidPresetId("dot.id")).toBe(false);
    expect(isValidPresetId("中文")).toBe(false);
  });

  it("suggests <source>-custom and avoids collisions", () => {
    expect(suggestDuplicatePresetId("standard", [])).toBe("standard-custom");
    expect(suggestDuplicatePresetId("standard", ["standard", "minimal"])).toBe(
      "standard-custom",
    );
    expect(
      suggestDuplicatePresetId("standard", ["standard", "standard-custom"]),
    ).toBe("standard-custom-2");
    expect(
      suggestDuplicatePresetId("standard", [
        "standard-custom",
        "standard-custom-2",
      ]),
    ).toBe("standard-custom-3");
  });

  it("keeps suggestions valid and within the 32-character limit", () => {
    const longSource = "a".repeat(32);
    const first = suggestDuplicatePresetId(longSource, []);
    expect(isValidPresetId(first)).toBe(true);
    expect(first.length).toBeLessThanOrEqual(PRESET_ID_MAX_LENGTH);
    expect(first.endsWith("-custom")).toBe(true);

    const second = suggestDuplicatePresetId(longSource, [first]);
    expect(isValidPresetId(second)).toBe(true);
    expect(second.length).toBeLessThanOrEqual(PRESET_ID_MAX_LENGTH);
    expect(second).not.toBe(first);

    const third = suggestDuplicatePresetId(longSource, [first, second]);
    expect(isValidPresetId(third)).toBe(true);
    expect(third.length).toBeLessThanOrEqual(PRESET_ID_MAX_LENGTH);

    const odd = suggestDuplicatePresetId("weird id!", []);
    expect(isValidPresetId(odd)).toBe(true);
    const empty = suggestDuplicatePresetId("!!", []);
    expect(isValidPresetId(empty)).toBe(true);
  });
});

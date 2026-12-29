import { describe, expect, it } from "vitest";
import type { PresetInfo } from "../../api/types";
import {
  countSessionOverrides,
  findPreset,
  resolveDefaultPresetId,
  resolvePresetLabel,
} from "./presets";

const minimal: PresetInfo = {
  id: "minimal",
  name: "Minimal",
  description: "Files only",
  tools: ["read", "write", "edit"],
  system_prompt: "You are a helpful software engineer assistant.",
  builtin: true,
};

const standard: PresetInfo = {
  id: "standard",
  name: "Standard",
  description: "Full toolset",
  tools: ["current_time", "read", "write", "edit"],
  system_prompt: null,
  builtin: true,
};

describe("preset selection helpers", () => {
  it("defaults to standard regardless of order, else the first preset, else empty", () => {
    expect(resolveDefaultPresetId([minimal, standard])).toBe("standard");
    expect(resolveDefaultPresetId([standard, minimal])).toBe("standard");
    expect(resolveDefaultPresetId([minimal])).toBe("minimal");
    expect(resolveDefaultPresetId([])).toBe("");
  });

  it("finds presets and falls back to raw ids for display labels", () => {
    expect(findPreset([minimal, standard], "minimal")).toEqual(minimal);
    expect(findPreset([minimal, standard], "missing")).toBeUndefined();
    expect(findPreset([minimal, standard], undefined)).toBeUndefined();
    expect(resolvePresetLabel([minimal, standard], "standard")).toBe(
      "Standard",
    );
    expect(resolvePresetLabel([minimal, standard], "custom")).toBe("custom");
    expect(resolvePresetLabel([minimal, standard], undefined)).toBe("");
  });

  it("counts non-blank session overrides accurately", () => {
    expect(countSessionOverrides("", "")).toBe(0);
    expect(countSessionOverrides("   ", "\n\t")).toBe(0);
    expect(countSessionOverrides("/tmp/repo", "")).toBe(1);
    expect(countSessionOverrides("", "Be concise.")).toBe(1);
    expect(countSessionOverrides("/tmp/repo", "Be concise.")).toBe(2);
  });
});

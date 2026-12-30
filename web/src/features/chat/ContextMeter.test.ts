import { describe, expect, it } from "vitest";
import {
  formatTokenCompact,
  getContextRatio,
  getMeterTone,
  resolveContextUsageForModel,
} from "./ContextMeter";

describe("ContextMeter helpers", () => {
  it("computes ratio including overflow without clamping", () => {
    expect(getContextRatio(null, 128000)).toBeNull();
    expect(getContextRatio(8400, null)).toBeNull();
    expect(getContextRatio(8400, 0)).toBeNull();
    expect(getContextRatio(8400, 128000)).toBeCloseTo(0.065625);
    expect(getContextRatio(131840, 128000)).toBeCloseTo(1.03);
  });

  it("maps ratio thresholds to expected tones", () => {
    expect(getMeterTone(null)).toBe("unknown");
    expect(getMeterTone(0.25)).toBe("normal");
    expect(getMeterTone(0.65)).toBe("attention");
    expect(getMeterTone(0.85)).toBe("warning");
    expect(getMeterTone(0.95)).toBe("danger");
    expect(getMeterTone(1.03)).toBe("danger");
  });

  it("rejects stale usage when the selected model changes", () => {
    const last = {
      turn_id: "turn-1",
      provider_id: "openai",
      model_id: "model-a",
      usage: {
        prompt_tokens: 8000,
        completion_tokens: 400,
        total_tokens: 8400,
        cached_tokens: 0,
        cache_creation_tokens: 0,
        reasoning_tokens: 0,
      },
    };
    expect(resolveContextUsageForModel(last, "openai", "model-a")).toEqual(
      last.usage,
    );
    expect(resolveContextUsageForModel(last, "openai", "model-b")).toBeNull();
    expect(resolveContextUsageForModel(last, "other", "model-a")).toBeNull();
    expect(resolveContextUsageForModel(null, "openai", "model-a")).toBeNull();
  });

  it("formats compact token counts cleanly", () => {
    expect(formatTokenCompact(500)).toBe("500");
    expect(formatTokenCompact(8400)).toBe("8.4K");
    expect(formatTokenCompact(128000)).toBe("128K");
    expect(formatTokenCompact(1000000)).toBe("1M");
  });
});

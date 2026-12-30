import { describe, expect, it } from "vitest";
import { computeUsageBreakdown, formatCacheHitRate } from "./usageDetails";

describe("computeUsageBreakdown", () => {
  it("splits prompt tokens into cache hit, cache write, and uncached input", () => {
    const breakdown = computeUsageBreakdown({
      prompt_tokens: 100_000,
      completion_tokens: 2_000,
      total_tokens: 102_000,
      cached_tokens: 98_100,
      cache_creation_tokens: 1_000,
      reasoning_tokens: 500,
    });

    expect(breakdown.cacheHitRate).toBeCloseTo(0.981);
    expect(formatCacheHitRate(breakdown.cacheHitRate)).toBe("98.1%");
    expect(breakdown.uncachedInputTokens).toBe(900);
    expect(breakdown.cachedTokens).toBe(98_100);
    expect(breakdown.cacheCreationTokens).toBe(1_000);
    expect(breakdown.reasoningTokens).toBe(500);
    expect(breakdown.completionTokens).toBe(2_000);
    expect(breakdown.totalTokens).toBe(102_000);
  });

  it("defaults zero detail counters without inventing cache usage", () => {
    const breakdown = computeUsageBreakdown({
      prompt_tokens: 1_200,
      completion_tokens: 300,
      total_tokens: 1_500,
      cached_tokens: 0,
      cache_creation_tokens: 0,
      reasoning_tokens: 0,
    });

    expect(breakdown.cacheHitRate).toBe(0);
    expect(formatCacheHitRate(breakdown.cacheHitRate)).toBe("0.0%");
    expect(breakdown.uncachedInputTokens).toBe(1_200);
    expect(breakdown.cachedTokens).toBe(0);
    expect(breakdown.cacheCreationTokens).toBe(0);
    expect(breakdown.reasoningTokens).toBe(0);
  });

  it("reports an unknown cache hit rate without prompt tokens", () => {
    const breakdown = computeUsageBreakdown({
      prompt_tokens: 0,
      completion_tokens: 10,
      total_tokens: 10,
      cached_tokens: 0,
      cache_creation_tokens: 0,
      reasoning_tokens: 4,
    });

    expect(breakdown.cacheHitRate).toBeNull();
    expect(formatCacheHitRate(breakdown.cacheHitRate)).toBe("—");
    expect(breakdown.uncachedInputTokens).toBe(0);
    expect(breakdown.reasoningTokens).toBe(4);
  });

  it("never reports negative uncached input when cache counters exceed the prompt", () => {
    const breakdown = computeUsageBreakdown({
      prompt_tokens: 500,
      completion_tokens: 20,
      total_tokens: 520,
      cached_tokens: 400,
      cache_creation_tokens: 200,
      reasoning_tokens: 0,
    });

    expect(breakdown.cacheHitRate).toBeCloseTo(0.8);
    expect(breakdown.uncachedInputTokens).toBe(0);
  });
});

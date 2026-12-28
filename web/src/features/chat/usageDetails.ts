import type { TokenUsage } from "../../api/types";

/** UI-ready breakdown of cumulative token usage. */
export interface UsageBreakdown {
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
  cachedTokens: number;
  cacheCreationTokens: number;
  reasoningTokens: number;
  /** Prompt tokens neither read from nor written to the provider cache. */
  uncachedInputTokens: number;
  /**
   * `cached_tokens / prompt_tokens`, or `null` when no prompt tokens were
   * reported (the ratio is undefined, not zero).
   */
  cacheHitRate: number | null;
}

/**
 * Derives cache/input details from a `TokenUsage`. Detail counters absent
 * from older payloads default to 0; they are never back-filled with guesses.
 */
export function computeUsageBreakdown(usage: TokenUsage): UsageBreakdown {
  const promptTokens = usage.prompt_tokens ?? 0;
  const cachedTokens = usage.cached_tokens ?? 0;
  const cacheCreationTokens = usage.cache_creation_tokens ?? 0;
  return {
    promptTokens,
    completionTokens: usage.completion_tokens ?? 0,
    totalTokens: usage.total_tokens ?? 0,
    cachedTokens,
    cacheCreationTokens,
    reasoningTokens: usage.reasoning_tokens ?? 0,
    uncachedInputTokens: Math.max(
      promptTokens - cachedTokens - cacheCreationTokens,
      0,
    ),
    cacheHitRate: promptTokens > 0 ? cachedTokens / promptTokens : null,
  };
}

/** Formats a cache hit ratio as a one-decimal percentage, or "—" if unknown. */
export function formatCacheHitRate(rate: number | null): string {
  if (rate === null || !Number.isFinite(rate)) return "—";
  return `${(rate * 100).toFixed(1)}%`;
}

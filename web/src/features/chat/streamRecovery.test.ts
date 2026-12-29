import { describe, expect, it } from "vitest";
import {
  canAttemptReconnect,
  computeReconnectDelayMs,
  isParseErrorCircuitOpen,
  MAX_CONSECUTIVE_PARSE_ERRORS,
  MAX_RECONNECT_ATTEMPTS,
} from "./streamRecovery";

describe("streamRecovery", () => {
  it("computes capped exponential backoff delays", () => {
    expect(computeReconnectDelayMs(0)).toBe(1_000);
    expect(computeReconnectDelayMs(1)).toBe(2_000);
    expect(computeReconnectDelayMs(2)).toBe(4_000);
    expect(computeReconnectDelayMs(3)).toBe(8_000);
    expect(computeReconnectDelayMs(4)).toBe(15_000);
    expect(computeReconnectDelayMs(10)).toBe(15_000);
  });

  it("enforces reconnect attempt and parse-error circuit breaker bounds", () => {
    expect(canAttemptReconnect(0)).toBe(true);
    expect(canAttemptReconnect(MAX_RECONNECT_ATTEMPTS - 1)).toBe(true);
    expect(canAttemptReconnect(MAX_RECONNECT_ATTEMPTS)).toBe(false);

    expect(isParseErrorCircuitOpen(0)).toBe(false);
    expect(isParseErrorCircuitOpen(MAX_CONSECUTIVE_PARSE_ERRORS)).toBe(false);
    expect(isParseErrorCircuitOpen(MAX_CONSECUTIVE_PARSE_ERRORS + 1)).toBe(true);
  });
});

/**
 * Pure recovery policy for SSE disconnects and malformed-frame circuit breaking.
 */

export const MAX_RECONNECT_ATTEMPTS = 5;
export const MAX_CONSECUTIVE_PARSE_ERRORS = 3;
export const BASE_RECONNECT_DELAY_MS = 1_000;
export const MAX_RECONNECT_DELAY_MS = 15_000;

/**
 * Exponential backoff delay for consecutive `EventSource.CLOSED` recoveries:
 * 1s, 2s, 4s, 8s, 15s (capped).
 */
export function computeReconnectDelayMs(attempt: number): number {
  const clamped = Math.max(0, Math.floor(attempt));
  return Math.min(
    BASE_RECONNECT_DELAY_MS * 2 ** clamped,
    MAX_RECONNECT_DELAY_MS,
  );
}

/**
 * Returns whether another automatic reconnect attempt is allowed after
 * `previousAttempts` consecutive failures.
 */
export function canAttemptReconnect(previousAttempts: number): boolean {
  return previousAttempts < MAX_RECONNECT_ATTEMPTS;
}

/**
 * Returns whether the consecutive parse-error streak has tripped the circuit
 * breaker and automatic resync should stop.
 */
export function isParseErrorCircuitOpen(consecutiveErrors: number): boolean {
  return consecutiveErrors > MAX_CONSECUTIVE_PARSE_ERRORS;
}

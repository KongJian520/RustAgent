import { useEffect, useRef, useState } from "react";

/**
 * Formats an elapsed duration in milliseconds as a concise tabular string
 * (`0.4s`, `12.3s`, `1m 08s`).
 */
export function formatElapsedMs(ms: number): string {
  const clamped = Math.max(0, ms);
  if (clamped < 60_000) {
    return `${(clamped / 1000).toFixed(1)}s`;
  }
  const totalSeconds = Math.floor(clamped / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}m ${String(seconds).padStart(2, "0")}s`;
}

/**
 * Tracks real elapsed time while `active` is true and freezes the final
 * duration when `active` transitions to false. Returns `null` if `active` was
 * never true (so historical persisted items never display fabricated times).
 */
export function useElapsedTimer(active: boolean): number | null {
  const startedAtRef = useRef<number | null>(active ? Date.now() : null);
  const [elapsedMs, setElapsedMs] = useState<number | null>(active ? 0 : null);

  useEffect(() => {
    if (!active) {
      if (startedAtRef.current !== null) {
        setElapsedMs(Date.now() - startedAtRef.current);
      }
      return;
    }

    if (startedAtRef.current === null) {
      startedAtRef.current = Date.now();
    }
    const tick = () => {
      if (startedAtRef.current !== null) {
        setElapsedMs(Date.now() - startedAtRef.current);
      }
    };
    tick();
    const timer = window.setInterval(tick, 100);
    return () => window.clearInterval(timer);
  }, [active]);

  return elapsedMs;
}

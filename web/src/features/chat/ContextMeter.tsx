import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AnimatePresence, motion } from "motion/react";
import type { ContextUsage, TokenUsage } from "../../api/types";

export type MeterTone = "unknown" | "normal" | "attention" | "warning" | "danger";

export function getContextRatio(
  usedTokens: number | null,
  contextWindow: number | null,
): number | null {
  if (
    usedTokens === null ||
    contextWindow === null ||
    contextWindow <= 0
  ) {
    return null;
  }
  return usedTokens / contextWindow;
}

export function getMeterTone(ratio: number | null): MeterTone {
  if (ratio === null) return "unknown";
  if (ratio >= 0.95) return "danger";
  if (ratio >= 0.8) return "warning";
  if (ratio >= 0.6) return "attention";
  return "normal";
}

/**
 * Returns the observed context usage only when it matches the currently
 * selected `(providerId, modelId)`. Switching models resets context display
 * until a call completes on the newly selected model.
 */
export function resolveContextUsageForModel(
  lastContext: ContextUsage | null,
  selectedProviderId: string,
  selectedModelId: string,
): TokenUsage | null {
  if (!lastContext) return null;
  if (
    lastContext.provider_id !== selectedProviderId ||
    lastContext.model_id !== selectedModelId
  ) {
    return null;
  }
  return lastContext.usage;
}

export function formatTokenCompact(value: number): string {
  if (value >= 1_000_000) {
    const m = value / 1_000_000;
    return Number.isInteger(m) ? `${m}M` : `${m.toFixed(1)}M`;
  }
  if (value >= 1_000) {
    const k = value / 1_000;
    return Number.isInteger(k) ? `${k}K` : `${k.toFixed(1)}K`;
  }
  return String(value);
}

const TONE_COLOR: Record<MeterTone, string> = {
  unknown: "var(--text-muted)",
  normal: "var(--status-run)",
  attention: "var(--accent-warm)",
  warning: "var(--status-wait)",
  danger: "#dc2626",
};

export interface ContextMeterProps {
  usedTokens: number | null;
  contextWindow: number | null;
  lastCallUsage: TokenUsage | null;
  sessionTotalUsage: TokenUsage;
}

export function ContextMeter({
  usedTokens,
  contextWindow,
  lastCallUsage,
  sessionTotalUsage,
}: ContextMeterProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: MouseEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(event.target as Node)
      ) {
        setOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const ratio = getContextRatio(usedTokens, contextWindow);
  const tone = getMeterTone(ratio);
  const color = TONE_COLOR[tone];
  const progress = ratio === null ? 0 : Math.min(ratio, 1);

  const percentLabel =
    ratio === null
      ? "—"
      : ratio >= 1
        ? `${Math.round(ratio * 100)}%`
        : `${(ratio * 100).toFixed(1)}%`;

  const compactSummary =
    usedTokens !== null && contextWindow !== null
      ? `${formatTokenCompact(usedTokens)} / ${formatTokenCompact(contextWindow)}`
      : contextWindow !== null
        ? `— / ${formatTokenCompact(contextWindow)}`
        : usedTokens !== null
          ? formatTokenCompact(usedTokens)
          : "—";

  // Small 14px circular SVG ring
  const radius = 5.5;
  const circumference = 2 * Math.PI * radius;
  const dashOffset = circumference * (1 - progress);

  return (
    <div ref={containerRef} className="relative">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="ghost-icon-btn inline-flex h-8 items-center gap-1.5 rounded-lg px-2 font-mono text-[11.5px]"
        style={{ color: tone === "danger" || tone === "warning" ? color : "var(--text-muted)" }}
        title={t("contextUsageTitle")}
      >
        <svg
          width="14"
          height="14"
          viewBox="0 0 14 14"
          className="-rotate-90 shrink-0"
          aria-hidden="true"
        >
          <circle
            cx="7"
            cy="7"
            r={radius}
            fill="none"
            stroke="var(--border-strong)"
            strokeWidth="1.6"
          />
          {ratio !== null && (
            <circle
              cx="7"
              cy="7"
              r={radius}
              fill="none"
              stroke={color}
              strokeWidth="1.6"
              strokeLinecap="round"
              strokeDasharray={circumference}
              strokeDashoffset={dashOffset}
            />
          )}
        </svg>
        <span className="tabular-nums">{percentLabel}</span>
      </button>

      <AnimatePresence>
        {open && (
          <motion.div
            initial={{ opacity: 0, y: 6, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 4, scale: 0.97 }}
            transition={{ type: "spring", stiffness: 460, damping: 32 }}
            className="popover-surface absolute bottom-full left-0 z-50 mb-2 w-[250px] space-y-2.5 rounded-xl p-3 text-[11.5px]"
          >
            <div className="space-y-1.5">
              <div className="flex items-center justify-between">
                <span
                  className="font-medium"
                  style={{ color: "var(--text-primary)" }}
                >
                  {t("contextUsageTitle")}
                </span>
                <span className="font-mono tabular-nums" style={{ color }}>
                  {percentLabel}
                </span>
              </div>
              <div
                className="h-1.5 w-full overflow-hidden rounded-full"
                style={{ background: "var(--bg-subtle)" }}
              >
                <div
                  className="h-full rounded-full transition-all duration-200"
                  style={{
                    width: `${progress * 100}%`,
                    background: color,
                  }}
                />
              </div>
              <div
                className="font-mono text-[11px] tabular-nums"
                style={{ color: "var(--text-muted)" }}
              >
                {usedTokens !== null && contextWindow !== null
                  ? `${usedTokens.toLocaleString()} / ${contextWindow.toLocaleString()} tokens`
                  : `${compactSummary} tokens`}
              </div>
            </div>

            <div
              className="space-y-1 border-t pt-2"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div
                className="text-[10.5px] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                {t("lastModelCall")}
              </div>
              <div className="flex justify-between font-mono tabular-nums">
                <span style={{ color: "var(--text-muted)" }}>Input</span>
                <span style={{ color: "var(--text-primary)" }}>
                  {lastCallUsage
                    ? lastCallUsage.prompt_tokens.toLocaleString()
                    : "—"}
                </span>
              </div>
              <div className="flex justify-between font-mono tabular-nums">
                <span style={{ color: "var(--text-muted)" }}>Output</span>
                <span style={{ color: "var(--text-primary)" }}>
                  {lastCallUsage
                    ? lastCallUsage.completion_tokens.toLocaleString()
                    : "—"}
                </span>
              </div>
            </div>

            <div
              className="space-y-1 border-t pt-2"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div
                className="text-[10.5px] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                {t("sessionTotalUsage")}
              </div>
              <div className="flex justify-between font-mono tabular-nums">
                <span style={{ color: "var(--text-muted)" }}>Input</span>
                <span style={{ color: "var(--text-primary)" }}>
                  {sessionTotalUsage.prompt_tokens.toLocaleString()}
                </span>
              </div>
              <div className="flex justify-between font-mono tabular-nums">
                <span style={{ color: "var(--text-muted)" }}>Output</span>
                <span style={{ color: "var(--text-primary)" }}>
                  {sessionTotalUsage.completion_tokens.toLocaleString()}
                </span>
              </div>
              <div className="flex justify-between font-mono font-medium tabular-nums">
                <span style={{ color: "var(--text-muted)" }}>Total</span>
                <span style={{ color: "var(--text-primary)" }}>
                  {sessionTotalUsage.total_tokens.toLocaleString()}
                </span>
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

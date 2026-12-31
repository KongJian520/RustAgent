import { useTranslation } from "react-i18next";
import { Slider } from "@base-ui/react/slider";
import { Brain } from "lucide-react";
import type { ReasoningEffort } from "../../api/types";

export type ReasoningEffortChoice = "default" | ReasoningEffort;

export const REASONING_EFFORT_STOPS = [
  {
    value: "default",
    labelKey: "reasoningEffortDefault",
    shortKey: "reasoningEffortShortDefault",
  },
  {
    value: "none",
    labelKey: "reasoningEffortNone",
    shortKey: "reasoningEffortShortNone",
  },
  {
    value: "low",
    labelKey: "reasoningEffortLow",
    shortKey: "reasoningEffortShortLow",
  },
  {
    value: "medium",
    labelKey: "reasoningEffortMedium",
    shortKey: "reasoningEffortShortMedium",
  },
  {
    value: "high",
    labelKey: "reasoningEffortHigh",
    shortKey: "reasoningEffortShortHigh",
  },
  {
    value: "xhigh",
    labelKey: "reasoningEffortXhigh",
    shortKey: "reasoningEffortShortXhigh",
  },
] as const;

export function getReasoningEffortShortKey(value: ReasoningEffortChoice) {
  return (
    REASONING_EFFORT_STOPS.find((item) => item.value === value)?.shortKey ??
    "reasoningEffortShortDefault"
  );
}

interface ReasoningEffortSliderProps {
  value: ReasoningEffortChoice;
  disabled?: boolean;
  onChange: (value: ReasoningEffortChoice) => void;
}

/**
 * Discrete Codex / assistant-ui style reasoning-effort slider built with
 * Base UI Slider, embedded inside the ModelSelector popup.
 */
export function ReasoningEffortSlider({
  value,
  disabled = false,
  onChange,
}: ReasoningEffortSliderProps) {
  const { t } = useTranslation();
  const currentIndex = Math.max(
    0,
    REASONING_EFFORT_STOPS.findIndex((item) => item.value === value),
  );
  const active =
    REASONING_EFFORT_STOPS[currentIndex] ?? REASONING_EFFORT_STOPS[0];
  const isCustom = value !== "default";
  const maxIndex = REASONING_EFFORT_STOPS.length - 1;

  return (
    <div className="px-1.5 pb-1 pt-2">
      <div className="mb-1.5 flex items-center justify-between gap-2 text-[11.5px]">
        <span
          className="inline-flex items-center gap-1.5 font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          <Brain
            className="h-3.5 w-3.5 shrink-0"
            style={{
              color: isCustom ? "var(--accent-warm)" : "var(--text-muted)",
            }}
          />
          <span>{t("reasoningEffortTitle")}</span>
        </span>
        <span
          className="font-medium"
          style={{
            color: isCustom ? "var(--accent-warm)" : "var(--text-muted)",
          }}
        >
          {t(active.labelKey)}
        </span>
      </div>

      <Slider.Root
        min={0}
        max={maxIndex}
        step={1}
        value={currentIndex}
        disabled={disabled}
        aria-label={t("reasoningEffortAria")}
        onValueChange={(nextValue) => {
          const idx = Array.isArray(nextValue) ? nextValue[0] : nextValue;
          const stop = REASONING_EFFORT_STOPS[idx];
          if (stop && stop.value !== value) {
            onChange(stop.value);
          }
        }}
        className="w-full"
      >
        <Slider.Control className="flex w-full cursor-pointer touch-none select-none items-center py-2 data-[disabled]:cursor-not-allowed data-[disabled]:opacity-45">
          <Slider.Track
            className="relative h-1.5 w-full rounded-full"
            style={{ background: "var(--bg-subtle)" }}
          >
            <Slider.Indicator
              className="h-full rounded-full transition-colors"
              style={{
                background: isCustom
                  ? "var(--accent-warm)"
                  : "var(--border-strong)",
              }}
            />
            {REASONING_EFFORT_STOPS.map((stop, idx) => {
              const pct = (idx / maxIndex) * 100;
              const passed = idx <= currentIndex;
              return (
                <span
                  key={stop.value}
                  aria-hidden="true"
                  className="pointer-events-none absolute top-1/2 h-1.5 w-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full"
                  style={{
                    left: `${pct}%`,
                    background: passed
                      ? isCustom
                        ? "var(--accent-warm)"
                        : "var(--border-strong)"
                      : "var(--border-hairline)",
                  }}
                />
              );
            })}
            <Slider.Thumb
              onKeyDown={(event) => {
                if (
                  event.key === "ArrowLeft" ||
                  event.key === "ArrowRight" ||
                  event.key === "Home" ||
                  event.key === "End"
                ) {
                  event.stopPropagation();
                }
              }}
              className="h-3.5 w-3.5 rounded-full border-2 shadow-sm outline-none transition-transform hover:scale-110 focus-visible:ring-2 focus-visible:ring-[color:var(--accent-warm)]"
              style={{
                background: "var(--bg-surface)",
                borderColor: isCustom
                  ? "var(--accent-warm)"
                  : "var(--text-secondary)",
              }}
            />
          </Slider.Track>
        </Slider.Control>
      </Slider.Root>

      <div className="mt-0.5 grid grid-cols-6 gap-0.5">
        {REASONING_EFFORT_STOPS.map((stop) => {
          const selected = stop.value === value;
          return (
            <button
              key={stop.value}
              type="button"
              disabled={disabled}
              onClick={() => onChange(stop.value)}
              className="rounded px-0.5 py-0.5 text-center text-[10.5px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-45"
              style={{
                color: selected
                  ? isCustom
                    ? "var(--accent-warm)"
                    : "var(--text-primary)"
                  : "var(--text-muted)",
                fontWeight: selected ? 600 : 400,
              }}
            >
              {t(stop.shortKey)}
            </button>
          );
        })}
      </div>
    </div>
  );
}

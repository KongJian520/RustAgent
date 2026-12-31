import { useTranslation } from "react-i18next";
import { Slider } from "@base-ui/react/slider";
import { Switch } from "@base-ui/react/switch";
import { Brain } from "lucide-react";
import type { ReasoningEffort } from "../../api/types";

export type ReasoningEffortChoice = "default" | ReasoningEffort;

export const REASONING_EFFORT_STOPS = [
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
  if (value === "default") return "reasoningEffortShortDefault";
  return (
    REASONING_EFFORT_STOPS.find((item) => item.value === value)?.shortKey ??
    "reasoningEffortShortDefault"
  );
}

/**
 * Resolves the initial slider value when the user toggles custom reasoning
 * effort ON: prefers the configured default effort, falling back to `"high"`.
 */
export function resolveInitialCustomEffort(
  defaultEffort?: ReasoningEffort | null,
): ReasoningEffort {
  return defaultEffort ?? "high";
}

interface ReasoningEffortSliderProps {
  value: ReasoningEffortChoice;
  defaultEffort?: ReasoningEffort | null;
  disabled?: boolean;
  onChange: (value: ReasoningEffortChoice) => void;
}

/**
 * Switch-gated Codex / assistant-ui style reasoning-effort slider built with
 * Base UI Switch + Slider, embedded inside the ModelSelector popup.
 */
export function ReasoningEffortSlider({
  value,
  defaultEffort = null,
  disabled = false,
  onChange,
}: ReasoningEffortSliderProps) {
  const { t } = useTranslation();
  const isCustom = value !== "default";
  const effectiveEffort: ReasoningEffort = isCustom
    ? value
    : resolveInitialCustomEffort(defaultEffort);
  const currentIndex = Math.max(
    0,
    REASONING_EFFORT_STOPS.findIndex((item) => item.value === effectiveEffort),
  );
  const active =
    REASONING_EFFORT_STOPS[currentIndex] ?? REASONING_EFFORT_STOPS[3];
  const maxIndex = REASONING_EFFORT_STOPS.length - 1;

  return (
    <div className="px-1.5 pb-1 pt-2">
      <div className="flex items-center justify-between gap-2 text-[11.5px]">
        <span
          className="inline-flex min-w-0 items-center gap-1.5 font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          <Brain
            className="h-3.5 w-3.5 shrink-0"
            style={{
              color: isCustom ? "var(--accent-warm)" : "var(--text-muted)",
            }}
          />
          <span className="truncate">{t("reasoningEffortTitle")}</span>
          <span
            className="truncate text-[11px] font-normal"
            style={{
              color: isCustom ? "var(--accent-warm)" : "var(--text-muted)",
            }}
          >
            ·{" "}
            {isCustom
              ? t(active.labelKey)
              : defaultEffort
                ? t(getReasoningEffortShortKey(defaultEffort))
                : t("reasoningEffortShortDefault")}
          </span>
        </span>

        <div className="flex shrink-0 items-center gap-1.5">
          <span
            className="text-[11px]"
            style={{ color: "var(--text-muted)" }}
          >
            {t("reasoningEffortCustomToggle")}
          </span>
          <Switch.Root
            checked={isCustom}
            disabled={disabled}
            aria-label={t("reasoningEffortCustomToggle")}
            onCheckedChange={(checked) => {
              onChange(
                checked ? resolveInitialCustomEffort(defaultEffort) : "default",
              );
            }}
            className="relative inline-flex h-[18px] w-8 shrink-0 cursor-pointer items-center rounded-full border p-0.5 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--accent-warm)] disabled:cursor-not-allowed disabled:opacity-45"
            style={{
              background: isCustom
                ? "var(--accent-warm)"
                : "var(--bg-subtle)",
              borderColor: isCustom
                ? "var(--accent-warm)"
                : "var(--border-strong)",
            }}
          >
            <Switch.Thumb
              className="block h-3 w-3 rounded-full shadow-sm transition-transform duration-150"
              style={{
                background: "var(--bg-surface)",
                transform: isCustom ? "translateX(14px)" : "translateX(0px)",
              }}
            />
          </Switch.Root>
        </div>
      </div>

      <div
        aria-hidden={!isCustom}
        className="grid transition-[grid-template-rows,opacity] duration-200 ease-out"
        style={{
          gridTemplateRows: isCustom ? "1fr" : "0fr",
          opacity: isCustom ? 1 : 0,
        }}
      >
        <div className="overflow-hidden">
          <div className="pt-1.5">
            {/* Align track endpoints (0%..100%) with the centers of the 5 equal label columns (10%..90%) */}
            <div className="px-[10%]">
              <Slider.Root
                min={0}
                max={maxIndex}
                step={1}
                value={currentIndex}
                disabled={disabled || !isCustom}
                aria-label={t("reasoningEffortAria")}
                onValueChange={(nextValue) => {
                  const idx = Array.isArray(nextValue)
                    ? nextValue[0]
                    : nextValue;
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
                      className="h-full rounded-full transition-[width] duration-150 ease-out data-[dragging]:transition-none"
                      style={{ background: "var(--accent-warm)" }}
                    />
                    {REASONING_EFFORT_STOPS.map((stop, idx) => {
                      const pct = (idx / maxIndex) * 100;
                      const passed = idx <= currentIndex;
                      return (
                        <span
                          key={stop.value}
                          aria-hidden="true"
                          className="pointer-events-none absolute top-1/2 h-1.5 w-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full transition-colors duration-150"
                          style={{
                            left: `${pct}%`,
                            background: passed
                              ? "var(--accent-warm)"
                              : "var(--border-hairline)",
                          }}
                        />
                      );
                    })}
                    <Slider.Thumb
                      tabIndex={isCustom ? 0 : -1}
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
                      className="h-3.5 w-3.5 rounded-full border-2 shadow-sm outline-none transition-[inset-inline-start,left,transform] duration-150 ease-out hover:scale-110 focus-visible:ring-2 focus-visible:ring-[color:var(--accent-warm)] data-[dragging]:scale-110 data-[dragging]:transition-none"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--accent-warm)",
                      }}
                    />
                  </Slider.Track>
                </Slider.Control>
              </Slider.Root>
            </div>

            <div className="mt-0.5 grid grid-cols-5">
              {REASONING_EFFORT_STOPS.map((stop) => {
                const selected = stop.value === effectiveEffort;
                return (
                  <button
                    key={stop.value}
                    type="button"
                    tabIndex={isCustom ? 0 : -1}
                    disabled={disabled || !isCustom}
                    onClick={() => onChange(stop.value)}
                    className="rounded px-0.5 py-0.5 text-center text-[10.5px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-45"
                    style={{
                      color: selected
                        ? "var(--accent-warm)"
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
        </div>
      </div>
    </div>
  );
}

import { useTranslation } from "react-i18next";
import { Menu } from "@base-ui/react/menu";
import { Brain, Check, ChevronDown } from "lucide-react";
import type { ReasoningEffort } from "../../api/types";

export type ReasoningEffortChoice = "default" | ReasoningEffort;

interface ReasoningEffortSelectorProps {
  value: ReasoningEffortChoice;
  disabled?: boolean;
  onChange: (value: ReasoningEffortChoice) => void;
}

const EFFORT_OPTIONS = [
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

/**
 * Compact reasoning-effort selector for the composer toolbar, inspired by
 * assistant-ui `reasoning-effort` using Base UI Menu.
 */
export function ReasoningEffortSelector({
  value,
  disabled = false,
  onChange,
}: ReasoningEffortSelectorProps) {
  const { t } = useTranslation();
  const active =
    EFFORT_OPTIONS.find((item) => item.value === value) ?? EFFORT_OPTIONS[0];
  const isCustom = value !== "default";

  return (
    <Menu.Root>
      <Menu.Trigger
        disabled={disabled}
        aria-label={t("reasoningEffortAria")}
        title={t("reasoningEffortTitle")}
        className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-45"
        style={{
          color: isCustom ? "var(--text-primary)" : "var(--text-secondary)",
        }}
      >
        <Brain
          className="h-3.5 w-3.5 shrink-0"
          style={{
            color: isCustom ? "var(--accent-warm)" : "currentColor",
            opacity: isCustom ? 1 : 0.75,
          }}
        />
        <span>{t(active.shortKey)}</span>
        <ChevronDown className="h-3 w-3 shrink-0 opacity-60" />
      </Menu.Trigger>
      <Menu.Portal>
        <Menu.Positioner
          side="top"
          align="end"
          sideOffset={8}
          collisionAvoidance={{
            side: "flip",
            align: "shift",
            fallbackAxisSide: "none",
          }}
          className="z-[80]"
        >
          <Menu.Popup className="popover-surface min-w-[168px] rounded-xl p-1 outline-none">
            <div
              className="px-2.5 pb-1 pt-1.5 text-[11px] font-medium"
              style={{ color: "var(--text-muted)" }}
            >
              {t("reasoningEffortTitle")}
            </div>
            {EFFORT_OPTIONS.map((option) => {
              const selected = option.value === value;
              return (
                <Menu.Item
                  key={option.value}
                  onClick={() => onChange(option.value)}
                  className="flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                  style={{
                    color: selected
                      ? "var(--text-primary)"
                      : "var(--text-secondary)",
                  }}
                >
                  <span>{t(option.labelKey)}</span>
                  {selected && (
                    <Check
                      className="h-3.5 w-3.5 shrink-0"
                      style={{ color: "var(--status-run)" }}
                    />
                  )}
                </Menu.Item>
              );
            })}
          </Menu.Popup>
        </Menu.Positioner>
      </Menu.Portal>
    </Menu.Root>
  );
}

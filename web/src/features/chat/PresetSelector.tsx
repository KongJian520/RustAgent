import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Field } from "@base-ui/react/field";
import { Input } from "@base-ui/react/input";
import { Popover } from "@base-ui/react/popover";
import { Tooltip } from "@base-ui/react/tooltip";
import { AnimatePresence, motion } from "motion/react";
import { Check, ChevronDown, SlidersHorizontal, Sparkles } from "lucide-react";
import type { PresetInfo } from "../../api/types";
import { countSessionOverrides } from "./presets";

interface PresetSelectorProps {
  presets: PresetInfo[];
  selectedPresetId: string;
  workspaceRoot: string;
  systemPromptOverride: string;
  disabled?: boolean;
  onSelect: (presetId: string) => void;
  onWorkspaceRootChange: (value: string) => void;
  onSystemPromptOverrideChange: (value: string) => void;
}

export function PresetSelector({
  presets,
  selectedPresetId,
  workspaceRoot,
  systemPromptOverride,
  disabled = false,
  onSelect,
  onWorkspaceRootChange,
  onSystemPromptOverrideChange,
}: PresetSelectorProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [overridesOpen, setOverridesOpen] = useState(false);

  const activePreset = useMemo(
    () => presets.find((preset) => preset.id === selectedPresetId),
    [presets, selectedPresetId],
  );
  const selectedPresetPrompt = activePreset?.system_prompt?.trim() ?? "";
  const overrideCount = countSessionOverrides(
    workspaceRoot,
    systemPromptOverride,
  );
  const showOverridesExpanded = presets.length === 0 || overridesOpen;

  const handleResetOverrides = () => {
    onWorkspaceRootChange("");
    onSystemPromptOverrideChange("");
  };

  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Tooltip.Root>
        <Tooltip.Trigger
          aria-label={t("presetSelectorAria")}
          render={
            <Popover.Trigger
              disabled={disabled}
              className="inline-flex h-8 max-w-[260px] items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{ color: "var(--text-secondary)" }}
            />
          }
        >
          <Sparkles className="h-3.5 w-3.5 shrink-0 opacity-75" />
          <span className="truncate">
            {activePreset?.name ?? (selectedPresetId || t("presetNone"))}
          </span>
          {overrideCount > 0 && (
            <span
              className="inline-flex shrink-0 items-center rounded-full px-1.5 py-0.5 font-sans text-[10px] font-medium leading-none"
              style={{
                background:
                  "color-mix(in srgb, var(--accent-warm) 14%, transparent)",
                color: "var(--accent-warm)",
              }}
            >
              +{overrideCount}
            </span>
          )}
          <ChevronDown
            className="h-3 w-3 shrink-0 opacity-65 transition-transform duration-150"
            style={{
              transform: open ? "rotate(180deg)" : "rotate(0deg)",
            }}
          />
        </Tooltip.Trigger>
        <Tooltip.Portal>
          <Tooltip.Positioner sideOffset={6} className="z-[80]">
            <Tooltip.Popup className="popover-surface max-w-[280px] rounded-md px-2 py-1 text-[11px]">
              {activePreset?.description || t("presetSelectorTitle")}
            </Tooltip.Popup>
          </Tooltip.Positioner>
        </Tooltip.Portal>
      </Tooltip.Root>

      <Popover.Portal>
        <Popover.Positioner
          side="top"
          align="start"
          sideOffset={8}
          collisionPadding={12}
          collisionAvoidance={{
            side: "flip",
            align: "shift",
            fallbackAxisSide: "none",
          }}
          className="z-50"
        >
          <Popover.Popup className="popover-surface thin-scroll max-h-[min(var(--available-height),560px)] w-[360px] max-w-[88vw] origin-[var(--transform-origin)] overflow-y-auto rounded-xl p-2 outline-none transition-[opacity,transform] duration-150 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
            {presets.length > 0 && (
              <div className="thin-scroll max-h-[240px] space-y-1 overflow-y-auto">
                {presets.map((preset) => {
                  const isSelected = preset.id === selectedPresetId;
                  return (
                    <Button
                      key={preset.id}
                      type="button"
                      aria-pressed={isSelected}
                      onClick={() => onSelect(preset.id)}
                      className="flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left outline-none transition-colors hover:bg-[var(--bg-hover)]"
                      style={{
                        background: isSelected
                          ? "var(--bg-subtle)"
                          : "transparent",
                      }}
                    >
                      <span className="min-w-0 flex-1 space-y-1">
                        <span className="flex items-center gap-1.5">
                          <span
                            className="truncate text-[12.5px] font-medium"
                            style={{
                              color: isSelected
                                ? "var(--text-primary)"
                                : "var(--text-secondary)",
                            }}
                          >
                            {preset.name || preset.id}
                          </span>
                          <span
                            className="shrink-0 rounded px-1 py-0.5 font-mono text-[10px]"
                            style={{
                              background: "var(--bg-canvas)",
                              color: "var(--text-muted)",
                            }}
                          >
                            {preset.id}
                          </span>
                        </span>
                        {preset.description && (
                          <span
                            className="block text-[11px] leading-snug"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {preset.description}
                          </span>
                        )}
                        {preset.tools.length > 0 && (
                          <span className="flex flex-wrap gap-1 pt-0.5">
                            {preset.tools.map((tool) => (
                              <span
                                key={tool}
                                className="rounded px-1 py-0.5 font-mono text-[10px]"
                                style={{
                                  background: "var(--bg-subtle)",
                                  color: "var(--text-secondary)",
                                }}
                              >
                                {tool}
                              </span>
                            ))}
                          </span>
                        )}
                      </span>
                      {isSelected && (
                        <Check
                          className="mt-0.5 h-3.5 w-3.5 shrink-0"
                          style={{ color: "var(--status-run)" }}
                        />
                      )}
                    </Button>
                  );
                })}
              </div>
            )}

            <div
              className={
                presets.length > 0
                  ? "mt-2 overflow-hidden rounded-xl border transition-colors duration-150"
                  : "overflow-hidden rounded-xl border"
              }
              style={{
                borderColor: showOverridesExpanded
                  ? "var(--border-strong)"
                  : "var(--border-hairline)",
                background: showOverridesExpanded
                  ? "var(--bg-canvas)"
                  : "transparent",
              }}
            >
              {presets.length > 0 ? (
                <Button
                  type="button"
                  aria-expanded={overridesOpen}
                  onClick={() => setOverridesOpen((prev) => !prev)}
                  className="flex w-full items-center justify-between gap-2 px-2.5 py-2 text-left text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
                  style={{
                    color: showOverridesExpanded
                      ? "var(--text-primary)"
                      : "var(--text-secondary)",
                  }}
                >
                  <span className="flex min-w-0 items-center gap-1.5">
                    <SlidersHorizontal className="h-3.5 w-3.5 shrink-0 opacity-75" />
                    <span className="truncate">
                      {t("sessionOverridesToggle")}
                    </span>
                    {overrideCount > 0 && (
                      <span
                        className="shrink-0 rounded-full px-1.5 py-0.5 text-[10px] leading-none"
                        style={{
                          background:
                            "color-mix(in srgb, var(--accent-warm) 14%, transparent)",
                          color: "var(--accent-warm)",
                        }}
                      >
                        {t("sessionOverridesCount", { count: overrideCount })}
                      </span>
                    )}
                  </span>
                  <ChevronDown
                    className="h-3.5 w-3.5 shrink-0 opacity-65 transition-transform duration-200"
                    style={{
                      transform: overridesOpen
                        ? "rotate(180deg)"
                        : "rotate(0deg)",
                    }}
                  />
                </Button>
              ) : (
                <div
                  className="px-2.5 pb-1 pt-2 text-[11px] font-medium"
                  style={{ color: "var(--text-muted)" }}
                >
                  {t("sessionSetupTitle")}
                </div>
              )}

              <AnimatePresence initial={false}>
                {showOverridesExpanded && (
                  <motion.div
                    key="overrides-panel"
                    initial={{ height: 0, opacity: 0 }}
                    animate={{ height: "auto", opacity: 1 }}
                    exit={{ height: 0, opacity: 0 }}
                    transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
                    className="overflow-hidden"
                  >
                    <div
                      className="space-y-2.5 border-t px-2.5 pb-2.5 pt-2.5"
                      style={{ borderColor: "var(--border-hairline)" }}
                    >
                      <Field.Root
                        className="space-y-1 text-[11.5px] font-medium"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        <Field.Label>{t("workspaceRootLabel")}</Field.Label>
                        <Input
                          value={workspaceRoot}
                          onChange={(e) =>
                            onWorkspaceRootChange(e.target.value)
                          }
                          placeholder={t("workspaceRootPlaceholder")}
                          spellCheck={false}
                          autoComplete="off"
                          className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none placeholder:text-[var(--text-muted)] focus:border-[var(--accent-warm)]"
                          style={{
                            borderColor: "var(--border-strong)",
                            background: "var(--bg-surface)",
                            color: "var(--text-primary)",
                          }}
                        />
                        <Field.Description
                          className="block text-[11px] font-normal leading-relaxed"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {t("workspaceRootHint")}
                        </Field.Description>
                      </Field.Root>

                      <Field.Root
                        className="space-y-1 text-[11.5px] font-medium"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        <Field.Label>
                          {t("systemPromptOverrideLabel")}
                        </Field.Label>
                        <textarea
                          rows={2}
                          value={systemPromptOverride}
                          onChange={(e) =>
                            onSystemPromptOverrideChange(e.target.value)
                          }
                          placeholder={
                            selectedPresetPrompt ||
                            t("systemPromptOverridePlaceholder")
                          }
                          className="thin-scroll max-h-28 min-h-[52px] w-full resize-y rounded-lg border px-2.5 py-1.5 text-[12px] leading-relaxed outline-none placeholder:text-[var(--text-muted)] focus:border-[var(--accent-warm)]"
                          style={{
                            borderColor: "var(--border-strong)",
                            background: "var(--bg-surface)",
                            color: "var(--text-primary)",
                          }}
                        />
                        <Field.Description
                          className="block text-[11px] font-normal leading-relaxed"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {t("systemPromptOverrideHint")}
                        </Field.Description>
                      </Field.Root>

                      {overrideCount > 0 && (
                        <div className="flex justify-end">
                          <Button
                            type="button"
                            onClick={handleResetOverrides}
                            className="rounded-md px-2 py-0.5 text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {t("resetOverrides")}
                          </Button>
                        </div>
                      )}
                    </div>
                  </motion.div>
                )}
              </AnimatePresence>
            </div>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}

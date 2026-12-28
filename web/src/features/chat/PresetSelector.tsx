import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Popover } from "@base-ui/react/popover";
import { motion } from "motion/react";
import { Check, ChevronDown, Sparkles } from "lucide-react";
import type { PresetInfo } from "../../api/types";

interface PresetSelectorProps {
  presets: PresetInfo[];
  selectedPresetId: string;
  disabled?: boolean;
  onSelect: (presetId: string) => void;
}

export function PresetSelector({
  presets,
  selectedPresetId,
  disabled = false,
  onSelect,
}: PresetSelectorProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  const activePreset = useMemo(
    () => presets.find((preset) => preset.id === selectedPresetId),
    [presets, selectedPresetId],
  );

  if (presets.length === 0) {
    return null;
  }

  const handlePick = (presetId: string) => {
    onSelect(presetId);
    setOpen(false);
  };

  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger
        disabled={disabled}
        className="inline-flex h-8 max-w-[220px] items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
        style={{ color: "var(--text-secondary)" }}
        title={activePreset?.description || t("presetSelectorTitle")}
        aria-label={t("presetSelectorAria")}
      >
        <Sparkles className="h-3.5 w-3.5 shrink-0 opacity-75" />
        <span className="truncate">
          {activePreset?.name ?? (selectedPresetId || t("presetNone"))}
        </span>
        <ChevronDown className="h-3 w-3 shrink-0 opacity-65" />
      </Popover.Trigger>

      <Popover.Portal>
        <Popover.Positioner
          side="top"
          align="start"
          sideOffset={8}
          className="z-50"
        >
          <Popover.Popup className="outline-none">
            <motion.div
              initial={{ opacity: 0, y: 6, scale: 0.97 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ type: "spring", stiffness: 460, damping: 32 }}
              className="popover-surface w-[320px] max-w-[88vw] space-y-1 rounded-xl p-2"
            >
              <div
                className="px-2 py-1 text-[10.5px] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                {t("presetSelectorTitle")}
              </div>
              {presets.map((preset) => {
                const selected = preset.id === selectedPresetId;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() => handlePick(preset.id)}
                    className="flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-[var(--bg-hover)]"
                    style={{
                      background: selected
                        ? "var(--bg-subtle)"
                        : "transparent",
                    }}
                  >
                    <span className="min-w-0 flex-1 space-y-1">
                      <span className="flex items-center gap-1.5">
                        <span
                          className="truncate text-[12.5px] font-medium"
                          style={{
                            color: selected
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
                    {selected && (
                      <Check
                        className="mt-0.5 h-3.5 w-3.5 shrink-0"
                        style={{ color: "var(--status-run)" }}
                      />
                    )}
                  </button>
                );
              })}
            </motion.div>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}

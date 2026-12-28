import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Select } from "@base-ui/react/select";
import { Tooltip } from "@base-ui/react/tooltip";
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

  const activePreset = useMemo(
    () => presets.find((preset) => preset.id === selectedPresetId),
    [presets, selectedPresetId],
  );

  if (presets.length === 0) {
    return null;
  }

  return (
    <Select.Root
      value={selectedPresetId}
      onValueChange={(value) => {
        if (typeof value === "string") {
          onSelect(value);
        }
      }}
      disabled={disabled}
    >
      <Tooltip.Root>
        <Tooltip.Trigger
          aria-label={t("presetSelectorAria")}
          render={
            <Select.Trigger
              className="inline-flex h-8 max-w-[220px] items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{ color: "var(--text-secondary)" }}
            />
          }
        >
          <Sparkles className="h-3.5 w-3.5 shrink-0 opacity-75" />
          <span className="truncate">
            {activePreset?.name ?? (selectedPresetId || t("presetNone"))}
          </span>
          <ChevronDown className="h-3 w-3 shrink-0 opacity-65" />
        </Tooltip.Trigger>
        <Tooltip.Portal>
          <Tooltip.Positioner sideOffset={6} className="z-[80]">
            <Tooltip.Popup className="popover-surface max-w-[280px] rounded-md px-2 py-1 text-[11px]">
              {activePreset?.description || t("presetSelectorTitle")}
            </Tooltip.Popup>
          </Tooltip.Positioner>
        </Tooltip.Portal>
      </Tooltip.Root>

      <Select.Portal>
        <Select.Positioner
          side="top"
          align="start"
          sideOffset={8}
          className="z-50"
        >
          <Select.Popup className="popover-surface w-[320px] max-w-[88vw] origin-[var(--transform-origin)] space-y-1 rounded-xl p-2 outline-none transition-[opacity,transform] duration-150 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
            <Select.List className="space-y-1">
              {presets.map((preset) => (
                <Select.Item
                  key={preset.id}
                  value={preset.id}
                  className="flex cursor-default items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                  style={{
                    background:
                      preset.id === selectedPresetId
                        ? "var(--bg-subtle)"
                        : "transparent",
                  }}
                >
                  <Select.ItemText className="min-w-0 flex-1 space-y-1">
                    <span className="flex items-center gap-1.5">
                      <span
                        className="truncate text-[12.5px] font-medium"
                        style={{
                          color:
                            preset.id === selectedPresetId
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
                  </Select.ItemText>
                  <Select.ItemIndicator className="mt-0.5 shrink-0">
                    <Check
                      className="h-3.5 w-3.5 shrink-0"
                      style={{ color: "var(--status-run)" }}
                    />
                  </Select.ItemIndicator>
                </Select.Item>
              ))}
            </Select.List>
          </Select.Popup>
        </Select.Positioner>
      </Select.Portal>
    </Select.Root>
  );
}

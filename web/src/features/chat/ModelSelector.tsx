import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Select } from "@base-ui/react/select";
import { Tooltip } from "@base-ui/react/tooltip";
import {
  Check,
  ChevronDown,
  Cpu,
  Image as ImageIcon,
  Search,
} from "lucide-react";
import type { ProviderResponse } from "../../api/types";
import {
  getReasoningEffortShortKey,
  type ReasoningEffortChoice,
  ReasoningEffortSlider,
} from "./ReasoningEffortSelector";

interface ModelSelectorProps {
  providers: ProviderResponse[];
  selectedProviderId: string;
  selectedModelId: string;
  reasoningEffort?: ReasoningEffortChoice;
  reasoningDisabled?: boolean;
  onSelect: (providerId: string, modelId: string) => void;
  onReasoningEffortChange?: (effort: ReasoningEffortChoice) => void;
  onOpenSettings: () => void;
}

interface ModelOption {
  value: string;
  label: string;
  providerId: string;
  providerName: string;
  modelId: string;
  modelName: string;
  hasVision: boolean;
  // Precomputed lowercase text so every keystroke only does a cheap substring check.
  searchText: string;
}

interface ModelGroup {
  value: string;
  label: string;
  items: ModelOption[];
}

function makeModelKey(providerId: string, modelId: string): string {
  return `${providerId}\u0000${modelId}`;
}

export function filterModelGroups(
  groups: ModelGroup[],
  query: string,
): ModelGroup[] {
  const normalizedQuery = query.trim().toLowerCase();
  if (!normalizedQuery) return groups;

  return groups
    .map((group) => ({
      ...group,
      items: group.items.filter((item) =>
        item.searchText.includes(normalizedQuery),
      ),
    }))
    .filter((group) => group.items.length > 0);
}

export function ModelSelector({
  providers,
  selectedProviderId,
  selectedModelId,
  reasoningEffort = "default",
  reasoningDisabled = false,
  onSelect,
  onReasoningEffortChange,
  onOpenSettings,
}: ModelSelectorProps) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");

  const { groups, optionMap } = useMemo(() => {
    const nextGroups: ModelGroup[] = [];
    const nextOptionMap = new Map<string, ModelOption>();

    for (const provider of providers) {
      const items: ModelOption[] = [];

      for (const model of provider.models) {
        if (!model.enabled) continue;

        const value = makeModelKey(provider.id, model.id);
        const option: ModelOption = {
          value,
          label: model.id,
          providerId: provider.id,
          providerName: provider.name,
          modelId: model.id,
          modelName: model.name,
          hasVision: Boolean(model.input_modalities?.includes("image")),
          searchText: `${provider.name} ${model.id} ${model.name}`.toLowerCase(),
        };

        items.push(option);
        nextOptionMap.set(value, option);
      }

      if (items.length > 0) {
        nextGroups.push({
          value: provider.id,
          label: provider.name,
          items,
        });
      }
    }

    return { groups: nextGroups, optionMap: nextOptionMap };
  }, [providers]);

  const selectedOption = useMemo(
    () => optionMap.get(makeModelKey(selectedProviderId, selectedModelId)) ?? null,
    [optionMap, selectedProviderId, selectedModelId],
  );

  const filteredGroups = useMemo(
    () => filterModelGroups(groups, query),
    [groups, query],
  );

  if (optionMap.size === 0) {
    return (
      <Button
        type="button"
        onClick={onOpenSettings}
        className="inline-flex h-8 max-w-[220px] items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)]"
      >
        <Cpu className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">{t("noModelConfigured")}</span>
      </Button>
    );
  }

  return (
    <Select.FilterProvider
      filter={null}
      value={query}
      onValueChange={setQuery}
      autoHighlight
    >
      <Select.Root
        items={groups}
        value={selectedOption?.value ?? null}
        onValueChange={(value) => {
          if (typeof value !== "string") return;
          const option = optionMap.get(value);
          if (option) onSelect(option.providerId, option.modelId);
        }}
      >
        <Tooltip.Root>
          <Tooltip.Trigger
            aria-label={t("modelSelectorAria")}
            render={
              <Select.Trigger className="inline-flex h-8 w-fit max-w-[260px] select-none items-center gap-1.5 rounded-lg px-2 font-mono text-[12px] text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--accent-warm)]" />
            }
          >
            <Cpu className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]" />
            <Select.Value className="min-w-0 truncate">
              {(value) => {
                if (typeof value === "string") {
                  return optionMap.get(value)?.modelId ?? value;
                }
                return t("noEnabledModels");
              }}
            </Select.Value>
            {reasoningEffort !== "default" && (
              <span
                className="shrink-0 font-sans text-[11px] font-medium"
                style={{ color: "var(--accent-warm)" }}
              >
                · {t(getReasoningEffortShortKey(reasoningEffort))}
              </span>
            )}
            <Select.Icon className="flex shrink-0 items-center transition-transform duration-150 ease-out data-[popup-open]:rotate-180">
              <ChevronDown
                className="h-3 w-3 shrink-0 opacity-65"
                aria-hidden="true"
              />
            </Select.Icon>
          </Tooltip.Trigger>
          <Tooltip.Portal>
            <Tooltip.Positioner sideOffset={6} className="z-[80]">
              <Tooltip.Popup className="popover-surface max-w-[280px] rounded-md px-2 py-1 text-[11px]">
                {selectedOption
                  ? `${selectedOption.providerName} / ${selectedOption.modelId}`
                  : t("noEnabledModels")}
              </Tooltip.Popup>
            </Tooltip.Positioner>
          </Tooltip.Portal>
        </Tooltip.Root>

        <Select.Portal>
          <Select.Positioner
            side="top"
            align="end"
            sideOffset={8}
            className="z-50"
          >
            <Select.Popup className="popover-surface w-[310px] max-w-[88vw] origin-[var(--transform-origin)] rounded-xl p-2 outline-none transition-[opacity,transform] duration-150 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
              <div
                className="mb-2 flex h-8 items-center gap-2 rounded-lg border px-2.5 focus-within:border-[var(--border-strong)]"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-canvas)",
                }}
              >
                <Search
                  className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
                  aria-hidden="true"
                />
                <Select.Input
                  aria-label={t("searchModelsPlaceholder")}
                  placeholder={t("searchModelsPlaceholder")}
                  className="w-full min-w-0 bg-transparent text-[12px] text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
                />
              </div>

              <Select.Empty className="py-5 text-center text-[12px] text-[var(--text-muted)]">
                {t("noMatchingModels")}
              </Select.Empty>

              <Select.List className="thin-scroll max-h-[260px] space-y-2 overflow-y-auto pr-0.5">
                {filteredGroups.map((group) => (
                  <Select.Group key={group.value} className="space-y-0.5">
                    <Select.GroupLabel className="flex items-center justify-between px-2 py-0.5 font-mono text-[10.5px] font-medium text-[var(--text-muted)]">
                      <span className="truncate">{group.label}</span>
                      <span className="shrink-0">{group.items.length}</span>
                    </Select.GroupLabel>
                    {group.items.map((item) => (
                      <Select.Item
                        key={item.value}
                        value={item.value}
                        label={item.searchText}
                        className="flex w-full cursor-default select-none items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left font-mono text-[12px] text-[var(--text-secondary)] outline-none data-[highlighted]:bg-[var(--bg-hover)] data-[selected]:bg-[var(--bg-subtle)] data-[selected]:text-[var(--text-primary)]"
                      >
                        <span className="truncate">{item.modelId}</span>
                        <span className="inline-flex shrink-0 items-center gap-1.5">
                          {item.hasVision && (
                            <span
                              role="img"
                              aria-label={t("visionSupported")}
                              className="inline-flex items-center rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[10px] text-[var(--status-run)]"
                            >
                              <ImageIcon
                                className="h-2.5 w-2.5"
                                aria-hidden="true"
                              />
                            </span>
                          )}
                          <Select.ItemIndicator>
                            <Check
                              className="h-3.5 w-3.5 shrink-0 text-[var(--status-run)]"
                              aria-hidden="true"
                            />
                          </Select.ItemIndicator>
                        </span>
                      </Select.Item>
                    ))}
                  </Select.Group>
                ))}
              </Select.List>
              {onReasoningEffortChange && (
                <div
                  className="mt-2 border-t"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  <ReasoningEffortSlider
                    value={reasoningEffort}
                    disabled={reasoningDisabled}
                    onChange={onReasoningEffortChange}
                  />
                </div>
              )}
            </Select.Popup>
          </Select.Positioner>
        </Select.Portal>
      </Select.Root>
    </Select.FilterProvider>
  );
}

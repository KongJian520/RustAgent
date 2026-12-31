import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Dialog } from "@base-ui/react/dialog";
import { Tabs } from "@base-ui/react/tabs";
import { motion } from "motion/react";
import { X } from "lucide-react";
import type { PresetInfo, ProviderResponse, ToolInfo } from "../../api/types";
import { ScrollPane } from "../../components/ui/ScrollPane";
import { SectionErrorBoundary } from "../../components/ui/SectionErrorBoundary";
import type { ToastKind } from "../../components/ui/Toaster";
import { SETTINGS_SECTIONS } from "./settingsSections";
import type { SettingsSectionDefinition } from "./settingsTypes";

interface SettingsDialogProps {
  open: boolean;
  providers: ProviderResponse[];
  presets: PresetInfo[];
  availableTools: ToolInfo[];
  theme: "light" | "dark";
  onSetTheme: (next: "light" | "dark") => void;
  authRequired?: boolean;
  onLock?: () => Promise<void>;
  onClose: () => void;
  onProvidersChanged: () => Promise<void>;
  onPresetsChanged: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
  /** Optional custom section list (defaults to `SETTINGS_SECTIONS`). */
  sections?: readonly SettingsSectionDefinition[];
}

const SPRING_FAST = { type: "spring" as const, stiffness: 480, damping: 34 };

/**
 * Pure layout and styling shell for application settings.
 *
 * Navigation items, icons, labels, and panel bodies are supplied declaratively
 * by registered `SettingsSectionDefinition` entries rather than hardcoded here.
 */
export function SettingsDialog({
  open,
  providers,
  presets,
  availableTools,
  theme,
  onSetTheme,
  authRequired,
  onLock,
  onClose,
  onProvidersChanged,
  onPresetsChanged,
  onToast,
  sections = SETTINGS_SECTIONS,
}: SettingsDialogProps) {
  const { t } = useTranslation();
  const defaultTabId = sections[0]?.id ?? "general";
  const [tab, setTab] = useState<string>(defaultTabId);

  const activeSection =
    sections.find((section) => section.id === tab) ?? sections[0];
  const activeTabId = activeSection?.id ?? defaultTabId;

  return (
    <Dialog.Root
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="bui-dialog-backdrop z-50" />
        <Dialog.Popup
          className="bui-dialog-popup popover-surface z-50 overflow-hidden rounded-2xl outline-none"
          style={{
            width: "min(94vw, 800px)",
            maxWidth: "calc(100vw - 16px)",
            height: "min(86vh, 700px)",
          }}
        >
          <Tabs.Root
            value={activeTabId}
            onValueChange={(value) => {
              if (
                typeof value === "string" &&
                sections.some((section) => section.id === value)
              ) {
                setTab(value);
              }
            }}
            className="flex h-full min-h-0 flex-col md:flex-row"
          >
            {/* Left Navigation Rail */}
            <aside
              className="flex shrink-0 flex-col border-b p-3 md:w-[184px] md:border-b-0 md:border-r"
              style={{
                borderColor: "var(--border-hairline)",
                background: "var(--bg-rail)",
              }}
            >
              <div className="mb-2.5 px-2.5 pb-1 pt-1 md:pt-2">
                <Dialog.Title className="text-[14px] font-semibold tracking-tight">
                  {t("settings")}
                </Dialog.Title>
                <div
                  className="mt-0.5 hidden text-[11px] md:block"
                  style={{ color: "var(--text-muted)" }}
                >
                  {t("appName")}
                </div>
              </div>

              <ScrollPane
                orientation="horizontal"
                className="w-full min-w-0"
                viewportClassName="overflow-x-auto"
              >
                <Tabs.List
                  className="flex flex-row gap-1 md:flex-col"
                  aria-label={t("settings")}
                >
                  {sections.map(({ id, labelKey, Icon }) => {
                    const active = activeTabId === id;
                    return (
                      <Tabs.Tab
                        key={id}
                        value={id}
                        className="relative flex h-9 shrink-0 items-center gap-2 rounded-lg px-2.5 text-[12.5px] font-medium transition-colors"
                        style={{
                          color: active
                            ? "var(--text-primary)"
                            : "var(--text-secondary)",
                        }}
                      >
                        {active && (
                          <motion.span
                            layoutId="settings-nav-active"
                            transition={SPRING_FAST}
                            className="absolute inset-0 rounded-lg border"
                            style={{
                              background: "var(--bg-surface)",
                              borderColor: "var(--border-hairline)",
                              boxShadow: "0 1px 2px rgba(0, 0, 0, 0.05)",
                            }}
                          />
                        )}
                        <Icon className="relative z-10 h-4 w-4 shrink-0" />
                        <span className="relative z-10 truncate">
                          {t(labelKey)}
                        </span>
                      </Tabs.Tab>
                    );
                  })}
                </Tabs.List>
              </ScrollPane>
            </aside>

            {/* Right Detail Area */}
            <div className="flex min-h-0 min-w-0 flex-1 flex-col">
              <div
                className="flex shrink-0 items-center justify-between gap-3 border-b px-5 py-3.5"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <div className="min-w-0">
                  <div className="truncate text-[14.5px] font-semibold tracking-tight">
                    {activeSection ? t(activeSection.labelKey) : t("settings")}
                  </div>
                </div>
                <Dialog.Close
                  className="bui-icon-btn flex h-7 w-7 shrink-0 items-center justify-center"
                  aria-label={t("close")}
                >
                  <X className="h-4 w-4" />
                </Dialog.Close>
              </div>

              <ScrollPane
                className="min-h-0 flex-1"
                viewportClassName="h-full overflow-y-auto overflow-x-hidden px-5 py-4"
                contentClassName="block w-full min-w-0 max-w-full"
                contentStyle={{
                  display: "block",
                  width: "100%",
                  minWidth: 0,
                  maxWidth: "100%",
                }}
              >
                {sections.map((section) => (
                  <Tabs.Panel
                    key={section.id}
                    value={section.id}
                    className={
                      section.panelClassName
                        ? `w-full min-w-0 ${section.panelClassName}`
                        : "w-full min-w-0"
                    }
                  >
                    <SectionErrorBoundary
                      label={t(section.labelKey)}
                      resetKeys={[section.id, open]}
                    >
                      {section.render({
                        open,
                        isActive: activeTabId === section.id,
                        providers,
                        presets,
                        availableTools,
                        theme,
                        onSetTheme,
                        authRequired,
                        onLock,
                        onClose,
                        onProvidersChanged,
                        onPresetsChanged,
                        onToast,
                      })}
                    </SectionErrorBoundary>
                  </Tabs.Panel>
                ))}
              </ScrollPane>

              <div
                className="flex shrink-0 items-center justify-end border-t px-5 py-3"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-canvas)",
                }}
              >
                <Dialog.Close
                  className="h-8 rounded-lg border px-3.5 text-[12.5px] transition-colors hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  {t("close")}
                </Dialog.Close>
              </div>
            </div>
          </Tabs.Root>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

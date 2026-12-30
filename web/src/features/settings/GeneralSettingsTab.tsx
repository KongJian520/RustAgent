import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Toggle } from "@base-ui/react/toggle";
import { ToggleGroup } from "@base-ui/react/toggle-group";
import {
  Languages,
  Lock,
  Moon,
  SlidersHorizontal,
  Sun,
} from "lucide-react";
import { SelectField } from "../../components/ui/SelectField";
import type { ToastKind } from "../../components/ui/Toaster";
import type { SettingsSectionDefinition } from "./settingsTypes";
import { WorkspacePolicySettings } from "./WorkspacePolicySettings";

interface GeneralSettingsTabProps {
  active: boolean;
  theme: "light" | "dark";
  onSetTheme: (next: "light" | "dark") => void;
  authRequired?: boolean;
  onLock?: () => Promise<void>;
  onClose: () => void;
  onToast: (kind: ToastKind, message: string) => void;
}

export function GeneralSettingsTab({
  active,
  theme,
  onSetTheme,
  authRequired,
  onLock,
  onClose,
  onToast,
}: GeneralSettingsTabProps) {
  const { t, i18n } = useTranslation();

  return (
    <div className="space-y-4">
      <div
        className="flex items-center justify-between gap-4 rounded-xl border px-4 py-3"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-surface)",
        }}
      >
        <div className="flex items-center gap-2.5">
          <Languages
            className="h-4 w-4"
            style={{ color: "var(--text-secondary)" }}
          />
          <span className="text-[13px] font-medium">{t("languageLabel")}</span>
        </div>
        <SelectField
          ariaLabel={t("languageLabel")}
          value={(i18n.resolvedLanguage ?? "zh").startsWith("en") ? "en" : "zh"}
          options={[
            { value: "zh", label: "简体中文" },
            { value: "en", label: "English" },
          ]}
          onValueChange={(value) => {
            void i18n.changeLanguage(value);
          }}
        />
      </div>

      <div
        className="flex items-center justify-between gap-4 rounded-xl border px-4 py-3"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-surface)",
        }}
      >
        <div className="flex items-center gap-2.5">
          {theme === "light" ? (
            <Sun
              className="h-4 w-4"
              style={{ color: "var(--text-secondary)" }}
            />
          ) : (
            <Moon
              className="h-4 w-4"
              style={{ color: "var(--text-secondary)" }}
            />
          )}
          <span className="text-[13px] font-medium">{t("themeLabel")}</span>
        </div>
        <ToggleGroup
          value={[theme]}
          onValueChange={(values) => {
            const next = values[0];
            if (next === "light" || next === "dark") {
              onSetTheme(next);
            }
          }}
          className="flex gap-1 rounded-lg p-0.5"
          style={{ background: "var(--bg-subtle)" }}
        >
          {(
            [
              { id: "light" as const, label: t("light"), Icon: Sun },
              { id: "dark" as const, label: t("dark"), Icon: Moon },
            ] as const
          ).map(({ id, label, Icon }) => {
            const isSelected = theme === id;
            return (
              <Toggle
                key={id}
                value={id}
                className="inline-flex items-center gap-1.5 rounded-md px-3 py-1 text-[12px] font-medium transition-colors"
                style={{
                  background: isSelected ? "var(--bg-surface)" : "transparent",
                  color: isSelected
                    ? "var(--text-primary)"
                    : "var(--text-muted)",
                  boxShadow: isSelected
                    ? "0 1px 2px rgba(0,0,0,0.06)"
                    : "none",
                }}
              >
                <Icon className="h-3.5 w-3.5" />
                <span>{label}</span>
              </Toggle>
            );
          })}
        </ToggleGroup>
      </div>

      <WorkspacePolicySettings open={active} onToast={onToast} />

      {authRequired && onLock && (
        <div
          className="flex items-center justify-between gap-4 rounded-xl border px-4 py-3"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-surface)",
          }}
        >
          <div className="flex items-center gap-2.5">
            <Lock
              className="h-4 w-4"
              style={{ color: "var(--text-secondary)" }}
            />
            <span className="text-[13px] font-medium">
              {t("authSessionLockLabel")}
            </span>
          </div>
          <Button
            type="button"
            onClick={() => {
              onClose();
              void onLock();
            }}
            className="h-8 rounded-lg border px-3 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            {t("authSessionLockButton")}
          </Button>
        </div>
      )}
    </div>
  );
}

export const generalSettingsSection: SettingsSectionDefinition = {
  id: "general",
  labelKey: "generalTab",
  Icon: SlidersHorizontal,
  panelClassName: "space-y-4",
  render: (ctx) => (
    <GeneralSettingsTab
      active={ctx.open && ctx.isActive}
      theme={ctx.theme}
      onSetTheme={ctx.onSetTheme}
      authRequired={ctx.authRequired}
      onLock={ctx.onLock}
      onClose={ctx.onClose}
      onToast={ctx.onToast}
    />
  ),
};

import type { ComponentType, ReactNode } from "react";
import type { ParseKeys } from "i18next";
import type { PresetInfo, ProviderResponse, ToolInfo } from "../../api/types";
import type { ToastKind } from "../../components/ui/Toaster";

export interface SettingsSectionContext {
  open: boolean;
  isActive: boolean;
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
}

/**
 * Declarative settings navigation item owned by each settings feature module.
 * `SettingsDialog` renders the shared shell and sidebar purely from this
 * contract without knowing section internals.
 */
export interface SettingsSectionDefinition {
  id: string;
  labelKey: ParseKeys;
  Icon: ComponentType<{ className?: string }>;
  panelClassName?: string;
  render: (ctx: SettingsSectionContext) => ReactNode;
}

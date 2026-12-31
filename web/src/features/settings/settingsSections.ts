import { generalSettingsSection } from "./GeneralSettingsTab";
import { mcpSettingsSection } from "./McpSettingsTab";
import { permissionsSettingsSection } from "./PermissionsSettingsTab";
import { presetsSettingsSection } from "./PresetsSettings";
import { providersSettingsSection } from "./ProvidersSettingsTab";
import { skillsSettingsSection } from "./SkillsSettingsTab";
import { webToolsSettingsSection } from "./WebToolsSettingsTab";
import type { SettingsSectionDefinition } from "./settingsTypes";

/**
 * Ordered list of settings sections displayed in the SettingsDialog rail.
 * To add a new settings page, export a `SettingsSectionDefinition` from its
 * module and register it here — `SettingsDialog` itself stays unchanged.
 */
export const SETTINGS_SECTIONS: readonly SettingsSectionDefinition[] = [
  generalSettingsSection,
  providersSettingsSection,
  presetsSettingsSection,
  mcpSettingsSection,
  webToolsSettingsSection,
  skillsSettingsSection,
  permissionsSettingsSection,
];

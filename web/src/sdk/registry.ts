import type { DomainPlugin } from "./domainPlugin";

const registeredPlugins: DomainPlugin[] = [];

export function registerDomainPlugin(plugin: DomainPlugin): void {
  const existingIdx = registeredPlugins.findIndex((p) => p.id === plugin.id || p.mode === plugin.mode);
  if (existingIdx >= 0) {
    registeredPlugins[existingIdx] = plugin;
  } else {
    registeredPlugins.push(plugin);
  }
}

export function getDomainPlugins(): readonly DomainPlugin[] {
  return registeredPlugins;
}

/**
 * Filters registered frontend domain plugins against the backend's active modes list
 * (`RuntimeConfigView.modes`). When `runtimeModes` is unavailable (e.g. before initial
 * sync), all registered frontend plugins are returned.
 */
export function getActiveDomainPlugins(runtimeModes?: readonly string[]): readonly DomainPlugin[] {
  if (!runtimeModes || runtimeModes.length === 0) {
    return registeredPlugins;
  }
  const allowed = new Set(runtimeModes);
  return registeredPlugins.filter((p) => allowed.has(p.mode));
}

export function getDomainPluginByMode(mode?: string): DomainPlugin | undefined {
  if (!mode) return undefined;
  return registeredPlugins.find((p) => p.mode === mode);
}

export function getDomainPluginByPath(pathname: string): DomainPlugin | undefined {
  return registeredPlugins.find(
    (p) => pathname === p.routePrefix || pathname.startsWith(`${p.routePrefix}/`),
  );
}

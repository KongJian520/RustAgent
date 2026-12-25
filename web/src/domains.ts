import { enabledDomainPlugins } from "virtual:domain-plugins";
import { registerDomainPlugin } from "./sdk/registry";

let initialized = false;

/**
 * Registers frontend domain plugins enabled at build/dev time via `VITE_ENABLED_DOMAINS`.
 * Default: `"cyber"`. Set `VITE_ENABLED_DOMAINS=none` for a pure core-only build.
 */
export function registerEnabledDomains(): void {
  if (initialized) return;
  initialized = true;
  for (const plugin of enabledDomainPlugins) {
    registerDomainPlugin(plugin);
  }
}

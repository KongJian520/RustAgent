import { domainPluginLoaders } from "virtual:domain-plugins";
import { registerDomainPlugin } from "./sdk/registry";

export interface DomainPluginLoadFailure {
  id: string;
  error: string;
}

let loadPromise: Promise<readonly DomainPluginLoadFailure[]> | null = null;
let loadFailures: DomainPluginLoadFailure[] = [];

/**
 * Lazily loads and registers frontend domain plugins enabled via `VITE_ENABLED_DOMAINS`.
 * Each plugin is isolated via `Promise.allSettled` so a broken extension bundle never
 * blocks the core Chat workbench from booting.
 */
export function loadEnabledDomains(): Promise<readonly DomainPluginLoadFailure[]> {
  if (loadPromise) return loadPromise;

  loadPromise = (async () => {
    const results = await Promise.allSettled(
      domainPluginLoaders.map(async (loader) => {
        const plugin = await loader.load();
        if (!plugin) {
          throw new Error(`Domain plugin "${loader.id}" resolved to an empty export`);
        }
        registerDomainPlugin(plugin);
      }),
    );

    const failures: DomainPluginLoadFailure[] = [];
    results.forEach((result, idx) => {
      if (result.status === "rejected") {
        const id = domainPluginLoaders[idx]?.id ?? "unknown";
        const reason = result.reason;
        const error =
          reason instanceof Error ? reason.message : typeof reason === "string" ? reason : String(reason);
        console.error(`[domain-plugin:${id}] failed to load:`, reason);
        failures.push({ id, error });
      }
    });

    loadFailures = failures;
    return failures;
  })();

  return loadPromise;
}

export function getDomainLoadFailures(): readonly DomainPluginLoadFailure[] {
  return loadFailures;
}

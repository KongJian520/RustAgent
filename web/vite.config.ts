import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

const repoRoot = path.resolve(__dirname, "..");
const webRoot = __dirname;
const extensionsDir = path.resolve(repoRoot, "extensions");

const VIRTUAL_DOMAINS_ID = "virtual:domain-plugins";
const RESOLVED_VIRTUAL_DOMAINS_ID = `\0${VIRTUAL_DOMAINS_ID}`;

interface DiscoveredDomainPackage {
  id: string;
  packageName: string;
  entryPath: string;
  pluginExport: string;
}

/**
 * Automatically discovers extension frontend packages under `extensions/<dir>/web/package.json`.
 * Keeps existing package names (`@ai-harness/*`) unchanged for offline lockfile compatibility.
 */
function discoverDomainPackages(): DiscoveredDomainPackage[] {
  if (!existsSync(extensionsDir)) return [];

  const discovered: DiscoveredDomainPackage[] = [];
  const entries = readdirSync(extensionsDir, { withFileTypes: true }).sort((a, b) =>
    a.name.localeCompare(b.name),
  );

  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const domainWebDir = path.join(extensionsDir, entry.name, "web");
    const pkgJsonPath = path.join(domainWebDir, "package.json");
    if (!existsSync(pkgJsonPath)) continue;

    let pkg: { name?: string; main?: string; exports?: Record<string, string> | string };
    try {
      pkg = JSON.parse(readFileSync(pkgJsonPath, "utf8")) as typeof pkg;
    } catch {
      continue;
    }
    if (typeof pkg.name !== "string" || pkg.name.length === 0) continue;

    const rawEntry =
      (typeof pkg.exports === "object" &&
      pkg.exports !== null &&
      typeof pkg.exports["."] === "string"
        ? pkg.exports["."]
        : typeof pkg.exports === "string"
          ? pkg.exports
          : pkg.main) ?? "./src/index.tsx";
    const entryPath = path.resolve(domainWebDir, rawEntry);
    if (!existsSync(entryPath)) continue;

    const id = entry.name.toLowerCase();
    const camelId = id.replace(/-([a-z0-9])/g, (_, ch: string) => ch.toUpperCase());
    let pluginExport = `${camelId}DomainPlugin`;
    try {
      const source = readFileSync(entryPath, "utf8");
      const match = source.match(/export\s+const\s+(\w+DomainPlugin)\b/);
      if (match?.[1]) {
        pluginExport = match[1];
      }
    } catch {
      // Fall back to `${camelId}DomainPlugin` convention
    }

    discovered.push({
      id,
      packageName: pkg.name,
      entryPath,
      pluginExport,
    });
  }

  return discovered;
}

const discoveredDomains = discoverDomainPackages();

/**
 * Emits the compile-time domain plugin mount list based on `VITE_ENABLED_DOMAINS`.
 * Setting `VITE_ENABLED_DOMAINS=none` physically omits all domain packages from the bundle.
 */
function domainPluginsMountPlugin(domains: DiscoveredDomainPackage[]): Plugin {
  const raw = process.env.VITE_ENABLED_DOMAINS ?? "cyber";
  const enabled = new Set(
    raw
      .split(",")
      .map((s) => s.trim().toLowerCase())
      .filter((s) => s.length > 0 && s !== "none"),
  );

  return {
    name: "domain-plugins-mount",
    resolveId(id) {
      if (id === VIRTUAL_DOMAINS_ID) return RESOLVED_VIRTUAL_DOMAINS_ID;
      return null;
    },
    load(id) {
      if (id !== RESOLVED_VIRTUAL_DOMAINS_ID) return null;
      const loaders: string[] = [];
      for (const domain of domains) {
        if (enabled.has(domain.id)) {
          loaders.push(
            `  { id: ${JSON.stringify(domain.id)}, load: () => import(${JSON.stringify(domain.packageName)}).then((m) => m.${domain.pluginExport}) },`,
          );
        }
      }
      return `export const domainPluginLoaders = [\n${loaders.join("\n")}\n];\n`;
    },
  };
}

/**
 * Allows extension frontend packages under `extensions/<name>/web/src/` to resolve
 * shared peer dependencies from `web/node_modules` seamlessly during both
 * `vite dev` (HMR) and `vite build`, even before workspace hoisting.
 */
function resolveDomainPeerDeps(): Plugin {
  return {
    name: "resolve-domain-peer-deps",
    async resolveId(source, importer, options) {
      if (
        !importer ||
        !importer.startsWith(extensionsDir) ||
        source.startsWith(".") ||
        source.startsWith("/") ||
        source.startsWith("\0") ||
        source.startsWith("@ai-harness/")
      ) {
        return null;
      }
      return this.resolve(source, path.join(webRoot, "index.html"), {
        ...options,
        skipSelf: true,
      });
    },
  };
}

const domainAliases = Object.fromEntries(
  discoveredDomains.map((domain) => [domain.packageName, domain.entryPath]),
);

export default defineConfig({
  plugins: [domainPluginsMountPlugin(discoveredDomains), resolveDomainPeerDeps(), react()],
  resolve: {
    alias: {
      "@ai-harness/workbench-core": path.resolve(webRoot, "src/sdk/index.ts"),
      ...domainAliases,
    },
    dedupe: ["react", "react-dom"],
  },
  server: {
    port: 5173,
    fs: {
      allow: [repoRoot],
    },
    proxy: {
      "/api/probe": {
        target: "http://127.0.0.1:9090",
        changeOrigin: true,
        timeout: 0,
        proxyTimeout: 0,
      },
      "/api": {
        target: "http://127.0.0.1:8787",
        changeOrigin: true,
        timeout: 0,
        proxyTimeout: 0,
      },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rollupOptions: {
      input: {
        main: path.resolve(webRoot, "index.html"),
        observatory: path.resolve(webRoot, "observatory.html"),
      },
    },
  },
});

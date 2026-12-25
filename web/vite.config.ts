import path from "node:path";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

const repoRoot = path.resolve(__dirname, "..");
const webRoot = __dirname;
const domainsDir = path.resolve(repoRoot, "domains");

const VIRTUAL_DOMAINS_ID = "virtual:domain-plugins";
const RESOLVED_VIRTUAL_DOMAINS_ID = `\0${VIRTUAL_DOMAINS_ID}`;

/**
 * Emits the compile-time domain plugin mount list based on `VITE_ENABLED_DOMAINS`.
 * Setting `VITE_ENABLED_DOMAINS=none` physically omits all domain packages from the bundle.
 */
function domainPluginsMountPlugin(): Plugin {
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
      const imports: string[] = [];
      const names: string[] = [];
      if (enabled.has("cyber")) {
        imports.push('import { cyberDomainPlugin } from "@ai-harness/domain-cyber-web";');
        names.push("cyberDomainPlugin");
      }
      return `${imports.join("\n")}\nexport const enabledDomainPlugins = [${names.join(", ")}];\n`;
    },
  };
}

/**
 * Allows domain frontend packages under `domains/<name>/web/src/` to resolve
 * shared peer dependencies from `web/node_modules` seamlessly during both
 * `vite dev` (HMR) and `vite build`, even before workspace hoisting.
 */
function resolveDomainPeerDeps(): Plugin {
  return {
    name: "resolve-domain-peer-deps",
    async resolveId(source, importer, options) {
      if (
        !importer ||
        !importer.startsWith(domainsDir) ||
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

export default defineConfig({
  plugins: [domainPluginsMountPlugin(), resolveDomainPeerDeps(), react()],
  resolve: {
    alias: {
      "@ai-harness/workbench-core": path.resolve(webRoot, "src/sdk/index.ts"),
      "@ai-harness/domain-cyber-web": path.resolve(
        domainsDir,
        "cyber/web/src/index.tsx",
      ),
    },
    dedupe: ["react", "react-dom"],
  },
  server: {
    port: 5173,
    fs: {
      allow: [repoRoot],
    },
    proxy: {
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
  },
});

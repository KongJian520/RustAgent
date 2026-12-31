import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

function manualChunks(id: string): string | undefined {
  if (!id.includes("node_modules")) return undefined;

  if (
    id.includes("/node_modules/react/") ||
    id.includes("/node_modules/react-dom/") ||
    id.includes("/node_modules/scheduler/")
  ) {
    return "vendor-react";
  }

  if (id.includes("/@tanstack/")) {
    return "vendor-router";
  }

  if (id.includes("/motion/") || id.includes("/framer-motion/")) {
    return "vendor-motion";
  }

  if (id.includes("/@base-ui/") || id.includes("/lucide-react/")) {
    return "vendor-ui";
  }

  if (
    id.includes("/react-markdown/") ||
    id.includes("/remark-") ||
    id.includes("/rehype-") ||
    id.includes("/unified/") ||
    id.includes("/micromark") ||
    id.includes("/mdast-") ||
    id.includes("/hast-") ||
    id.includes("/unist-") ||
    id.includes("/vfile")
  ) {
    return "vendor-markdown";
  }

  if (id.includes("/i18next") || id.includes("/react-i18next/")) {
    return "vendor-i18n";
  }

  return undefined;
}

export default defineConfig({
  plugins: [react()],
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: true,
    proxy: {
      "/api": {
        target: "http://127.0.0.1:8080",
        changeOrigin: true,
      },
      "/health": {
        target: "http://127.0.0.1:8080",
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rollupOptions: {
      output: {
        manualChunks,
      },
    },
  },
});

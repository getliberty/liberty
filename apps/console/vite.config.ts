import { readFileSync } from "node:fs";
import tailwindcss from "@tailwindcss/vite";
import { tanstackRouter } from "@tanstack/router-plugin/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, type ServerOptions } from "vite";
import { bundleBudgetPlugin } from "./plugins/bundle-budget.ts";
import { faviconPlugin } from "./plugins/favicon.ts";

// Only the local xtask session supplies the loopback upstream and mkcert leaf.
function developmentServer(): ServerOptions {
  const {
    LIBERTY_CONSOLE_API_PORT: port,
    LIBERTY_TLS_CERT: cert,
    LIBERTY_TLS_KEY: key,
  } = process.env;
  if (!port) return {};
  if (!cert || !key || !/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535) {
    throw new Error(
      "Run cargo xtask dev --console with a valid API port and local TLS certificate",
    );
  }
  return {
    host: "127.0.0.1",
    strictPort: true,
    cors: false,
    https: { cert: readFileSync(cert), key: readFileSync(key) },
    proxy: { "/console/api/": { target: `http://127.0.0.1:${port}`, changeOrigin: false } },
  };
}

export default defineConfig(({ command }) => ({
  base: "/console/",
  define: {
    "import.meta.env.VITE_CONSOLE_VERSION": JSON.stringify(
      JSON.parse(readFileSync(new URL("./codegen/openapi.json", import.meta.url), "utf8")).info[
        "x-liberty-version"
      ],
    ),
  },
  resolve: { tsconfigPaths: true },
  build: { license: { fileName: "third-party-licenses.md" } },
  plugins: [
    tanstackRouter({
      target: "react",
      autoCodeSplitting: true,
      // Fetch each project tool and its data loader together on navigation intent.
      // Keep the project layout and its shared metadata request eager.
      codeSplittingOptions: {
        splitBehavior: ({ routeId }) =>
          routeId.startsWith("/projects/$projectId/") ? [["loader", "component"]] : undefined,
      },
    }),
    react(),
    tailwindcss(),
    faviconPlugin(),
    bundleBudgetPlugin(),
  ],
  server: command === "serve" ? developmentServer() : undefined,
}));

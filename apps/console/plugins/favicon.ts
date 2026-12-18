import { readFile } from "node:fs/promises";
import type { Plugin } from "vite";

const kit = new URL("../../../docs/brand/icons/", import.meta.url);

/** The favicon's files, served at the app's base: the SVG, and a PNG where SVG is not supported. */
export const faviconFiles = { svg: "liberty-tab.svg", png: "liberty-tab.png" } as const;
const pngSize = 32;

/** Read the kit directly so reloading the Vite config never initializes a renderer. */
export async function favicon() {
  const [svg, png] = await Promise.all([
    readFile(new URL("favicon.svg", kit), "utf8"),
    readFile(new URL("favicon-32.png", kit)),
  ]);
  return { svg, png };
}

/**
 * Emits the favicon into the build, serves it in development and links it from `index.html`.
 * The `sizes` on the PNG lets browsers that draw SVG prefer the SVG.
 */
export function faviconPlugin(): Plugin {
  let base = "/";
  return {
    name: "liberty-favicon",
    configResolved(config) {
      base = config.base;
    },
    configureServer(server) {
      server.middlewares.use((request, response, next) => {
        const file = request.url?.startsWith(base) && request.url.slice(base.length);
        if (file !== faviconFiles.svg && file !== faviconFiles.png) return next();
        const svg = file === faviconFiles.svg;
        // A failure goes to Vite's error handler, which names it in the terminal.
        favicon().then((icons) => {
          response.setHeader("Content-Type", svg ? "image/svg+xml" : "image/png");
          response.end(svg ? icons.svg : icons.png);
        }, next);
      });
    },
    async generateBundle() {
      const icons = await favicon();
      // Both Geist faces in the brand kit share this distribution license.
      const source = await readFile(new URL("../fonts/OFL.txt", kit), "utf8");
      this.emitFile({ type: "asset", fileName: "assets/OFL.txt", source });
      this.emitFile({ type: "asset", fileName: faviconFiles.svg, source: icons.svg });
      this.emitFile({ type: "asset", fileName: faviconFiles.png, source: icons.png });
    },
    transformIndexHtml() {
      return [
        {
          tag: "link",
          attrs: {
            rel: "icon",
            href: `${base}${faviconFiles.png}`,
            sizes: `${pngSize}x${pngSize}`,
          },
          injectTo: "head",
        },
        {
          tag: "link",
          attrs: { rel: "icon", href: `${base}${faviconFiles.svg}`, type: "image/svg+xml" },
          injectTo: "head",
        },
      ];
    },
  };
}

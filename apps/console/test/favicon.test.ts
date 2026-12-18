import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { expect, it } from "vitest";
import { favicon, faviconPlugin } from "../plugins/favicon.ts";

it("serves the Liberty kit unchanged, as SVG and as a 32 pixel PNG", async () => {
  const { svg, png } = await favicon();
  const asset = new URL("../../../docs/brand/icons/favicon.svg", import.meta.url);
  expect(svg).toBe(await readFile(asset, "utf8"));
  expect(svg).toContain("<rect");
  expect(svg).not.toContain("prefers-color-scheme");
  expect(png).toEqual(await readFile(new URL("favicon-32.png", asset)));
  const bytes = Buffer.from(png);
  expect(bytes.subarray(1, 4).toString()).toBe("PNG");
  expect([bytes.readUInt32BE(16), bytes.readUInt32BE(20)]).toEqual([32, 32]);
});

it("distributes the shared font license with the production assets", async () => {
  const fonts = new URL("../../../docs/brand/fonts/", import.meta.url);
  const output = await build({
    configFile: false,
    logLevel: "silent",
    plugins: [faviconPlugin()],
    build: {
      write: false,
      rolldownOptions: { input: fileURLToPath(new URL("fonts.css", fonts)) },
    },
  });
  if ("close" in output) throw new Error("Unexpected watch build");
  const assets = [output].flat().flatMap((bundle) => bundle.output);
  const license = assets.find((file) => file.fileName === "assets/OFL.txt");
  expect(license?.type === "asset" && license.source).toBe(
    await readFile(new URL("OFL.txt", fonts), "utf8"),
  );
});

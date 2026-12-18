import { randomBytes } from "node:crypto";
import { brotliCompressSync, constants } from "node:zlib";
import type { Rollup } from "vite";
import { expect, it } from "vitest";
import { budgetFailures, closureSize } from "../plugins/bundle-budget.ts";

/** Text that brotli cannot shrink much, so sizes are easy to reason about. */
const noise = (bytes: number) => randomBytes(bytes).toString("base64");

const brotli = (text: string) =>
  brotliCompressSync(text, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }).length;

function chunk(fileName: string, facade: string | null, code: string, links: Partial<Links> = {}) {
  return {
    type: "chunk",
    fileName,
    facadeModuleId: facade,
    code,
    imports: links.imports ?? [],
    dynamicImports: links.dynamicImports ?? [],
    viteMetadata: { importedCss: new Set(links.css ?? []), importedAssets: new Set() },
  };
}

interface Links {
  imports: string[];
  dynamicImports: string[];
  css: string[];
}

const asset = (fileName: string, source: string) => ({ type: "asset", fileName, source });

/** A sign-in entry that imports a shared chunk and the shell lazily. */
function bundle() {
  const files = [
    chunk("index.js", "/app/index.html", noise(3000), {
      imports: ["shared.js"],
      dynamicImports: ["workspace.js"],
      css: ["index.css"],
    }),
    chunk("shared.js", null, noise(2000)),
    chunk("workspace.js", "/app/src/app/workspace.tsx", noise(9000), { imports: ["shared.js"] }),
    asset("index.css", noise(1000)),
    asset("index.html", noise(200)),
  ];
  return Object.fromEntries(
    files.map((file) => [file.fileName, file]),
  ) as unknown as Rollup.OutputBundle;
}

it("measures a page as its HTML, entry, static imports and their stylesheets, never a lazy import", () => {
  const output = bundle();
  const signIn = closureSize(output, ["index.html"]);
  expect(signIn.files.sort()).toEqual(["index.css", "index.html", "index.js", "shared.js"]);
  const expected = ["index.html", "index.js", "shared.js", "index.css"].reduce((sum, name) => {
    const file = output[name] as Rollup.OutputChunk | Rollup.OutputAsset;
    return sum + brotli(file.type === "chunk" ? file.code : String(file.source));
  }, 0);
  expect(signIn.brotliBytes).toBe(expected);
  expect(closureSize(output, ["src/app/workspace.tsx"]).files.sort()).toEqual([
    "shared.js",
    "workspace.js",
  ]);
  // A file two entries share counts once.
  const shell = closureSize(output, ["index.html", "src/app/workspace.tsx"]);
  expect(shell.files.sort()).toEqual([
    "index.css",
    "index.html",
    "index.js",
    "shared.js",
    "workspace.js",
  ]);
});

it("fails a page over its budget, naming it, its size and the limit", () => {
  const output = bundle();
  const generous = [{ name: "sign-in page", entries: ["index.html"], maxBrotliKiB: 100 }];
  expect(budgetFailures(output, generous)).toEqual([]);
  const tight = [
    { name: "signed-in shell", entries: ["index.html", "src/app/workspace.tsx"], maxBrotliKiB: 1 },
  ];
  const [failure, ...rest] = budgetFailures(output, tight);
  expect(rest).toEqual([]);
  expect(failure).toMatch(
    /^signed-in shell \(index\.html \+ src\/app\/workspace\.tsx\) is \d+\.\d KiB brotli, over its 1 KiB budget/,
  );
});

it("fails when a budgeted entry is not in the build, instead of skipping it", () => {
  const renamed = [
    { name: "signed-in shell", entries: ["index.html", "src/app/shell.tsx"], maxBrotliKiB: 500 },
  ];
  expect(budgetFailures(bundle(), renamed)).toEqual([
    "signed-in shell: no chunk of the build comes from src/app/shell.tsx; update the budget in plugins/bundle-budget.ts",
  ]);
});

import { brotliCompressSync, constants } from "node:zlib";
import type { Plugin, Rollup } from "vite";

/** A page the build must keep small: everything a browser loads for it, compressed. */
export interface Budget {
  readonly name: string;
  /** The modules the page's chunks are built from, relative to the app (their facade modules). */
  readonly entries: readonly string[];
  readonly maxBrotliKiB: number;
}

/**
 * The console's bundle budgets: the one home of these limits. The sign-in page is what every
 * visitor loads before signing in; the signed-in shell is what a visitor has loaded once signed
 * in (the sign-in page and the workspace it imports after sign-in). Measured as in
 * `docs/performance.md` ("Console design system: what the primitives cost"): the static import
 * closure of the entries, every file counted once and compressed on its own with brotli
 * quality 11.
 */
export const bundleBudgets: readonly Budget[] = [
  { name: "sign-in page", entries: ["index.html"], maxBrotliKiB: 75 },
  {
    name: "signed-in shell",
    entries: ["index.html", "src/app/workspace.tsx"],
    maxBrotliKiB: 180,
  },
];

const KiB = 1024;

type Output = Rollup.OutputChunk | Rollup.OutputAsset;

function brotliBytes(file: Output) {
  const content = file.type === "chunk" ? file.code : file.source;
  const options = { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } };
  return brotliCompressSync(content, options).length;
}

/** The chunk built from `entry`, matched on its path relative to the app. */
function entryChunk(bundle: Rollup.OutputBundle, entry: string) {
  return Object.values(bundle).find(
    (file): file is Rollup.OutputChunk =>
      file.type === "chunk" && (file.facadeModuleId?.endsWith(`/${entry}`) ?? false),
  );
}

/**
 * The files a browser loads for `entries` before they can run: the HTML page when an entry is
 * one, their chunks, every chunk they
 * import statically (transitively) and their stylesheets; lazy `import()`s are not counted.
 * Each file is visited once, so the walk is O(files + imports). `missing` names the entries
 * no chunk is built from.
 */
export function closureSize(bundle: Rollup.OutputBundle, entries: readonly string[]) {
  const starts = entries.map((entry) => ({ entry, chunk: entryChunk(bundle, entry) }));
  const missing = starts.filter((start) => !start.chunk).map((start) => start.entry);
  const seen = new Set<string>();
  // An HTML entry is itself a file the browser loads.
  const pages = entries.filter((entry) => bundle[entry]?.type === "asset");
  const pending = [...pages, ...starts.flatMap((start) => start.chunk?.fileName ?? [])];
  for (let name = pending.pop(); name !== undefined; name = pending.pop()) {
    if (seen.has(name)) continue;
    seen.add(name);
    const file = bundle[name];
    if (file?.type !== "chunk") continue;
    pending.push(...file.imports, ...(file.viteMetadata?.importedCss ?? []));
  }
  const files = [...seen];
  const sizes = files.map((name) => {
    const file = bundle[name];
    if (!file) throw new Error(`the build names ${name} but has no such file`);
    return brotliBytes(file);
  });
  return { missing, files, brotliBytes: sizes.reduce((a, b) => a + b, 0) };
}

/** Why the build breaks `budgets`: one line per page over its limit or missing from the build. */
export function budgetFailures(bundle: Rollup.OutputBundle, budgets: readonly Budget[]) {
  return budgets.flatMap((budget) => {
    const size = closureSize(bundle, budget.entries);
    if (size.missing.length > 0) {
      return [
        `${budget.name}: no chunk of the build comes from ${size.missing.join(", ")}; update the budget in plugins/bundle-budget.ts`,
      ];
    }
    const kib = size.brotliBytes / KiB;
    if (kib <= budget.maxBrotliKiB) return [];
    return [
      `${budget.name} (${budget.entries.join(" + ")}) is ${kib.toFixed(1)} KiB brotli, over its ${budget.maxBrotliKiB} KiB budget: make the new code load lazily, or record why the budget grows in docs/performance.md`,
    ];
  });
}

/** Fails `vite build` (and so `pnpm check`) when a page outgrows its budget. */
export function bundleBudgetPlugin(budgets: readonly Budget[] = bundleBudgets): Plugin {
  let log: (message: string) => void = () => {};
  return {
    name: "liberty-bundle-budget",
    apply: "build",
    // After Vite emits `index.html`, which the sign-in page counts.
    enforce: "post",
    configResolved(config) {
      log = (message) => config.logger.info(message);
    },
    generateBundle(_, bundle) {
      for (const budget of budgets) {
        const kib = closureSize(bundle, budget.entries).brotliBytes / KiB;
        log(`${budget.name}: ${kib.toFixed(1)} of ${budget.maxBrotliKiB} KiB brotli`);
      }
      const failures = budgetFailures(bundle, budgets);
      if (failures.length > 0) this.error(failures.join("\n"));
    },
  };
}

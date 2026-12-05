// Runs the workloads of `benches/mutate/main.rs` on `@sanity/mutator` itself,
// for a side-by-side comparison.
//
//   node mutator.mjs [path/to/packages/@sanity/mutator]
//
// The default is the vendored checkout (`cargo xtask setup`). Patches go
// through `new Mutation(...).apply(doc)`, the built `lib/` that Studio
// ships; path parsing uses `src/jsonpath/parse.ts`, which `lib/` does not
// export (Node strips the types).

import {existsSync, readFileSync} from 'node:fs'
import {registerHooks} from 'node:module'
import {dirname, join, resolve} from 'node:path'
import {fileURLToPath, pathToFileURL} from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const pkg = resolve(process.argv[2] ?? join(here, '../../../../../vendor/sanity/packages/@sanity/mutator'))

registerHooks({
  resolve(spec, ctx, next) {
    if (spec.startsWith('.') && ctx.parentURL?.endsWith('.ts')) {
      const p = fileURLToPath(new URL(spec, ctx.parentURL))
      for (const c of [`${p}.ts`, `${p}/index.ts`]) {
        if (existsSync(c)) return {url: pathToFileURL(c).href, shortCircuit: true}
      }
    }
    return next(spec, ctx)
  },
})

const {Mutation} = await import(pathToFileURL(join(pkg, 'lib/index.js')).href)
const {parseJsonPath} = await import(pathToFileURL(join(pkg, 'src/jsonpath/parse.ts')).href)
const w = JSON.parse(readFileSync(join(here, 'workloads.json'), 'utf8'))

const apply = (doc, patch) => new Mutation({mutations: [{patch}]}).apply(doc)

// The workloads must do what they claim before they are timed.
if (apply(w.dmp.doc, w.dmp.patch).body !== w.dmp.expected) throw new Error('dmp workload is wrong')
const inserted = apply(w.keyed.doc, w.keyed.patch).items
if (inserted.length !== 1001 || inserted[501]._key !== 'new') throw new Error('keyed workload is wrong')

/** Median nanoseconds per call over `samples` timed batches. */
function bench(name, fn) {
  const deadline = performance.now() + 500
  let batch = 1
  while (performance.now() < deadline) {
    for (let i = 0; i < batch; i++) fn()
    batch = Math.min(batch * 2, 1 << 20)
  }
  // Size batches to about 50 ms each.
  let t = performance.now()
  for (let i = 0; i < 100; i++) fn()
  const per = (performance.now() - t) / 100
  const n = Math.max(1, Math.round(50 / per))
  const samples = []
  for (let s = 0; s < 20; s++) {
    t = process.hrtime.bigint()
    for (let i = 0; i < n; i++) fn()
    samples.push(Number(process.hrtime.bigint() - t) / n)
  }
  samples.sort((a, b) => a - b)
  const ns = samples[samples.length >> 1]
  const shown = ns >= 1e6 ? `${(ns / 1e6).toFixed(2)} ms` : ns >= 1e3 ? `${(ns / 1e3).toFixed(2)} µs` : `${ns.toFixed(0)} ns`
  console.log(`${name.padEnd(28)} ${shown}`)
}

bench('parse_paths (9 paths)', () => {
  for (const p of w.paths) parseJsonPath(p)
})
bench('small_set_unset', () => apply(w.small.doc, w.small.patch))
bench('insert_keyed_1k', () => apply(w.keyed.doc, w.keyed.patch))
bench('dmp_10kb', () => apply(w.dmp.doc, w.dmp.patch))
bench('many_ops', () => apply(w.many.doc, w.many.patch))

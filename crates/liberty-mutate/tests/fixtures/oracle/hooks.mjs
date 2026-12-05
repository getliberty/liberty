// Lets node run @sanity/mutator straight from its TypeScript sources.
//
// The package is found at $MUTATOR_DIR, or else at
// vendor/sanity/packages/@sanity/mutator relative to the repository root
// (where `vendor/` is checked out next to `crates/`). Its dependency
// @sanity/diff-match-patch is resolved from the package itself; `debug` and
// `@sanity/types` (logging and types only) are stubbed out.
import {createRequire, registerHooks} from 'node:module'
import {existsSync} from 'node:fs'
import {dirname, resolve} from 'node:path'
import {fileURLToPath, pathToFileURL} from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
export const MUTATOR_DIR = resolve(
  process.env.MUTATOR_DIR ?? resolve(here, '../../../../../vendor/sanity/packages/@sanity/mutator'),
)
if (!existsSync(`${MUTATOR_DIR}/package.json`)) {
  throw new Error(`@sanity/mutator not found at ${MUTATOR_DIR}; set MUTATOR_DIR`)
}
const requireFromMutator = createRequire(`${MUTATOR_DIR}/package.json`)
const DMP = requireFromMutator.resolve('@sanity/diff-match-patch')

registerHooks({
  resolve(spec, ctx, next) {
    if (spec === '@sanity/diff-match-patch') return {url: pathToFileURL(DMP).href, shortCircuit: true}
    if (spec.startsWith('@sanity/types') || spec === 'debug') {
      return {url: 'data:text/javascript,export default function(){return ()=>{}}', shortCircuit: true}
    }
    if (spec.startsWith('.') && ctx.parentURL) {
      const p = fileURLToPath(new URL(spec, ctx.parentURL))
      for (const c of [p + '.ts', p + '/index.ts']) {
        if (existsSync(c)) return {url: pathToFileURL(c).href, shortCircuit: true}
      }
    }
    return next(spec, ctx)
  },
})

/** Imports a module of the package by its path inside the package. */
export const mutator = (path) => import(pathToFileURL(`${MUTATOR_DIR}/${path}`).href)

// Checks the hand-ported matcher_cases.json against @sanity/mutator: runs
// every `extract` and `extractWithPath` case and prints the ones whose
// recorded expectation differs from what the original returns.
//
// Run (from crates/liberty-mutate/tests/fixtures):
//
//   node --import ./oracle/hooks.mjs oracle/extract.mjs matcher_cases.json
import {readFileSync} from 'node:fs'
import {isDeepStrictEqual} from 'node:util'
import {mutator} from './hooks.mjs'

const {extract, extractWithPath} = await mutator('src/jsonpath/index.ts')
const cases = JSON.parse(readFileSync(process.argv[2], 'utf8'))
const run = (fn, {path, value}) => {
  try {
    return fn(path, value)
  } catch (e) {
    return {error: String(e.message)}
  }
}
let bad = 0
for (const [kind, fn] of [['extract', extract], ['extractWithPath', extractWithPath]]) {
  for (const c of cases[kind] ?? []) {
    const got = run(fn, c)
    if (!isDeepStrictEqual(JSON.parse(JSON.stringify(got)), c.expected)) {
      bad++
      console.log(kind, c.path, 'got', JSON.stringify(got), 'recorded', JSON.stringify(c.expected))
    }
  }
}
console.log(bad === 0 ? 'all cases agree with @sanity/mutator' : `${bad} cases differ`)
process.exitCode = bad === 0 ? 0 : 1

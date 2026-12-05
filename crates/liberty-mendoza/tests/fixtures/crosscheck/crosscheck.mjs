// Applies every patch of a JSON-lines file ({left, right, patch} per line,
// written by the Rust `export_cross_check_pairs` test) with mendoza-js and
// checks it yields `right`. Exits non-zero on any mismatch.
//
//   node crosscheck.mjs <pairs.jsonl>
import {readFileSync} from 'node:fs'
import {isDeepStrictEqual} from 'node:util'
import {applyPatch} from 'mendoza'

const file = process.argv[2]
if (!file) throw new Error('usage: node crosscheck.mjs <pairs.jsonl>')

const lines = readFileSync(file, 'utf8').split('\n').filter(Boolean)
let ok = 0
const failures = []
for (const line of lines) {
  const {left, right, patch} = JSON.parse(line)
  try {
    const result = applyPatch(left, patch)
    // Strict: an `undefined` value or a hole in the result is a mismatch,
    // not silently dropped as a JSON round trip would.
    if (isDeepStrictEqual(result, right)) ok++
    else failures.push(`mismatch: ${line.slice(0, 300)}`)
  } catch (error) {
    failures.push(`threw ${error}: ${line.slice(0, 300)}`)
  }
}
console.log(JSON.stringify({total: lines.length, ok, failed: failures.length}))
for (const failure of failures.slice(0, 5)) console.log(failure)
process.exit(failures.length === 0 ? 0 : 1)

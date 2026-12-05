// Applies the malformed patches of `malformed.jsonl` with mendoza-js and
// prints one JSON line per case: the result, or the error it threw.
//
//   node malformed.mjs malformed.jsonl > malformed-js.jsonl
import {readFileSync} from 'node:fs'
import {applyPatch} from 'mendoza'

const file = process.argv[2]
if (!file) throw new Error('usage: node malformed.mjs <malformed.jsonl>')

for (const line of readFileSync(file, 'utf8').split('\n').filter(Boolean)) {
  const {name, left, patch} = JSON.parse(line)
  let outcome
  try {
    outcome = {ok: applyPatch(left, patch)}
  } catch (error) {
    outcome = {error: String(error)}
  }
  console.log(JSON.stringify({name, ...outcome}))
}

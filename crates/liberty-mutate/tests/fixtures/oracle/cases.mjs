// Extracts the `cases` tables of @sanity/mutator's data-driven path tests
// (parse, tokenize, descend, toPath, arrayToJSONMatchPath) verbatim.
//
// Regenerate (from crates/liberty-mutate/tests/fixtures):
//
//   node --import ./oracle/hooks.mjs oracle/cases.mjs > path_cases.json
import {mkdtempSync, readFileSync, writeFileSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {join} from 'node:path'
import {pathToFileURL} from 'node:url'
import {MUTATOR_DIR} from './hooks.mjs'

const work = mkdtempSync(join(tmpdir(), 'mutator-cases-'))
// Where each file's table ends: the first test that uses it.
const files = {
  parse: 'Object.keys(cases)',
  tokenize: "test('Tokenization",
  descend: "describe('descend'",
  toPath: 'cases.forEach',
  arrayToJSONMatchPath: "describe('cases'",
}
const out = {}
for (const [name, cut] of Object.entries(files)) {
  let src = readFileSync(`${MUTATOR_DIR}/test/${name}.test.ts`, 'utf8')
  src = src.slice(0, src.indexOf(cut))
  src = src.replace(/^import .*$/gm, '').replace(/^import \{[\s\S]*?\} from .*$/gm, '')
  src = src.replace(/function [\s\S]*?\n}\n/g, '')
  src += '\nexport {cases}\n'
  const file = join(work, `${name}.ts`)
  writeFileSync(file, src)
  out[name] = (await import(pathToFileURL(file).href)).cases
}
console.log(JSON.stringify(out, null, 2))

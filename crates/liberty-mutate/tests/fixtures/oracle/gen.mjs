// Records the differential fixtures by running @sanity/mutator 6.26.0.
//
// Regenerate (from crates/liberty-mutate/tests/fixtures):
//
//   node --import ./oracle/hooks.mjs oracle/gen.mjs .
//
// writes differential.json, differential_random.json and patch_examples.json
// into the given directory. See hooks.mjs for where the package is found.
// Every expectation is what the original returned: {ok: document} or
// {error: message, class: "parse" | "apply"}. A parse error is one the
// original raises before touching the document (an invalid path or
// diff-match-patch text); anything else is an apply error.
import {writeFileSync} from 'node:fs'
import {mutator} from './hooks.mjs'

const {makePatches, stringifyPatches} = await import('@sanity/diff-match-patch')
const {Patcher} = await mutator('src/patch/index.ts')
const {parseJsonPath} = await mutator('src/jsonpath/parse.ts')

const outDir = process.argv[2]
if (!outDir) throw new Error('usage: node --import ./oracle/hooks.mjs oracle/gen.mjs <outdir>')

/** Every path a patch names. */
function paths(patch) {
  const out = []
  for (const key of ['set', 'setIfMissing', 'inc', 'dec', 'diffMatchPatch']) {
    if (patch[key]) out.push(...Object.keys(patch[key]))
  }
  if (patch.unset) out.push(...patch.unset)
  if (patch.insert) {
    for (const key of ['before', 'after', 'replace']) if (patch.insert[key]) out.push(patch.insert[key])
  }
  return out
}

function errorClass(patch) {
  for (const p of Array.isArray(patch) ? patch : [patch]) {
    try {
      new Patcher(p)
    } catch {
      return 'parse'
    }
    for (const path of paths(p)) {
      try {
        parseJsonPath(path)
      } catch {
        return 'parse'
      }
    }
  }
  return 'apply'
}

function run(doc, patch) {
  try {
    return {ok: new Patcher(patch).apply(structuredClone(doc))}
  } catch (e) {
    return {error: String(e.message), class: errorClass(patch)}
  }
}

// ---------- upstream examples, with what the original actually returns ----------
const exampleKinds = ['set', 'setIfMissing', 'unset', 'diffMatchPatch', 'insert', 'incDec', 'mixed']
const examples = {}
for (const kind of exampleKinds) {
  const list = (await mutator(`test/patchExamples/${kind}.ts`)).default
  examples[kind] = list.map((example) => {
    const patches = (Array.isArray(example.patch) ? example.patch : [example.patch]).map((p) => ({...p, id: 'a'}))
    const result = run({...example.before, _id: 'a'}, patches)
    if (result.ok) delete result.ok._id
    return {...example, actual: result}
  })
}
writeFileSync(`${outDir}/patch_examples.json`, JSON.stringify({
  source: '@sanity/mutator 6.26.0 test/patchExamples (MIT, see LICENSE-sanity.txt); `actual` recorded by running it',
  ...examples,
}, null, 1) + '\n')

const dmp = (a, b) => stringifyPatches(makePatches(a, b))

// ---------- handwritten ----------
const hand = []
const add = (name, doc, patch) => hand.push({name, doc: {_id: 'a', ...doc}, patch: {id: 'a', ...patch}})

add('inc through recursive descent applies twice', {a: {x: {n: 1}, n: 5}}, {inc: {'a..n': 1}})
add('inc through a range applies once per range index', {a: [{n: 1}, {n: 1}, {n: 1}]}, {inc: {'a[0:2].n': 1}})
add('set through a range past the end grows the array', {a: [1, 2, 3]}, {set: {'a[1:6]': 0}})
add('insert before a fractional index', {a: [1, 2, 3]}, {insert: {before: 'a[1.5]', items: [9]}})
add('set at a fractional index is invisible', {a: [1, 2, 3]}, {set: {'a[1.5]': 9}})
add('tokens after a path are ignored', {'a b': 1}, {set: {'a b': 9}})
add('trailing space is an error', {}, {set: {'a ': 9}})
add('dmp on a missing attribute is an error', {a: {x: 1}}, {diffMatchPatch: {'a.missing': '@@ -1 +1 @@\n-a\n+b\n'}})
add('replace with an empty range duplicates the array', {a: [1, 2]}, {insert: {replace: 'a[1:1]', items: [9]}})
add('setIfMissing union on a primitive is an error', {a: 's'}, {setIfMissing: {'a[b,c]': 1}})
add('setIfMissing union keeps only the last missing attribute', {a: {}}, {setIfMissing: {'a[b,c]': 1}})
add('insert after recursive self filter', {a: [1, 2]}, {insert: {after: '..[@==1]', items: [9]}})
add('unset by key filter', {body: [{_key: 'x', t: 1}, {_key: 'y', t: 2}]}, {unset: ['body[_key=="x"]']})
add('set by key filter deep', {body: [{_key: 'x', children: [{_key: 'c', text: 'a'}]}]}, {set: {'body[_key=="x"].children[_key=="c"].text': 'b'}})
add('set by dotted filter', {items: [{asset: {_ref: 'i1'}, v: 1}, {asset: {_ref: 'i2'}, v: 1}]}, {set: {'items[asset._ref=="i2"].v': 5}})
add('filter with string-number comparison', {a: [{n: '10'}, {n: 5}, {n: '3'}]}, {set: {'a[n > 4].hit': true}})
add('filter with string ordering', {a: [{s: 'b'}, {s: 'a'}, {s: 'c'}]}, {unset: ['a[s >= "b"]']})
add('filter with boolean', {a: [{f: true}, {f: false}]}, {set: {'a[f == true].x': 1}})
add('filter not equal', {a: [{k: 1}, {k: 2}]}, {unset: ['a[k != 1]']})
add('null compares as zero', {a: [{n: null}, {n: 1}]}, {set: {'a[n <= 0].z': 1}})
add('quoted attribute', {'my-field': 1}, {set: {"['my-field']": 2}})
add('union of attributes set', {a: {}}, {set: {'a[b,c]': 1}})
add('negative range set', {a: [1, 2, 3, 4]}, {set: {'a[-2:]': 0}})
add('range with negative step', {a: [1, 2, 3, 4]}, {unset: ['a[1:3:-1]']})
add('zero end range means length', {a: [1, 2, 3]}, {unset: ['a[1:0]']})
add('insert before range start', {a: [1, 2, 3]}, {insert: {before: 'a[1:2]', items: ['x', 'y']}})
add('insert replace union', {a: [1, 2, 3, 4]}, {insert: {replace: 'a[1,2]', items: ['x']}})
add('insert after union', {a: [1, 2, 3, 4]}, {insert: {after: 'a[0,2]', items: ['x']}})
add('insert before negative out of range', {a: [1, 2]}, {insert: {before: 'a[-5]', items: ['x']}})
add('insert after far index', {a: [1, 2]}, {insert: {after: 'a[9]', items: ['x']}})
add('insert by key', {a: [{_key: 'p'}, {_key: 'q'}]}, {insert: {after: 'a[_key=="p"]', items: [{_key: 'n'}]}})
add('insert by missing key does nothing', {a: [{_key: 'p'}]}, {insert: {after: 'a[_key=="zz"]', items: [{_key: 'n'}]}})
add('insert into a missing array does nothing', {}, {insert: {after: 'a[-1]', items: [1]}})
add('inc non-number is ignored', {a: 'x', b: 2}, {inc: {a: 1, b: 0.5}})
add('dec float', {a: 0.3}, {dec: {a: 0.1}})
add('inc union', {a: [1, 2, 3]}, {inc: {'a[0,2]': 10}})
add('inc missing attribute ignored', {a: {}}, {inc: {'a.n': 1}})
add('set root self', {a: 1}, {set: {'a[@==1]': 2}})
add('set recursive constraint on objects', {a: {b: {k: 1}}, c: [{k: 1}]}, {set: {'..[k==1].hit': true}})
add('set recursive attribute with arrays', {a: [{t: 1}, [{t: 2}]], t: 3}, {set: {'a..t': 0}})
add('unset recursive', {a: {x: 1, b: {x: 2}}}, {unset: ['..x']})
add('setIfMissing on existing null', {a: null}, {setIfMissing: {a: 1}})
add('setIfMissing deep through array index', {a: [{}]}, {setIfMissing: {'a[0].b': 1}})
add('set deep through missing array index', {a: []}, {set: {'a[0].b': 1}})
add('op order: unset then set', {a: 1}, {set: {a: 2}, unset: ['a']})
add('op order: insert then dmp', {a: ['The rabid dog']}, {insert: {before: 'a[0]', items: ['x']}, diffMatchPatch: {'a[0]': dmp('The rabid dog', 'The nice dog')}})
add('op order: inc and set', {n: 1}, {set: {n: 10}, inc: {n: 1}, dec: {n: 3}})
add('op order: setIfMissing and unset', {a: 1}, {unset: ['a'], setIfMissing: {a: 5}})
add('existence filter', {a: [{x: 1}, {y: 2}, {x: {deep: 1}}]}, {set: {'a[x?].hit': 1}})
add('dollar alias', {a: [1, 5]}, {set: {'a[$ > 2]': 0}})
add('empty union matches nothing', {a: 1}, {set: {'[]': 2}})
add('set index on object ignored', {a: {b: 1}}, {set: {'a[0]': 2}})
add('unset attribute through array', {a: [{b: 1, c: 2}]}, {unset: ['a[0].b']})
add('multiple set paths in order', {}, {set: {'a.b': 1, 'a.c': 2, a: 3}})

const texts = [
  ['The rabid dog', 'The nice dog'],
  ['Hello 😀 world', 'Hello 🎉 world'],
  ['日本語のテキストです', '日本語の新しいテキストです'],
  ['naïve café', 'naive cafe!'],
  ['😀😀😀😀', '😀😁😀😀'],
  ['', 'brand new text'],
  ['remove all of this', ''],
  ['a'.repeat(100) + 'MIDDLE' + 'b'.repeat(100), 'a'.repeat(100) + 'CENTER' + 'b'.repeat(100)],
  ['Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.',
   'Lorem ipsum dolor sit amet, adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim.'],
  ['x'.repeat(30) + 'DELETE ME PLEASE '.repeat(10) + 'y'.repeat(30), 'x'.repeat(30) + 'y'.repeat(30)],
  ['line one\nline two\n\nline four', 'line one\nline 2\n\nline four\n'],
  ['emoji 👩‍👩‍👧 family', 'emoji 👨‍👩‍👦 family'],
  ['Ünïcödé ✓ ✗ ☃', 'Unicode ✓ ☃ ✗'],
]
texts.forEach(([a, b], i) => {
  const p = dmp(a, b)
  add(`dmp exact #${i}`, {s: a}, {diffMatchPatch: {s: p}})
  // Fuzzy: the base text has drifted.
  add(`dmp fuzzy prefix #${i}`, {s: 'PREFIX ' + a}, {diffMatchPatch: {s: p}})
  add(`dmp fuzzy edited #${i}`, {s: a.replace(/o/g, '0').replace(/a/, 'á')}, {diffMatchPatch: {s: p}})
  add(`dmp fuzzy emoji #${i}`, {s: '🙂' + a + '🙂'}, {diffMatchPatch: {s: p}})
  add(`dmp unrelated #${i}`, {s: 'completely unrelated content here'}, {diffMatchPatch: {s: p}})
})
add('dmp invalid header', {s: 'x'}, {diffMatchPatch: {s: 'nonsense'}})
add('dmp invalid escape', {s: 'x'}, {diffMatchPatch: {s: '@@ -1 +1 @@\n-%E0%A4%A\n'}})
add('dmp reserved escape kept', {s: 'a%3Bb'}, {diffMatchPatch: {s: '@@ -1,5 +1,1 @@\n-a%3Bb\n+c\n'}})
add('dmp header offset inside a surrogate pair', {s: '😀abc'}, {diffMatchPatch: {s: '@@ -3,2 +3,2 @@\n-ab\n+xy\n'}})
add('dmp offset past end', {s: 'abc'}, {diffMatchPatch: {s: '@@ -50,1 +50,1 @@\n-c\n+d\n'}})
add('dmp multiple hunks', {s: 'one two three four five six seven eight nine ten eleven twelve'},
  {diffMatchPatch: {s: dmp('one two three four five six seven eight nine ten eleven twelve', 'one 2 three four five six seven 8 nine ten eleven 12')}})

const handOut = hand.map((c) => ({...c, expected: run(c.doc, c.patch)}))
writeFileSync(`${outDir}/differential.json`, JSON.stringify({
  source: 'Inputs written for Liberty; expected results recorded from @sanity/mutator 6.26.0 (MIT, see LICENSE-sanity.txt)',
  cases: handOut,
}, null, 1) + '\n')

// ---------- random corpus ----------
let seed = 20261202
const rnd = () => ((seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648)
const pick = (xs) => xs[Math.floor(rnd() * xs.length)]
const int = (a, b) => a + Math.floor(rnd() * (b - a + 1))
const keys = ['a', 'b', 'c', '_key', 'n']
function value(depth) {
  const r = rnd()
  if (depth <= 0 || r < 0.35) return pick([null, true, false, 0, 1, 2, -3, 7.5, 'x', 'k1', 'The rabid dog', 'é😀'])
  if (r < 0.65) return Array.from({length: int(0, 4)}, () => value(depth - 1))
  const o = {}
  for (let i = int(0, 3); i > 0; i--) o[pick(keys)] = value(depth - 1)
  if (rnd() < 0.3) o._key = pick(['k1', 'k2'])
  return o
}
function step() {
  return pick([
    () => '.' + pick(keys),
    () => `[${int(-3, 4)}]`,
    () => `[${pick(['', int(-3, 3)])}:${pick(['', int(-3, 5)])}]`,
    () => `[${int(0, 3)},${int(0, 3)}]`,
    () => `[${pick(keys)},${pick(keys)}]`,
    () => `[_key=="${pick(['k1', 'k2'])}"]`,
    () => `[@ ${pick(['==', '!=', '>', '<', '>=', '<='])} ${pick(['1', '2', '"x"', 'true'])}]`,
    () => `[${pick(keys)} ${pick(['==', '>', '<='])} ${pick(['1', '"x"', 'null'.slice(0, 0) + '2'])}]`,
    () => `[${pick(keys)}?]`,
    () => '..' + pick(keys),
  ])()
}
function path() {
  let p = pick(keys)
  for (let i = int(0, 3); i > 0; i--) p += step()
  return p
}
const random = []
for (let i = 0; i < 400; i++) {
  const doc = {_id: 'a'}
  for (let k = int(1, 4); k > 0; k--) doc[pick(keys)] = value(3)
  const p = path()
  const kind = int(0, 7)
  let patch
  if (kind === 0) patch = {set: {[p]: value(2)}}
  else if (kind === 1) patch = {setIfMissing: {[p]: value(2)}}
  else if (kind === 2) patch = {unset: [p]}
  else if (kind === 3) patch = {inc: {[p]: pick([1, 2, 0.5])}}
  else if (kind === 4) patch = {dec: {[p]: pick([1, 3])}}
  else if (kind === 5) patch = {diffMatchPatch: {[p]: dmp('The rabid dog', 'The nice dog')}}
  else patch = {insert: {[pick(['before', 'after', 'replace'])]: p, items: [value(1)]}}
  patch.id = 'a'
  random.push({name: `random #${i}`, doc, patch, expected: run(doc, patch)})
}
writeFileSync(`${outDir}/differential_random.json`, JSON.stringify({
  source: 'Seeded random inputs; expected results recorded from @sanity/mutator 6.26.0 (MIT, see LICENSE-sanity.txt)',
  cases: random,
}) + '\n')
console.log('hand', handOut.length, 'random', random.length,
  'random errors', random.filter((c) => c.expected.error).length)

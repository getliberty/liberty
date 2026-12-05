// Benchmark workloads shared by `benches/mutate.rs` and `mutator.mjs`.
//
// `node workloads.mjs > workloads.json` regenerates the JSON; the output is
// deterministic. Needs no dependencies: the diffMatchPatch text is written
// by hand-rolled `@@` hunks over ASCII text, checked by `mutator.mjs`.

const words = (
  'sanity content lake document patch mutation dataset query groq portable ' +
  'text block span mark annotation reference asset image file slug title ' +
  'author category release draft published revision transaction listener'
).split(' ')

let seed = 7
const rnd = () => ((seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648)
const word = () => words[Math.floor(rnd() * words.length)]
const sentence = (n) => Array.from({length: n}, word).join(' ')

function block(key, text) {
  return {
    _key: key,
    _type: 'block',
    style: 'normal',
    markDefs: [],
    children: [{_key: `${key}s1`, _type: 'span', marks: [], text}],
  }
}

function article(id) {
  return {
    _id: id,
    _type: 'article',
    _rev: 'rev1',
    title: 'Patching documents at speed',
    subtitle: 'An old subtitle',
    slug: {_type: 'slug', current: 'patching-documents-at-speed'},
    author: {_type: 'reference', _ref: 'author-1'},
    categories: [
      {_key: 'c1', _type: 'reference', _ref: 'category-1'},
      {_key: 'c2', _type: 'reference', _ref: 'category-2'},
    ],
    seo: {title: 'Patching', description: 'Old description'},
    views: 10,
    body: Array.from({length: 8}, (_, i) => block(`b${i}`, sentence(20))),
  }
}

// 1. A small document, a typical edit: set two fields, unset one.
const small = {
  doc: article('article-1'),
  patch: {
    id: 'article-1',
    set: {title: 'Patching documents faster', 'seo.description': 'New description'},
    unset: ['subtitle'],
  },
}

// 2. Insert after one item of a 1000-item keyed array.
const keyed = {
  doc: {
    _id: 'list-1',
    _type: 'list',
    items: Array.from({length: 1000}, (_, i) => ({
      _key: `k${i}`,
      _type: 'item',
      title: `Item ${i}`,
      n: i,
    })),
  },
  patch: {
    id: 'list-1',
    insert: {after: 'items[_key=="k500"]', items: [{_key: 'new', _type: 'item', title: 'New', n: -1}]},
  },
}

// 3. diffMatchPatch on a 10 KB string: five small replacements.
let text = ''
while (text.length < 10_000) text += sentence(12) + '. '
text = text.slice(0, 10_000)
const edits = [500, 2500, 5000, 7500, 9500]
let hunks = ''
let after = text
let shift = 0
for (const at of edits) {
  // Context of 4 characters each side, as diff-match-patch writes it.
  const before = text.slice(at - 4, at)
  const removed = text.slice(at, at + 6)
  const trailing = text.slice(at + 6, at + 10)
  const inserted = 'EDITED!'
  const enc = (s) => encodeURI(s).replace(/%20/g, ' ')
  hunks +=
    `@@ -${at - 3},14 +${at - 3 + shift},15 @@\n` +
    ` ${enc(before)}\n-${enc(removed)}\n+${enc(inserted)}\n ${enc(trailing)}\n`
  shift += inserted.length - removed.length
}
for (const at of [...edits].reverse()) {
  after = after.slice(0, at) + 'EDITED!' + after.slice(at + 6)
}
const dmp = {
  doc: {_id: 'post-1', _type: 'post', body: text},
  patch: {id: 'post-1', diffMatchPatch: {body: hunks}},
  expected: after,
}

// 4. One patch with many operations on an article.
const manySet = {}
for (let i = 0; i < 30; i++) manySet[`fields.f${i}`] = `value ${i}`
for (let i = 0; i < 8; i++) manySet[`body[_key=="b${i}"].children[_key=="b${i}s1"].text`] = sentence(5)
const many = {
  doc: {
    ...article('article-2'),
    fields: Object.fromEntries(Array.from({length: 30}, (_, i) => [`f${i}`, `old ${i}`])),
    counters: {a: 1, b: 2, c: 3, d: 4, e: 5},
  },
  patch: {
    id: 'article-2',
    setIfMissing: {'meta': {}, 'meta.tags': [], 'seo.keywords': []},
    set: manySet,
    unset: ['subtitle', 'fields.f29', 'categories[_key=="c2"]'],
    inc: {'counters.a': 1, 'counters.b': 2, 'counters.c': 3, views: 1},
    dec: {'counters.d': 1, 'counters.e': 2},
    insert: {after: 'body[-1]', items: [block('b8', sentence(10))]},
  },
}

const paths = [
  'title',
  'seo.description',
  'body[_key=="b3"].children[_key=="b3s1"].text',
  'items[_key=="k500"]',
  'items[-1]',
  'items[2:10].n',
  '..[_ref?]._ref',
  "[title, 'odd-name', subtitle]",
  'members[age >= 50 ].name',
]

console.log(JSON.stringify({small, keyed, dmp, many, paths}))

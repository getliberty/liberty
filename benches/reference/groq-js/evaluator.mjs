// groq-js side of crates/liberty-groq/benches/evaluator.rs: the same
// dataset and queries. Prints, per workload, the SHA-256 of the result's
// canonical JSON (object keys sorted, recursively), which the Rust bench
// asserts before timing, and the mean time per evaluation.
//
// Usage: node benches/reference/groq-js/evaluator.mjs <groq-js package dir> [workload]
// Pass references for the five shared reference-list cases. Both subqueries
// scan the whole dataset per row and can take several minutes per run.
// groq-js 2.0.4 is vendored with the pinned Studio checkout under
// node_modules/.pnpm/groq-js@2.0.4/node_modules/groq-js.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

const dir = process.argv[2];
if (!dir) {
  throw new Error('usage: evaluator.mjs <groq-js package dir> [workload]');
}
const { parse, evaluate } = await import(`${dir}/dist/index.js`);

function dataset(n) {
  const docs = [];
  for (let i = 0; i < n; i++) {
    const kind = i % 4;
    const score = (i * 7919) % 10007;
    if (kind === 0) {
      docs.push({ _id: `author-${i}`, _type: 'author', name: `Author ${i}`, n: score });
    } else if (kind === 1) {
      docs.push({ _id: `category-${i}`, _type: 'category', title: `Category ${i}`, n: score });
    } else {
      const year = 2015 + (i % 12);
      docs.push({
        _id: `post-${i}`,
        _type: 'post',
        title: `Post ${i} about groq`,
        slug: { _type: 'slug', current: `post-${i}` },
        publishedAt: `${year}-0${1 + (i % 9)}-1${i % 10}T12:00:00Z`,
        n: score,
        author: { _type: 'reference', _ref: `author-${i - kind}` },
        categories: [{ _type: 'reference', _key: 'c', _ref: `category-${i - kind + 1}` }],
        body: [{ _type: 'block', _key: 'b', style: 'normal', children: [{ _type: 'span', _key: 's', text: `Body ${i}`, marks: [] }], markDefs: [] }],
      });
    }
  }
  return docs;
}

/// Object keys sorted (by UTF-16 code units, which equals code point order
/// for these ASCII keys), recursively; arrays keep their order.
function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value !== null && typeof value === 'object') {
    return Object.fromEntries(
      Object.keys(value).sort().map((key) => [key, canonical(value[key])]),
    );
  }
  return value;
}

const QUERIES = {
  filter: '*[_type == "post" && defined(slug) && publishedAt < $now]',
  order_top: '*[_type == "post"] | order(n desc)[0...20]',
  join: '*[_type == "post"]{_id, title, "author": author->name}',
  subquery: '*[_type == "post" && author._ref in *[_type == "author" && n < 5000]._id]',
  count: 'count(*[_type == "post" && n > 5000])',
};

const data = dataset(10000);
const spec = JSON.parse(readFileSync(new URL('./references.json', import.meta.url), 'utf8'));
const authors = data.filter(doc => doc._type === 'author').map(doc => doc._id);
const lists = new Map();
for (const { name, authors: count, copies } of spec.lists) {
  const key = `references_${name}`;
  QUERIES[key] = spec.query;
  lists.set(key, Array(copies).fill(authors.slice(0, count)).flat());
}
QUERIES.references_shared = spec.shared;
const filter = process.argv[3];
for (const [name, q] of Object.entries(QUERIES)) {
  const group = filter === 'references' && name.startsWith('references_');
  if (filter && filter !== name && !group) continue;
  const params = lists.has(name) ? { ids: lists.get(name) } : { now: '2022-01-01T00:00:00Z' };
  const tree = parse(q);
  const run = async () => (await evaluate(tree, { dataset: data, params })).get();
  const result = await run();
  const digest = createHash('sha256').update(JSON.stringify(canonical(result))).digest('hex');
  // The join and both subqueries are quadratic in groq-js: two timed runs, no warm-up.
  const slow = name === 'join' || name === 'subquery' || name === 'references_shared';
  for (let i = 0; i < (slow ? 0 : 5); i++) await run();
  const iterations = slow ? 2 : 50;
  const t0 = performance.now();
  for (let i = 0; i < iterations; i++) await run();
  const ms = (performance.now() - t0) / iterations;
  console.log(`${name}\tsha256=${digest}\t${ms.toFixed(3)} ms`);
}

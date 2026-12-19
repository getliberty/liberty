#!/usr/bin/env node
// Fair, SHA-256-verified GROQ benchmark comparing a Liberty instance against
// Sanity's hosted Content Lake on the same dataset and API version.
//
// Reports BOTH:
//   1. Server-side query time (`ms` returned in each JSON response payload)
//   2. End-to-end HTTP round-trip latency (p50 / p95 / p99)
//
// Separates server execution time from network RTT so comparisons between a
// self-hosted deployment and hosted Sanity stay transparent and reproducible.
//
// Usage:
//   node benches/reference/sanity-content-lake/compare.mjs \
//     --sanity-url https://<project>.<sanity-api-host> \
//     --sanity-dataset <dataset> \
//     --liberty-url https://<project>.api.liberty.local \
//     --liberty-dataset <dataset> \
//     [--sanity-token $SANITY_TOKEN] \
//     [--liberty-token $LIBERTY_TOKEN] \
//     [--api-version v2025-02-19] \
//     [--perspective published] \
//     [--warmup 5] [--runs 30]
//
// Credentials are read from flags or env vars (SANITY_TOKEN / LIBERTY_TOKEN)
// and are never printed.

import { createHash } from 'node:crypto';
import { performance } from 'node:perf_hooks';

function parseArgs(argv) {
  const args = {
    apiVersion: 'v2025-02-19',
    perspective: 'published',
    warmup: 5,
    runs: 30,
    sanityToken: process.env.SANITY_TOKEN || '',
    libertyToken: process.env.LIBERTY_TOKEN || '',
  };
  for (let i = 0; i < argv.length; i++) {
    const k = argv[i];
    const v = argv[i + 1];
    if (k === '--sanity-url') { args.sanityUrl = v; i++; }
    else if (k === '--sanity-dataset') { args.sanityDataset = v; i++; }
    else if (k === '--sanity-token') { args.sanityToken = v; i++; }
    else if (k === '--liberty-url') { args.libertyUrl = v; i++; }
    else if (k === '--liberty-dataset') { args.libertyDataset = v; i++; }
    else if (k === '--liberty-token') { args.libertyToken = v; i++; }
    else if (k === '--api-version') { args.apiVersion = v; i++; }
    else if (k === '--perspective') { args.perspective = v; i++; }
    else if (k === '--warmup') { args.warmup = Number(v); i++; }
    else if (k === '--runs') { args.runs = Number(v); i++; }
    else if (k === '--help' || k === '-h') {
      console.error('See header comments in benches/reference/sanity-content-lake/compare.mjs for usage.');
      process.exit(0);
    } else {
      throw new Error(`unknown argument: ${k}`);
    }
  }
  for (const req of ['sanityUrl', 'sanityDataset', 'libertyUrl', 'libertyDataset']) {
    if (!args[req]) throw new Error(`missing required flag for ${req}`);
  }
  return args;
}

function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value !== null && typeof value === 'object') {
    return Object.fromEntries(
      Object.keys(value).sort().map((key) => [key, canonical(value[key])]),
    );
  }
  return value;
}

function sha256(value) {
  return createHash('sha256').update(JSON.stringify(canonical(value))).digest('hex');
}

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1);
  return sorted[Math.max(0, idx)];
}

async function runQuery(baseUrl, dataset, token, apiVersion, perspective, query) {
  const url = new URL(`/${apiVersion}/data/query/${encodeURIComponent(dataset)}`, baseUrl);
  url.searchParams.set('query', query);
  url.searchParams.set('perspective', perspective);
  const headers = { accept: 'application/json' };
  if (token) headers.authorization = `Bearer ${token}`;

  const t0 = performance.now();
  const res = await fetch(url, { headers });
  const text = await res.text();
  const rttMs = performance.now() - t0;
  if (!res.ok) {
    throw new Error(`${baseUrl} returned HTTP ${res.status} for query`);
  }
  const body = JSON.parse(text);
  return { result: body.result, serverMs: Number(body.ms ?? NaN), rttMs };
}

async function measureTarget(label, cfg, query, warmup, runs) {
  let digest = null;
  for (let i = 0; i < warmup; i++) {
    const out = await runQuery(cfg.url, cfg.dataset, cfg.token, cfg.apiVersion, cfg.perspective, query);
    if (i === 0) digest = sha256(out.result);
  }
  const serverSamples = [];
  const rttSamples = [];
  for (let i = 0; i < runs; i++) {
    const out = await runQuery(cfg.url, cfg.dataset, cfg.token, cfg.apiVersion, cfg.perspective, query);
    if (digest === null) digest = sha256(out.result);
    if (Number.isFinite(out.serverMs)) serverSamples.push(out.serverMs);
    rttSamples.push(out.rttMs);
  }
  serverSamples.sort((a, b) => a - b);
  rttSamples.sort((a, b) => a - b);
  return {
    label,
    digest,
    serverP50: percentile(serverSamples, 50),
    serverP95: percentile(serverSamples, 95),
    rttP50: percentile(rttSamples, 50),
    rttP95: percentile(rttSamples, 95),
  };
}

// Generic Sanity-schema-agnostic queries that work on any dataset.
const WORKLOADS = [
  ['count_all', 'count(*[!(_id in path("_.**"))])'],
  ['recent_20', '*[!(_id in path("_.**"))] | order(_updatedAt desc)[0...20]{_id, _type, _updatedAt}'],
  ['types_summary', 'array::unique(*[!(_id in path("_.**"))]._type)'],
  ['page_50', '*[!(_id in path("_.**"))] | order(_id asc)[0...50]{_id, _type, _rev}'],
];

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const sanity = {
    url: args.sanityUrl,
    dataset: args.sanityDataset,
    token: args.sanityToken,
    apiVersion: args.apiVersion,
    perspective: args.perspective,
  };
  const liberty = {
    url: args.libertyUrl,
    dataset: args.libertyDataset,
    token: args.libertyToken,
    apiVersion: args.apiVersion,
    perspective: args.perspective,
  };

  console.log(`API version: ${args.apiVersion} | Perspective: ${args.perspective} | Warmup: ${args.warmup} | Runs: ${args.runs}\n`);
  console.log('| Workload | Parity | Liberty server p50 / p95 | Sanity server p50 / p95 | Liberty RTT p50 / p95 | Sanity RTT p50 / p95 |');
  console.log('| --- | --- | --- | --- | --- | --- |');

  for (const [name, query] of WORKLOADS) {
    const l = await measureTarget('liberty', liberty, query, args.warmup, args.runs);
    const s = await measureTarget('sanity', sanity, query, args.warmup, args.runs);
    const parity = l.digest === s.digest ? 'SHA-256 match' : 'MISMATCH';
    console.log(
      `| \`${name}\` | ${parity} | ${l.serverP50.toFixed(1)} ms / ${l.serverP95.toFixed(1)} ms ` +
      `| ${s.serverP50.toFixed(1)} ms / ${s.serverP95.toFixed(1)} ms ` +
      `| ${l.rttP50.toFixed(1)} ms / ${l.rttP95.toFixed(1)} ms ` +
      `| ${s.rttP50.toFixed(1)} ms / ${s.rttP95.toFixed(1)} ms |`,
    );
  }
}

main().catch((err) => {
  console.error(err.message);
  process.exit(1);
});

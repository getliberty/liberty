# Benchmarks

All measurements below were collected on a single workstation with zero concurrent builds or background load. Every comparison between two implementations asserts **canonical JSON SHA-256 output parity** before timing.

## Test environment

- **Machine:** Apple M1 Pro (10 cores, 32 GB RAM, macOS)
- **Rust:** `rustc 1.100.1` (`--release` / Criterion bench profile)
- **Database:** PostgreSQL 18 (Docker, local loopback)
- **Node.js:** `v26.15.1` with Sanity's official `groq-js@2.0.4`
- **API version:** `v2025-02-19` (`published` perspective)

---

## 1. Liberty over HTTP (PostgreSQL 18)

A 2,000-document CMS dataset (500 authors, 500 categories, 1,000 posts with Portable Text, slugs, dates, scores, and cross-document references) in a local release `liberty` server. **Server** is the `ms` field of each response, **HTTP** the round trip a client on the same machine observed.

### GROQ reads (warmup = 5, measured = 25 runs per query)

| Workload | Server p50 / p95 | HTTP p50 / p95 |
| --- | --- | --- |
| `point_lookup` (`*[_id == "post-502"][0]`) | 3.0 ms / 12.0 ms | 5.6 ms / 14.5 ms |
| `type_count` (`count(*[_type == "post" && n > 5000])`) | 16.0 ms / 19.0 ms | 17.2 ms / 20.0 ms |
| `filtered_list` (`_type`, `defined(slug)`, `publishedAt < $now`, top 20) | 18.0 ms / 19.0 ms | 19.2 ms / 20.9 ms |
| `ordered_top20` (`*[_type == "post"] \| order(n desc)[0...20]`) | 13.0 ms / 17.0 ms | 14.9 ms / 19.6 ms |
| `author_join_20` (top 20 posts + `author->name`) | 11.0 ms / 19.0 ms | 13.2 ms / 20.8 ms |
| `subquery_in` (`author._ref in *[_type == "author" && n < 5000]._id`) | 16.0 ms / 37.0 ms | 17.3 ms / 38.4 ms |
| `multi_join_100` (100 posts + `author->{}` + `categories[]->title`) | 24.0 ms / 30.0 ms | 25.6 ms / 30.9 ms |

Twenty sequential single-document `patch` mutations with `visibility=sync` took 6.3 ms at p50 and 18.6 ms at p95 over HTTP.

Liberty indexes system fields (`_id`, `_type`, `_updatedAt`). A filter or sort on another field, such as `n` here, reads every candidate document until you [add an index for it](performance.md#index-the-attributes-you-query).

---

## 2. GROQ Engine: `liberty-groq` (Rust) vs. `groq-js@2.0.4` (Node.js)

Both engines evaluate identical queries in memory over the same 10,000-document Sanity-shaped dataset (2,500 authors, 2,500 categories, 5,000 posts with Portable Text and references). Both verify identical SHA-256 canonical JSON output digests before timing.

| Workload (10,000 docs, SHA-256 verified) | `liberty-groq` (Rust) | `groq-js@2.0.4` (Node 26) | Speedup |
| --- | --- | --- | --- |
| `filter` (`*[_type == "post" && defined(slug) && publishedAt < $now]`) | **1.32 ms** | 29.41 ms | **22.3×** |
| `order_top` (`*[_type == "post"] \| order(n desc)[0...20]`) | **1.61 ms** | 15.14 ms | **9.4×** |
| `count` (`count(*[_type == "post" && n > 5000])`) | **1.02 ms** | 19.06 ms | **18.6×** |
| `join` (`*[_type == "post"]{_id, title, "author": author->name}`) | **3.14 ms** | 2,194.84 ms | **699×** (hash join vs. O(N²)) |
| `subquery` (`*[_type == "post" && author._ref in *[_type == "author" && n < 5000]._id]`) | **1.81 ms** | > 60,000 ms (O(N²)) | **> 30,000×** (subquery sharing + hashed `in`) |

Reproduce locally:

```sh
cargo bench -p liberty-groq --bench evaluator -- '^evaluate/(filter|order_top|count|join|subquery)$'
node benches/reference/groq-js/evaluator.mjs <path-to-groq-js>
```

---

## 3. Core Engine Microbenchmarks (Criterion)

### Document value model: `liberty-value` vs. `serde_json::Value`

`liberty-value` uses structural sharing and rope arrays so patching large documents while retaining the original (for diffs, history, and transaction rollbacks) avoids full-document clones.

| Workload (`keyed10k` — 10,000-element keyed array) | `liberty-value` | `serde_json::Value` | Speedup |
| --- | --- | --- | --- |
| `parse` | **4.22 ms** | 6.96 ms | **1.65×** |
| `set_one` (keeping original) | **48.9 µs** | 2.85 ms | **58×** |
| `set_one` (owned) | **51.9 µs** | 150.9 µs | **2.9×** |
| `patch51` (51 ops, keeping original) | **6.79 µs** | 2.74 ms | **404×** |

### Mendoza diff/patch (`liberty-mendoza`) & image URL parser (`liberty-image`)

| Workload | Median latency | Notes |
| --- | --- | --- |
| `mendoza` `apply_patch` (`small` doc) | **356 ns** | Wire patch application |
| `mendoza` `apply_patch` (`pt_1k_span_edit`, 1,000-block Portable Text) | **645 ns** | Sub-microsecond patch apply |
| `mendoza` `apply_patch` (`keyed_10k_insert_move`, 10k-element array) | **313 ns** | Structural sharing |
| `mendoza` `create_patch_shared` (`pt_1k_span_edit`) | **258 µs** | vs. 5.94 ms unshared (**23×** via pointer-equality short-circuit) |
| `image` `params/parse_10` (10-parameter Studio image URL) | **1.07 µs** | Budget ceiling: 2.0 µs |

Reproduce locally:

```sh
cargo bench -p liberty-value --bench value
cargo bench -p liberty-mendoza --bench mendoza
cargo bench -p liberty-image --bench params
```

See the [performance guide](performance.md) for algorithm complexity standards, build profiles, and the full 1M-document `read-path` and `write-path` PostgreSQL 18 benchmark harnesses.

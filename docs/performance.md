# Performance guide

For measured results (Liberty vs. Sanity Content Lake, `liberty-groq` vs.
`groq-js`, `liberty-value` vs. `serde_json`, and Mendoza/image timings), see
[benchmarks](benchmarks.md).

## Algorithm standard

Describe what grows with the input. For example, a query that returns ten
documents can still scan a million candidates. Record the candidate count,
result count and bytes read separately.

- State the time and peak auxiliary space complexity for the common case
  and the worst case. Define each variable and identify the resource limit
  that bounds memory or concurrency.
- Include work outside the main loop, especially database round trips,
  allocations, copying and contention. For a cache, measure hits and misses.
- Add a correctness test and, where possible, a deterministic bound on work
  such as rows visited or calls to the document source. Timing assertions on
  shared CI machines are sensitive to unrelated load.

## Index the attributes you query

Every database has indexes on `_id`, `_type` and, within a type, `_updatedAt`. A filter or
`order()` on another attribute reads every candidate document until an operator
adds an index for it:

```sh
liberty index create slug.current          # ==, in and order(slug.current)
liberty index create "publishedAt desc"    # order(publishedAt desc), and ==
liberty index create "references()"        # references("id"), references($ids)
liberty index list
liberty index drop slug.current
```

- **What an attribute index serves:** `==` and `in` against constants or
  parameters, in either direction, and `order()` in the index's direction. It
  helps most together with `_type == "..."`. A path is letters, digits and `_`
  joined by dots; array elements such as `tags[0]` have no index.
- **What it does not serve:** `null`, and strings longer than an index row
  holds. Those queries return the same results without the index.
- **`references()`** needs ids known before the scan. An id computed per
  document, as in `references(^._id)`, does not use this index.
- **Restart servers after a change.** `liberty serve` reads which indexes exist
  at startup. Dropping an index a running server still uses is safe: results
  stay the same, only slower.
- **Cost:** each index takes disk space and adds work to every write.

Liberty never creates these on its own and knows no attribute names: which
ones a dataset needs depends on its queries. To decide:

1. Find a slow query you run often, and run it in the Console playground,
   which shows its timing and the SQL it became.
2. Look at the attributes it compares with `==` or `in`, or passes first to
   `order()`. Prefer one with many different values (a slug, a date, an email)
   over one with a few (a status, a boolean), which narrows the scan little.
3. Create the index, restart the server and run the query again. Drop the
   index if the timing did not improve.

Building and dropping block neither reads nor writes. A build that is
interrupted is ignored; run the command again to replace it.

## Benchmarking

Run a focused benchmark before and after the change on the same machine.
For example, the [GROQ evaluator benchmark](../crates/liberty-groq/benches/evaluator.rs)
uses a generated dataset and checks result digests before timing queries.

```sh
cargo bench -p liberty-groq --bench evaluator -- --save-baseline before
# Apply the change in the same checkout and keep the same target directory.
cargo bench -p liberty-groq --bench evaluator -- --baseline before
```

Record the revisions, toolchain, hardware, workload and sample count.
Repeat noisy measurements and report the spread. When testing a running
service, also record the dataset size, concurrency, error rate and tail
latency. For writes, distinguish commit latency from the time until a
reader on another node can observe the change. Verify the returned data.

## Build profiles

The [workspace manifest](../Cargo.toml) defines the build profiles.
Use the same profile for both sides of a comparison.

| Goal | Command |
| --- | --- |
| Everyday development with incremental compilation | `cargo build -p liberty-server` |
| Optimized local run | `cargo build --release -p liberty-server` |
| Optimized build with full debug symbols | `cargo build --profile profiling -p liberty-server` |
| Distribution build with link-time optimization | `cargo build --profile dist -p liberty-server` |

### Limited disk space

For a disposable checkout, set these variables in the current shell
before the first build. They reduce build artifacts at the cost of slower
incremental rebuilds and less diagnostic information.

```sh
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
```

Use `du -sh target` to inspect the default build directory. Switching
profiles can leave multiple builds on disk. Close the shell to return to
the default settings.

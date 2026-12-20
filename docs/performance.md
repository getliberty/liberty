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

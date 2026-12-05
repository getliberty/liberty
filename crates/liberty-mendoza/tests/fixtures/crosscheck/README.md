# Cross-check and comparison benchmarks

External harnesses, not run by `cargo test`. Pinned upstreams: mendoza-js
`6.0.0` (npm, `package.json`) and sanity-io/mendoza `530f2f5` (Go,
`go/go.mod`).

```sh
# 1. Export generated pairs, and the benchmark workloads (the bench binary
#    writes them, then runs our benchmarks).
OUT=$(mktemp -d)
CROSSCHECK_OUT=$OUT/pairs.jsonl \
  cargo test -p liberty-mendoza --test it exports -- --ignored
WORKLOADS_OUT=$OUT cargo bench -p liberty-mendoza          # ours

# 2. mendoza-js must reproduce `right` from every patch we emit.
cd crates/liberty-mendoza/tests/fixtures/crosscheck
npm install --no-save --no-package-lock
node crosscheck.mjs $OUT/pairs.jsonl

# 3. Benchmarks on the same workloads.
node bench.mjs $OUT                                  # mendoza-js apply
BATCH_TIMING=1 cargo bench -p liberty-mendoza          # ours, timed as bench.mjs
(cd go && WORKLOADS=$OUT go test -bench . -benchtime 2s)  # Go create + apply
```

Malformed slice patches (`malformed.jsonl`) and what each reference does
with them, recorded for `conformance::malformed` (re-record after a pin
bump; never edit the outcome files by hand):

```sh
node malformed.mjs malformed.jsonl > malformed-js.jsonl
(cd go && go test -run Malformed -v | grep '^{' > ../malformed-go.jsonl)
```

Run ours and mendoza-js alternately (several rounds) and note the load
average: on a busy machine only interleaved ratios mean anything.

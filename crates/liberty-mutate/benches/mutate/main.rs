//! Path parsing and patch application on realistic Sanity documents,
//! against `@sanity/mutator` (`tests/fixtures/bench/mutator.mjs` runs the
//! same workloads; `workload.rs` checks what they do before timing), and
//! reading path maps of 1k to 80k paths (`read_path_map`).
//!
//! ```text
//! cargo bench -p liberty-mutate --bench mutate [-- <filter>]
//! ```
//!
//! * `kept`: what the JS benchmark measures. The patch is read from JSON
//!   and compiled (as `new Mutation(...)` parses it) and applied under
//!   `Semantics::MutatorJs` to an O(1) clone of the document, which is
//!   kept: JS's immutable accessor shares untouched subtrees, and so does
//!   path copying here.
//! * `owned`: as `kept`, applied to a document nothing else shares (one
//!   freshly loaded from storage, parsed outside the timing), so it is
//!   edited in place.
//! * `compiled`: as `owned`, with the patch compiled once up front (a
//!   server applying one patch to many documents), still `MutatorJs`.
//! * `lake`: as `compiled`, under `Semantics::ContentLake`: what the
//!   semantics alone change.

mod workload;

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use liberty_mutate::path::Path;
use liberty_mutate::{Patch, Semantics, apply};
use serde::Deserialize;

use crate::workload::Workload;

fn parse_paths(c: &mut Criterion) {
    let paths: Vec<String> = workload::file()["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::to_owned))
        .collect();
    c.bench_function("parse_paths (9 paths)", |b| {
        b.iter(|| {
            for path in &paths {
                black_box(Path::parse(black_box(path)).ok());
            }
        });
    });
}

/// Deserializes, compiles and applies, as `new Mutation(...).apply(doc)`.
fn parse_and_apply(w: &Workload, doc: liberty_value::Value) -> Option<liberty_value::Value> {
    let patch = Patch::deserialize(black_box(&w.raw_patch)).ok()?;
    let compiled = patch.into_compiled().ok()?;
    apply(doc, &compiled, Semantics::MutatorJs).ok()
}

fn workload(c: &mut Criterion, w: &Workload) {
    c.bench_function(&format!("{}/kept", w.label), |b| {
        b.iter(|| parse_and_apply(w, black_box(&w.doc).clone()));
    });
    c.bench_function(&format!("{}/owned", w.label), |b| {
        b.iter_batched(
            || w.owned_doc(),
            |owned| parse_and_apply(w, owned),
            BatchSize::PerIteration,
        );
    });
    for (variant, semantics) in [
        ("compiled", Semantics::MutatorJs),
        ("lake", Semantics::ContentLake),
    ] {
        c.bench_function(&format!("{}/{variant}", w.label), |b| {
            b.iter_batched(
                || w.owned_doc(),
                |owned| apply(owned, black_box(&w.compiled), semantics).ok(),
                BatchSize::PerIteration,
            );
        });
    }
}

/// Reading a `set` of n distinct paths from JSON text, as `/mutate` does:
/// finding repeated paths must stay O(1) per path at a 10 MiB body.
fn read_path_maps(c: &mut Criterion) {
    let mut group = c.benchmark_group("read_path_map");
    group.sample_size(10);
    for n in [1_000, 10_000, 80_000] {
        let fields: Vec<String> = (0..n).map(|i| format!(r#""p{i}":1"#)).collect();
        let body = format!(r#"{{"id":"a","set":{{{}}}}}"#, fields.join(","));
        group.bench_function(format!("{n} paths"), |b| {
            b.iter(|| serde_json::from_str::<Patch>(black_box(&body)).ok());
        });
    }
    group.finish();
}

fn benches(c: &mut Criterion) {
    parse_paths(c);
    read_path_maps(c);
    for w in workload::all() {
        workload(c, &w);
    }
}

criterion_group!(mutate, benches);
criterion_main!(mutate);

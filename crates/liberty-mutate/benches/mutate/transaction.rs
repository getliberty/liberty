//! Planning one transaction of one patch on the bench workloads, the
//! server's per-request work for a Studio edit (one keystroke is one
//! `diffMatchPatch` transaction on `dmp_10kb`). Compare with
//! `tests/fixtures/bench/mutator.mjs` (`@sanity/mutator`'s
//! `new Mutation(...).apply(doc)` on the same workloads).
//!
//! ```text
//! cargo bench -p liberty-mutate --bench transaction [-- <filter>]
//! ```
//!
//! * `<label>/apply`: the compiled patch alone, to a kept clone: the floor.
//! * `<label>/planned`: `plan_transaction` of the compiled patch over the
//!   stored document (view, revision check, system fields, results).
//! * `<label>/request`: as `planned`, with the patch read from JSON and
//!   compiled first: what a request costs, and what the JS bench times.
//!
//! Allocation counts are gated by `transaction_budget.rs` in `unit`.

mod stored;
mod workload;

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use liberty_core::TransactionId;
use liberty_mutate::{Mutation, Patch, Semantics, apply};
use serde::Deserialize;

use crate::stored::{Rows, TXN, clock, for_id, plan};
use crate::workload::Workload;

fn transaction(c: &mut Criterion, w: &Workload) {
    let txn: TransactionId = TXN.parse().unwrap_or_else(|e| panic!("{e}"));
    let now = clock();
    let (mutation, row) = for_id(
        w,
        w.doc.get("_id").and_then(|id| id.as_str()).unwrap_or("doc"),
    );
    let Mutation::Patch(compiled) = &mutation else {
        panic!("the workloads are patches")
    };
    let body = row.1.body.clone();
    let rows = Rows(vec![row]);
    c.bench_function(&format!("{}/apply", w.label), |b| {
        b.iter(|| apply(black_box(&body).clone(), compiled, Semantics::ContentLake));
    });
    let mutations = [mutation.clone()];
    c.bench_function(&format!("{}/planned", w.label), |b| {
        b.iter_batched(
            || rows.clone(),
            |mut source| {
                let plan = plan(black_box(&mutations), &mut source, &txn, now);
                black_box(plan.writes().count())
            },
            BatchSize::SmallInput,
        );
    });
    let mut raw = w.raw_patch.clone();
    raw["id"] = serde_json::Value::from(rows.0[0].0.to_string());
    c.bench_function(&format!("{}/request", w.label), |b| {
        b.iter_batched(
            || rows.clone(),
            |mut source| {
                let patch = Patch::deserialize(black_box(&raw)).unwrap_or_else(|e| panic!("{e}"));
                let compiled = patch.into_compiled().unwrap_or_else(|e| panic!("{e}"));
                let mutations = [Mutation::Patch(compiled)];
                let plan = plan(&mutations, &mut source, &txn, now);
                black_box(plan.writes().count())
            },
            BatchSize::SmallInput,
        );
    });
}

fn workloads(c: &mut Criterion) {
    let txn = TXN.parse().unwrap_or_else(|e| panic!("{e}"));
    stored::ScanProbe::new().run(&txn, |view, ids| {
        assert_eq!(stored::lookup(view, ids), 2);
        c.bench_function("scan/touched", |b| b.iter(|| stored::lookup(view, ids)));
    });
    for w in workload::all() {
        transaction(c, &w);
    }
}

criterion_group!(benches, workloads);
criterion_main!(benches);

//! Expanding Studio's hot actions on a 10 KB post (`workload.rs`):
//! publish, the edit guard and the first edit of a published document.
//! There is no runnable reference (the hosted actions API is not open
//! source); `budget.rs` gates the allocation counts in `unit`.
//!
//! ```text
//! cargo bench -p liberty-mutate --bench actions [-- <filter>]
//! ```

mod workload;

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_mutate::expand_actions;

fn actions(c: &mut Criterion) {
    let (txn, mut ids) = (workload::txn(), workload::NoIds);
    let ctx = workload::context(&txn, &mut ids);
    for mut w in workload::all() {
        c.bench_function(&format!("actions/{}", w.name), |b| {
            b.iter(|| {
                let expansion = expand_actions(black_box(&w.actions), &mut w.source, &ctx);
                black_box(expansion.unwrap_or_else(|e| panic!("{}: {e}", w.label)))
            });
        });
    }
}

criterion_group!(benches, actions);
criterion_main!(benches);

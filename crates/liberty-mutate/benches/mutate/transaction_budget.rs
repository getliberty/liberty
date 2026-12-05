//! What planning a transaction allocates beyond the patches it applies,
//! counted (a global allocator in a test binary of its own), on the bench
//! workloads. One Studio keystroke is one such transaction, so the
//! overhead is gated in `unit`: at most [`OVERHEAD`] allocations per
//! transaction (the view's entries and index, the result list, the clock's
//! `_updatedAt` text, `_rev` for a 36-byte transaction id) and none per
//! document touched by id.
//!
//! Print the measured table: `cargo nextest run -p liberty-mutate --test
//! transaction_budget --no-capture`.

mod stored;
mod workload;

use std::alloc::System;
use std::hint::black_box;

use liberty_core::TransactionId;
use liberty_mutate::{Mutation, Semantics, apply};
use stats_alloc::{Region, StatsAlloc};

use crate::stored::{Rows, TXN, clock, for_id, plan};

#[global_allocator]
static COUNTER: StatsAlloc<System> = StatsAlloc::system();

/// Allocations of a transaction beyond its patch work, whatever the
/// number of documents it patches by id.
const OVERHEAD: usize = 5;

fn allocations<T>(run: impl FnOnce() -> T) -> usize {
    let region = Region::new(&COUNTER);
    let result = run();
    let stats = region.change();
    black_box(result);
    stats.allocations + stats.reallocations
}

/// The patch alone, applied to a clone that keeps the original.
fn patch_only(mutation: &Mutation, body: &liberty_value::Value) -> usize {
    let Mutation::Patch(patch) = mutation else {
        panic!("the workloads are patches")
    };
    allocations(|| apply(body.clone(), patch, Semantics::ContentLake))
}

#[test]
fn planning_adds_a_constant_to_the_patch_work() {
    let txn: TransactionId = TXN.parse().unwrap_or_else(|e| panic!("{e}"));
    let now = clock();
    // Keep allocation measurements in a single test for the process-wide counter.
    let probe = stored::ScanProbe::new();
    probe.run(&txn, |view, ids| {
        let count = allocations(|| assert_eq!(stored::lookup(view, ids), 2));
        println!("{} view lookups, {count} allocations", ids.len());
        assert_eq!(count, 0, "a scan must borrow published and draft ids");
    });
    println!("| workload | patch allocs | 1-document plan | 2-document plan |");
    for w in workload::all() {
        let (first, row) = for_id(&w, "doc-1");
        let one_patch = patch_only(&first, &row.1.body);
        let one = [first];
        let mut source = Rows(vec![row]);
        let planned = allocations(|| plan(&one, &mut source, &txn, now));

        let [first] = one;
        let (second, second_row) = for_id(&w, "doc-2");
        let (_, first_row) = for_id(&w, "doc-1");
        let two_patches = one_patch + patch_only(&second, &second_row.1.body);
        let two = [first, second];
        let mut source = Rows(vec![first_row, second_row]);
        let planned_two = allocations(|| plan(&two, &mut source, &txn, now));

        println!("| {} | {one_patch} | {planned} | {planned_two} |", w.label);
        assert!(
            planned <= one_patch + OVERHEAD,
            "{}: planning allocates {planned}, the patch {one_patch} (overhead budget {OVERHEAD})",
            w.name
        );
        assert!(
            planned_two <= two_patches + OVERHEAD,
            "{}: two documents allocate {planned_two}, their patches {two_patches} (budget {OVERHEAD})",
            w.name
        );
    }
}

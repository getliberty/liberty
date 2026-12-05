//! Allocation budget: allocations per `apply_patch` call on the bench's
//! workloads, counted by a global allocator (a test binary of its own, so
//! no other test shares the counter). Counts are deterministic, so this
//! gates in `unit` where timings cannot (the machine is shared).
//!
//! A test target (`[[test]] budget` in Cargo.toml) whose root sits next to
//! the bench's root, so both use the same workloads.
//!
//! Print the measured table: `cargo nextest run -p liberty-mendoza --test
//! budget --no-capture`.

mod workloads;

use std::alloc::System;
use std::hint::black_box;

use liberty_mendoza::{apply_patch, create_patch};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTER: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Allocations (and reallocations) `run` makes.
fn allocations<T>(run: impl FnOnce() -> T) -> (usize, T) {
    let region = Region::new(COUNTER);
    let out = black_box(run());
    let stats = region.change();
    (stats.allocations + stats.reallocations, out)
}

/// Measured counts, exact (2026-12-03): `apply`
/// allocates for what the patch rebuilds (the edited path: each rebuilt
/// container once, plus the scratch stack), never for the document's size.
const BUDGETS: &[(&str, usize)] = &[
    ("small", 4),
    ("pt_1k_span_edit", 14),
    ("keyed_10k_insert_move", 9),
];

#[test]
fn apply_allocates_for_the_edited_path_only() {
    let mut over = Vec::new();
    for workload in workloads::all() {
        let patch = create_patch(&workload.left, &workload.right).expect("workload diffs");
        let (count, right) = allocations(|| apply_patch(&workload.left, &patch));
        let right = right.expect("workload applies");
        assert!(right.same_as(&workload.right_parsed), "{}", workload.name);
        drop(right);
        let budget = BUDGETS
            .iter()
            .find(|(name, _)| *name == workload.name)
            .map(|(_, budget)| *budget)
            .expect("every workload has a budget");
        println!(
            "{}: {count} allocations per apply (budget {budget})",
            workload.name
        );
        if count > budget {
            over.push(format!("{}: {count} > {budget}", workload.name));
        }
    }
    assert!(over.is_empty(), "over budget: {over:?}");
}

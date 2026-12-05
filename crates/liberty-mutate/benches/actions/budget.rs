//! Allocation budget per action expansion on the bench workloads
//! (`workload.rs`), counted by a global allocator in a test binary of its
//! own. Counts are deterministic whatever the machine's load, so this
//! gates in `unit`.
//!
//! Print the measured table: `cargo nextest run -p liberty-mutate --test
//! actions_budget --no-capture`.

mod workload;

use std::alloc::System;
use std::hint::black_box;

use liberty_mutate::expand_actions;
use stats_alloc::{Region, StatsAlloc};

#[global_allocator]
static COUNTER: StatsAlloc<System> = StatsAlloc::system();

/// Measured allocations plus about 10% (2026-12-05).
const BUDGETS: &[(&str, usize)] = &[("publish", 22), ("edit_guard", 25), ("first_edit", 33)];

#[test]
fn expansions_stay_within_the_budget() {
    let (txn, mut ids) = (workload::txn(), workload::NoIds);
    let ctx = workload::context(&txn, &mut ids);
    println!("| workload | allocations | budget |");
    for mut w in workload::all() {
        let region = Region::new(&COUNTER);
        let expansion = expand_actions(&w.actions, &mut w.source, &ctx)
            .unwrap_or_else(|e| panic!("{}: {e}", w.name));
        let stats = region.change();
        black_box(&expansion);
        let allocations = stats.allocations + stats.reallocations;
        let Some(&(_, budget)) = BUDGETS.iter().find(|(name, _)| *name == w.name) else {
            panic!("{}: every workload needs a budget", w.name);
        };
        println!("| {} | {allocations} | {budget} |", w.label);
        assert!(
            allocations <= budget,
            "{}: {allocations} allocations, budget {budget}",
            w.name
        );
    }
}

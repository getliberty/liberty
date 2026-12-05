//! Cost budget per apply on the bench workloads: allocations, bytes kept
//! beyond the shared original, and work units, all counted (a global
//! allocator in a test binary of its own, and [`liberty_mutate::Report`]).
//! Counts are deterministic whatever the machine's load, so this gates in
//! `unit`.
//!
//! A test target (`[[test]] budget` in Cargo.toml) whose root sits next to
//! the bench's, so both use the same workloads and checks.
//!
//! Print the measured table: `cargo nextest run -p liberty-mutate --test
//! budget --no-capture`.

mod workload;

use std::alloc::System;
use std::hint::black_box;

use liberty_mutate::{Patch, Semantics, apply, apply_with_report};
use serde::Deserialize;
use stats_alloc::{Region, Stats, StatsAlloc};

#[global_allocator]
static COUNTER: StatsAlloc<System> = StatsAlloc::system();

/// What one apply cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cost {
    allocations: usize,
    /// Bytes still allocated once the result exists (kept: beyond the
    /// shared original, which stays alive).
    retained: usize,
    work: u64,
}

fn allocations(stats: &Stats) -> usize {
    stats.allocations + stats.reallocations
}

fn retained(stats: &Stats) -> usize {
    let bytes = |n: usize| isize::try_from(n).expect("byte counts fit isize");
    let held =
        bytes(stats.bytes_allocated) - bytes(stats.bytes_deallocated) + stats.bytes_reallocated;
    usize::try_from(held).expect("a kept apply frees no more than it allocates")
}

/// The budget per workload: the patch compiled ahead, applied to a clone
/// that keeps the original (`kept`) and to a document owned alone
/// (`owned`), and the whole of what the JS bench times: patch read from
/// JSON, compiled and applied to a clone (`parsed`). Owned applies free
/// what they replace, so only their allocations are gated.
struct Budget {
    name: &'static str,
    kept: Cost,
    owned_allocations: usize,
    parsed_allocations: usize,
}

/// Measured counts plus up to about 10%.
const BUDGETS: &[Budget] = &[
    Budget {
        name: "small",
        kept: cost(6, 1_300, 8),
        owned_allocations: 4,
        parsed_allocations: 28,
    },
    Budget {
        name: "keyed",
        kept: cost(18, 480, 1_110),
        owned_allocations: 17,
        parsed_allocations: 46,
    },
    Budget {
        name: "dmp",
        kept: cost(72, 55_600, 3),
        owned_allocations: 71,
        parsed_allocations: 143,
    },
    Budget {
        name: "many",
        kept: cost(425, 9_950, 364),
        owned_allocations: 396,
        parsed_allocations: 878,
    },
];

const fn cost(allocations: usize, retained: usize, work: u64) -> Cost {
    Cost {
        allocations,
        retained,
        work,
    }
}

#[test]
fn applies_stay_within_the_budget() {
    println!(
        "| workload | kept allocs | kept extra B | work units | owned allocs | parsed allocs |"
    );
    for w in workload::all() {
        let region = Region::new(&COUNTER);
        let (patched, report) = apply_with_report(w.doc.clone(), &w.compiled, Semantics::MutatorJs)
            .unwrap_or_else(|e| panic!("{}: {e}", w.name));
        let stats = region.change();
        black_box(&patched);
        let kept = cost(allocations(&stats), retained(&stats), report.work);
        drop(patched);

        let doc = w.owned_doc();
        let region = Region::new(&COUNTER);
        let (patched, _) = apply_with_report(doc, &w.compiled, Semantics::MutatorJs)
            .unwrap_or_else(|e| panic!("{}: {e}", w.name));
        let owned_allocations = allocations(&region.change());
        black_box(patched);

        // As the JS bench: the patch read from JSON and compiled, applied
        // to a clone that keeps the original.
        let region = Region::new(&COUNTER);
        let patch = Patch::deserialize(&w.raw_patch).unwrap_or_else(|e| panic!("{}: {e}", w.name));
        let compiled = patch
            .into_compiled()
            .unwrap_or_else(|e| panic!("{}: {e}", w.name));
        let patched = apply(w.doc.clone(), &compiled, Semantics::MutatorJs)
            .unwrap_or_else(|e| panic!("{}: {e}", w.name));
        let parsed_allocations = allocations(&region.change());
        black_box(patched);

        println!(
            "| {} | {} | {} | {} | {} | {} |",
            w.label,
            kept.allocations,
            kept.retained,
            kept.work,
            owned_allocations,
            parsed_allocations
        );
        let budget = BUDGETS
            .iter()
            .find(|b| b.name == w.name)
            .unwrap_or_else(|| panic!("{}: every workload needs a budget", w.name));
        assert!(
            kept.allocations <= budget.kept.allocations
                && kept.retained <= budget.kept.retained
                && kept.work <= budget.kept.work,
            "{}/kept: {kept:?} over the budget {:?}",
            w.name,
            budget.kept
        );
        assert!(
            owned_allocations <= budget.owned_allocations,
            "{}/owned: {owned_allocations} allocations, budget {}",
            w.name,
            budget.owned_allocations
        );
        assert!(
            parsed_allocations <= budget.parsed_allocations,
            "{}/parsed: {parsed_allocations} allocations, budget {}",
            w.name,
            budget.parsed_allocations
        );
    }
}

/// A document whose `items` holds `n` keyed objects.
fn list(n: usize) -> liberty_value::Value {
    let items: Vec<String> = (0..n)
        .map(|i| format!(r#"{{"_key":"k{i}","title":"Item {i}","n":{i}}}"#))
        .collect();
    format!(r#"{{"_id":"list","items":[{}]}}"#, items.join(","))
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}

/// What one kept apply of `patch` to the middle of a shared `n`-element
/// array costs.
fn middle_edit(n: usize, patch: &str) -> Cost {
    let doc = list(n);
    let patch = patch.replace("MID", &(n / 2).to_string());
    let patch: Patch = serde_json::from_str(&patch).unwrap_or_else(|e| panic!("{e}"));
    let compiled = patch.into_compiled().unwrap_or_else(|e| panic!("{e}"));
    let region = Region::new(&COUNTER);
    let (patched, report) = apply_with_report(doc.clone(), &compiled, Semantics::MutatorJs)
        .unwrap_or_else(|e| panic!("{e}"));
    let stats = region.change();
    black_box(&patched);
    cost(allocations(&stats), retained(&stats), report.work)
}

/// Editing, inserting into or removing from the middle of a large array
/// the original shares copies neither the array nor its elements: what a
/// kept apply allocates and keeps does not grow with the array (O(views),
/// not O(n): measured equal at 1k, 4k and 16k elements). The work count
/// still charges an edit of a long array n / 16 units, the amortised
/// bound of its occasional flattening, so the budget bounds it.
#[test]
fn middle_of_array_edits_do_not_copy_the_array() {
    let patches = [
        ("set", r#"{"id":"list","set":{"items[MID].title":"x"}}"#),
        (
            "insert",
            r#"{"id":"list","insert":{"after":"items[MID]","items":[{"_key":"new"}]}}"#,
        ),
        ("unset", r#"{"id":"list","unset":["items[MID]"]}"#),
    ];
    println!("| edit | n | allocs | extra B | work |");
    for (name, patch) in patches {
        let costs = [1_000, 4_000, 16_000].map(|n| (n, middle_edit(n, patch)));
        for (n, c) in &costs {
            println!(
                "| {name} | {n} | {} | {} | {} |",
                c.allocations, c.retained, c.work
            );
        }
        let (small, large) = (costs[0].1, costs[2].1);
        assert!(
            large.allocations <= small.allocations + 2 && large.retained <= small.retained + 256,
            "{name}: {small:?} at 1k, {large:?} at 16k"
        );
    }
}

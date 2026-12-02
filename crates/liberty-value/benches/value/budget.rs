//! Memory budget: allocations and retained bytes per parse and per edit on
//! the bench's Sanity-shaped documents, counted by a global allocator (a
//! test binary of its own, so no other test shares the counter). Counts
//! are deterministic, so this gates in `unit`.
//!
//! A test target (`[[test]] budget` in Cargo.toml) whose root sits next to
//! the bench's root, so both use the same fixture, patch code and parity
//! check as plain sibling modules.
//!
//! Print the measured table: `cargo nextest run -p liberty-value --test
//! budget --no-capture`.

mod apply;
mod fixture;
mod ops;

use std::alloc::System;
use std::hint::black_box;

use liberty_value::Value;
use stats_alloc::{Region, Stats, StatsAlloc};

use crate::ops::Ops;

#[global_allocator]
static COUNTER: StatsAlloc<System> = StatsAlloc::system();

/// What one operation cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cost {
    allocations: usize,
    /// Bytes still allocated afterwards (for an edit: beyond the shared
    /// original).
    retained: usize,
}

impl Cost {
    fn of(stats: &Stats) -> Self {
        let bytes = |n: usize| isize::try_from(n).expect("byte counts fit isize");
        let held =
            bytes(stats.bytes_allocated) - bytes(stats.bytes_deallocated) + stats.bytes_reallocated;
        Self {
            allocations: stats.allocations + stats.reallocations,
            retained: usize::try_from(held).expect("a region frees no more than it allocates"),
        }
    }
}

/// The budget per workload: parse, then one deep set on a clone, then the
/// 51-operation patch on a clone (the original kept, as mutate keeps it).
struct Budget {
    name: &'static str,
    parse: Cost,
    set_one: Cost,
    patch51: Cost,
}

/// Measured counts plus about 10% (2026-12-03).
/// A single deep edit copies only its path: O(depth) allocations, whatever
/// the document's size.
const BUDGETS: &[Budget] = &[
    Budget {
        name: "10KB",
        parse: cost(260, 37_000),
        set_one: cost(8, 2_048),
        patch51: cost(54, 11_700),
    },
    Budget {
        name: "1MB",
        parse: cost(23_400, 3_220_000),
        set_one: cost(8, 2_048),
        patch51: cost(103, 17_500),
    },
    Budget {
        name: "keyed10k",
        parse: cost(22_200, 4_770_000),
        set_one: cost(8, 2_048),
        patch51: cost(54, 11_500),
    },
];

const fn cost(allocations: usize, retained: usize) -> Cost {
    Cost {
        allocations,
        retained,
    }
}

#[test]
fn parse_and_edits_stay_within_the_allocation_budget() {
    for w in fixture::all() {
        let ops = Ops::of(&w);
        ops.assert_parity(&w);

        let region = Region::new(&COUNTER);
        let doc: Value = w.text.parse().unwrap();
        let parse = Cost::of(&region.change());
        assert_checked_writer_cost(&doc, w.name);

        let measure = |patch: &[fixture::Op<Value>]| {
            let region = Region::new(&COUNTER);
            let mut next = doc.clone();
            apply::value(&mut next, patch);
            let cost = Cost::of(&region.change());
            black_box(next);
            cost
        };
        let (set_one, patch51) = (measure(&ops.one), measure(&ops.many));
        println!(
            "| {} | {} | {} | {} / {} | {} / {} | {} / {} |",
            w.name,
            w.text.len(),
            size_of::<Value>(),
            parse.allocations,
            parse.retained,
            set_one.allocations,
            set_one.retained,
            patch51.allocations,
            patch51.retained,
        );
        let budget = BUDGETS
            .iter()
            .find(|b| b.name == w.name)
            .unwrap_or_else(|| panic!("{}: every workload needs a budget", w.name));
        for (what, cost, limit) in [
            ("parse", parse, budget.parse),
            ("set_one", set_one, budget.set_one),
            ("patch51", patch51, budget.patch51),
        ] {
            assert!(
                cost.allocations <= limit.allocations && cost.retained <= limit.retained,
                "{}/{what}: {cost:?} over the budget {limit:?}",
                w.name
            );
        }
    }
}

/// Checked output uses the ordinary output buffer and no side allocation.
fn assert_checked_writer_cost(doc: &Value, name: &str) {
    let measure = |write: fn(&Value) -> String| {
        let region = Region::new(&COUNTER);
        let text = write(black_box(doc));
        let cost = Cost::of(&region.change());
        black_box(text);
        cost
    };
    let ordinary = measure(Value::to_json_string);
    let checked = measure(|value| value.to_json_string_without_nul().unwrap());
    assert_eq!(ordinary, checked, "{name}: writer allocations");
}

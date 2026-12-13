//! Asset, compute and GC telemetry (OBS-6): the transform cache's observable
//! instruments read the cache's own counters, a shed transform is reported
//! once, and GC sweeps accumulate into counters, partial reports included.
//!
//! - `cache`: `cache_instruments_read_cache_counters`.
//! - `compute`: `compute_shed_reported_once`.
//! - `recorded`: `count`, a recorded counter value as a count.
//! - `gc`: `gc_counters_accumulate_across_sweeps`,
//!   `stopped_sweep_counts_its_partial_report`.

mod cache;
mod compute;
mod gc;
mod recorded;

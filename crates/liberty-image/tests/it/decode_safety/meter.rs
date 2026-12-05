//! The heap meter the decode-safety tests share: exact, not sampled.
//!
//! This test binary's global allocator is `dhat`'s, which records every
//! allocation while a profiler runs. [`peak_heap_during`] starts one around
//! the work and reads `HeapStats::max_bytes`, the true high-water mark of
//! the bytes allocated since it started: no peak can be missed, however
//! short. A block allocated before the start and grown during the work
//! counts at its new size, so the meter can only over-report (the safe
//! direction for `peak ≤ estimate`).
//!
//! One profiler may run per process. nextest runs every test in its own
//! process; [`METER`] also serialises measurements under `cargo test`
//! (concurrent tests' allocations would still be counted there).

use std::sync::{Mutex, MutexGuard, PoisonError};

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// One measurement at a time per process.
static METER: Mutex<()> = Mutex::new(());

/// Holds the meter. A test that panicked while measuring leaves the lock
/// poisoned; its profiler was dropped on unwind, so the meter is free.
fn hold() -> MutexGuard<'static, ()> {
    METER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `work` and returns its result with the highest heap it held at
/// once, in bytes allocated by it and not yet freed.
pub(super) fn peak_heap_during<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let _meter = hold();
    let _profiler = dhat::Profiler::builder().testing().build();
    let out = work();
    (out, dhat::HeapStats::get().max_bytes)
}

/// Runs `work` and returns the bytes it allocated and left behind.
pub(super) fn heap_left_by(work: impl FnOnce()) -> usize {
    let _meter = hold();
    let _profiler = dhat::Profiler::builder().testing().build();
    work();
    dhat::HeapStats::get().curr_bytes
}

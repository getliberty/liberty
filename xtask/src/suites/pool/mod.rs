//! Runs the cases of an in-process suite on a pool of worker threads, with a
//! watchdog: results come back in input order, at most [`Jobs`] cases run at
//! once, a case that uses more CPU time than its [`CaseBudget`] is
//! [`Finished::OverCpu`], and one that has not ended at the budget's
//! wall-time backstop is [`Finished::Hung`] while the run moves on.
//!
//! Workers take case indices from one atomic counter (a work queue without
//! locks: `O(1)` per case) and report `Started`/`Ended` over a channel; the
//! calling thread is the watchdog. It sleeps until the earliest running
//! case's backstop or the next message, so a hang surfaces after the
//! backstop, not when the run ends. Each worker reads its own thread CPU
//! clock around a case (`clock`); a thread cannot read another's portably,
//! which is why a hang is judged on wall time.
//!
//! **The runaway thread.** Rust cannot stop a thread from outside. A hung
//! case keeps running on its worker, which the watchdog marks as abandoned
//! and replaces with a fresh one, so the remaining cases keep `jobs`
//! workers. The abandoned worker never takes another case: when its case
//! ends, its late result is dropped and the thread exits. If the case never
//! ends, the thread keeps one core busy until the `xtask` process exits (the
//! later stages still run); process exit ends it. Workers are never joined,
//! so nothing waits for it.
//!
//! What it costs: while it runs, the process uses `jobs + hung` cores, one
//! over the cap per hung case; it holds its 8 MiB stack, whatever the case
//! allocates, and an `Arc` of the run's shared cases and work, so the
//! suite's whole dataset (about 4 GB RSS for the groq-suite movies dataset)
//! stays in memory until it ends, even after the stage that loaded it.
//!
//! - `chunks`: data-parallel map for the bulk work around the cases (parsing and converting a
//!   dataset).
//! - `clock`: the calling thread's CPU time: the clock a case's budget is judged on.
//! - `jobs`: how many cases an in-process suite runs at once (`verify --jobs`).
//! - `run`: the watchdog loop: hires workers, waits for their messages or the next deadline, and
//!   replaces the workers it gives up on.
//! - `watchdog`: the watchdog's book: which worker runs which case since when, how each case ended,
//!   and which workers it gave up on.
//! - `worker`: one worker thread of the pool: takes the next case index from a shared counter, runs
//!   it, and tells the watchdog when it started and how it ended.

mod chunks;
mod clock;
mod jobs;
mod run;
mod watchdog;
mod worker;

#[cfg(test)]
mod tests;

pub use chunks::map_parallel;
pub use jobs::Jobs;
pub use run::{Finished, run_cases};

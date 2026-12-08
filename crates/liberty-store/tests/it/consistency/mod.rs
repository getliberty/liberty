//! Consistency and fault-injection tests (spec §8.2a, plan task W9):
//! concurrent histories on two nodes and faults the test can cause,
//! judged by one checker against the sequenced log and `documents`.
//! Human review: transactions and concurrency.
//!
//! - `check`: the history checker (gap-free log, exactly once, chains,
//!   replay equals `documents`, real 409s only).
//! - `histories`: seeded concurrent workloads, an import among them.
//! - `prefix`: every mixed operation kind once, sequentially: a history's non-vacuity.
//! - `workload`: what the history clients send.
//! - `faults`: a writer or the sequencer terminated mid-statement.
//! - `locked`: faults of an action's locked attempt.
//! - `export`: an export reads one snapshot, and its bounds.

mod check;
mod export;
mod faults;
mod histories;
mod locked;
mod prefix;
mod workload;

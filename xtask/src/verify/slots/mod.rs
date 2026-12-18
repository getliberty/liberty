//! The per-repository verify budget: a run takes one of
//! [`SlotPolicy::capacity`] slots under the repository's git common dir
//! (shared by every worktree) before its heavy stages, and holds it until it
//! exits. Holders are `flock`ed files, so a crashed run frees its slot the
//! moment it dies (see `semaphore`).
//!
//! - `holder`: taking this run's slot: where the slots live, how this run is named, and what a
//!   waiting run prints; and listing who holds the slots (`runs`).
//! - `policy`: how many `verify` runs of this repository may do heavy work at once: the one home of
//!   that number.
//! - `semaphore`: a counting semaphore across processes: `capacity` lock files
//!   (`crate::lock::LockFile`) in one directory.

mod holder;
mod policy;
mod semaphore;

#[cfg(test)]
mod tests;

pub(crate) use holder::{holders, take};
pub(crate) use policy::SlotPolicy;
pub(crate) use semaphore::{Slot, SlotDir, acquire};

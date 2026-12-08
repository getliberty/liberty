//! The stamping queue `txn_pending` as a ring of partitions (migration
//! 0122, decision 2026-12-18-rotate-pending-queue-partitions): the
//! sequencer's work does not grow with rows a long snapshot retains, and
//! no reclaim loses, reorders or duplicates a commit. Human review:
//! transactions and concurrency.
//!
//! - `reclaim`: what `liberty_write.reclaim_pending` truncates, skips
//!   and keeps, including a reclaim that dies before it commits, and the
//!   store's sweeper calling it.
//! - `order`: sequencers and listeners across slots and reclaims.
//! - `lead`: one node leads a busy dataset's sequencing (migration 0124):
//!   no convoy on the sequencer lock across nodes; a dead leader's commits
//!   and a listener across a change of leader.
//! - `lease`: `liberty_write.sequence_led` call by call (claim, renew,
//!   release, defer, expiry, split brain).
//! - `watermark`: asynchronous sequencer commits and the durable-read
//!   watermark (B11, migration 0126).
//! - `support`: calling the reclaim, choosing a slot, counting index reads.

mod lead;
mod lease;
mod order;
mod reclaim;
pub(crate) mod support;
mod watermark;

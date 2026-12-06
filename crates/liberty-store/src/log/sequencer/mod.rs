//! The node-local sequencer (W4 brief §2.2): stamps committed transactions
//! with their dataset's next `seq` by calling `liberty_write.sequence`
//! (migration 0008: advisory lock, `max(seq)`, pending select, insert and
//! delete as separate statements, chain and row-count assertions) through
//! `liberty_write.sequence_led` (`cycle`, migration 0124). Human review:
//! concurrency.
//!
//! One lazily started task per dataset with a `Notify`: [`Sequencer::
//! schedule`] stores one permit (the dirty flag), so any number of commits
//! during a cycle cause exactly one more cycle. A full batch runs again at
//! once. A task idle for `WriteLimits::sequencer_idle_exit` exits, so
//! memory is O(active datasets). Any node may stamp any dataset: the
//! advisory lock serializes cycles across nodes, and the sweeper stamps
//! what a dead node left ([`Sequencer::force`]).
//!
//! A busy dataset has a leader (decision
//! 2026-12-18-lead-busy-dataset-sequencing): a cycle that had to wait for
//! another node's cycle claims a lease (`WriteLimits::sequencer_lease`).
//! While it lives, the other nodes' cycles defer at once instead of
//! queueing on the lock, and the leader runs cycle after cycle until one
//! stamps nothing; it then releases the lease and runs one more, which
//! covers every commit whose node deferred before the release.
//!
//! Unforced cycles commit asynchronously (`synchronous_commit = off`,
//! migration 0126, decision 2026-12-19-async-sequencer-durable-watermark)
//! and record a guard row in `public.sequencer_pending_flush`. After each
//! cycle, `liberty_write.publish_sequenced` records the post-commit WAL
//! insert LSN (and flushes WAL when the drain ends or on forced flushes)
//! and prunes rows once `pg_current_wal_flush_lsn()` passes them; every log
//! reader caps at `liberty_write.durable_seq_ceiling(ds)` so no client
//! ever observes an unflushed stamp.
//!
//! Errors: a cycle that fails is logged at `error` and retried with capped
//! backoff; an `OL900` (the chain or row-count assertion: stamping would
//! reorder or skip) halts the dataset's stamping on this node until the
//! process restarts (never reorder, never skip). A halted
//! dataset is counted ([`Sequencer::halted`], the
//! `liberty.sequencer.halted` gauge) and its commits are refused
//! (`CommitError::SequencingHalted`); the runbook is
//! `deploy/README.md`, "Sequencing halted".

//!
//! # Modules
//!
//! - `node`: [`Sequencer`], the workers and their loop.
//! - `cycle`: one `sequence_led` call and its typed outcome.

mod cycle;
mod node;

pub(crate) use node::Sequencer;

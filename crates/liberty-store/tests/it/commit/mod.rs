//! `Store::commit` and the sequenced log against PostgreSQL (plan task
//! W4). Human review: transactions and concurrency.
//!
//! - `fixture`: a store with one dataset; requests from mutation JSON.
//! - `actions`: document actions: what they write, races and interleavings
//!   with other writers, and what their read step fetches.
//! - `flow`: what a commit writes and answers; the C2 rule.
//! - `guards`: what it refuses first; retries and lock timeouts.
//! - `races`: concurrent commits.
//! - `log`: sequencer, sweeper, notify and the log reads.
//! - `dropped`: a commit whose caller went away is still sequenced.
//! - `halt`: a dataset whose stamping halted; the purge beside a cycle.
//! - `overlay`: a committed deleting version under the perspectives.
//! - `tail_reads`: the log head, `document_after` and the wake-ups.
//! - `changes`: the cacheless `Materializer`, each change with both bodies.

pub(crate) mod actions;
mod changes;
mod dropped;
pub(crate) mod fixture;
mod flow;
mod guards;
mod halt;
mod log;
mod overlay;
mod races;
mod tail_reads;

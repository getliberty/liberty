//! The sequenced transaction log the listener tails and history reads:
//! stamping committed transactions (sequencer, sweeper), waking listeners,
//! and reading the log. Human review: concurrency.
//!
//! # Modules
//!
//! - `seq`: [`Seq`], a position in a dataset's sequenced log.
//! - `entry`: [`LogEntry`], [`LogDocument`]: one sequenced transaction.
//! - `sequencer`: the node-local, coalescing sequencer.
//! - `sweeper`: stamps what no node scheduled (`sweeper.sql`).
//! - `notify`: the cluster wake-up after a cycle.
//! - `read`: `log_since` (`since.sql`), `seq_of` and `log_head`.
//! - `wakes`: [`LogWakes`], the tailers' `LISTEN` session.
//! - `store`: the log side of `Store`.
//! - `bodies`: document bodies across the log: effects and a document
//!   after a transaction.
//! - `change`: the one change model listeners and webhooks share
//!   ([`ChangedTxn`], [`Materializer`], [`LogError`]).

pub(crate) mod bodies;
mod change;
mod entry;
mod notify;
mod read;
mod seq;
mod sequencer;
mod store;
mod sweeper;
mod wakes;

pub use bodies::{apply_effect, effects_of, effects_value};
pub(crate) use bodies::{document_after, documents_after};
pub use change::{
    Bodies, Body, BodyCache, COLD_BATCH, ChangeKind, ChangedDoc, ChangedTxn, Corruption, LogError,
    Materializer, NoCache,
};
pub use entry::{LogDocument, LogEntry};
pub(crate) use notify::{PRESENCE_CHANNEL, send as send_notify};
pub(crate) use read::{
    effects_by_document, invalid, log_head, log_since, mutations_naming, seq_of,
};
pub use seq::Seq;
pub(crate) use sequencer::Sequencer;
pub use sweeper::SequencerSweeper;
pub use wakes::{LogWake, LogWakes, PresenceNotification, PresenceNotifications};

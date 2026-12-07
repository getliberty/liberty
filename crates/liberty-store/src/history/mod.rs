//! History reads over the transaction log (M2 task W13 owns this
//! directory: transactions, documents at a point, document events; M5
//! extends it with snapshots and retention).
//!
//! History lists the **sequenced** log only: a committed transaction the
//! sequencer has not stamped yet is in no history answer, so every read
//! agrees with the listener, which tails the same log. The reads
//! use `txn_docs` (migration 0070, bench HB1), one row per document each
//! sequenced transaction wrote, keyed by document family and log position.
//!
//! # Modules
//!
//! - `point`: [`HistoryPoint`], which state of a document to read.
//! - `events`: a document's lifecycle events ([`EventsRequest`],
//!   [`EventsPage`], [`DocumentEvent`], [`DocumentEventKind`]).
//! - `transactions`: the transactions read ([`TransactionsRequest`],
//!   [`TransactionPages`], [`TransactionsPage`], [`TransactionStream`],
//!   [`HistoryTransaction`], [`HistoryDocument`]).
//! - `documents_at`: documents at a revision (`last_writes.sql`), a time
//!   (`last_writes_time.sql`), or `lastRevision` (`last_revision.sql`).
//! - `maintenance`: [`run_history_maintenance`] and
//!   [`run_history_maintenance_once`] background worker (M5-H2).
//! - `retention`: retention pruning and `createSquashed` boundary compaction (M5-H2).
//! - `snapshots`: periodic document snapshot builder (M5-H2).
//! - `squash`: `createSquashed` retention squashing (M5-H1).
//! - `store`: the history side of `Store`.

mod documents_at;
mod events;
mod maintenance;
mod point;
mod retention;
mod snapshots;
mod squash;
mod store;
mod transactions;

pub use events::{
    DocumentEvent, DocumentEventKind, EventsPage, EventsRequest, PublishCause,
    ReleaseActivityEvent, ReleaseActivityKind, ReleaseEventsCursor, ReleaseEventsCursorError,
    ReleaseEventsPage, ReleaseEventsRequest, ScheduleState,
};
pub(in crate::history) use maintenance::lock_live_dataset;
pub use maintenance::{
    HistoryMaintenanceReport, run_history_maintenance, run_history_maintenance_once,
};
pub use point::HistoryPoint;
pub(crate) use retention::watermark as retention_watermark;
pub use squash::{SquashedDocument, squash_transactions};
pub use transactions::{
    HistoryDocument, HistoryTransaction, TransactionPages, TransactionStream, TransactionsPage,
    TransactionsRequest,
};

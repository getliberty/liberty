//! The history transactions read (`/data/history/{ds}/transactions`): a stream of sequenced transactions, read in
//! keyset pages over the log position, never the whole result at once.
//!
//! Pages are separate statements, yet the stream lists what one snapshot
//! taken at its start would: the range ends at the log head read first,
//! and sequenced rows are immutable and stamped in seq order (dense,
//! gap-free, migration 0008), so no later page sees a row change or a gap
//! fill. No connection is held between pages, so a slow reader pins none.
//! Page selection and payload cost O(page · stored text). Empty ranges
//! skip selection and empty selections skip payload. Body-dependent grants
//! also require batched rollback reads (see `granted`).
//!
//! # Modules
//!
//! - `stream`: [`TransactionStream`] and its pages.
//! - `query`: a page's statements.
//! - `sanitize`: grant-boundary effect/mutation synthesis.
//! - `select`: [`TransactionsRequest`], [`HistoryTransaction`],
//!   [`HistoryDocument`] and the shaping of a stored transaction.
//! - `granted`: materialization for body-dependent read grants.

mod granted;
mod query;
mod sanitize;
mod select;
mod stream;

pub use select::{HistoryDocument, HistoryTransaction, TransactionsRequest};
pub(crate) use stream::read_transactions;
pub use stream::{TransactionPages, TransactionStream, TransactionsPage};

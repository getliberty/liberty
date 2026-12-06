//! The primary database pool: its setup (`session`), occupancy snapshots
//! ([`PoolStats`]), acquire and statement observation ([`PoolObserver`]),
//! the [`TrackedPool`] wrapper implementing [`sqlx::Executor`], and the
//! statement choke point with its typed catalog (`catalog`, `statement`,
//! [`DbOperation`]).
//!
//! # Modules
//!
//! - `catalog`: [`Statement`], [`StatementOutcome`], [`StatementEvent`].
//! - `tracked`: [`TrackedPool`], [`PoolStats`], [`PoolObserver`].
//! - `executor`: `sqlx::Executor` for `&TrackedPool`, one observed
//!   statement per call.
//! - `statement`: DB client spans, [`StatementTimer`] and [`StatementSink`].
//! - `operation`: [`DbOperation`], a statement's verb by keyword.
//! - `session`: pool sizing and per-connection session settings.

mod catalog;
mod executor;
mod operation;
mod session;
mod statement;
mod tracked;

pub(crate) use catalog::Statement;
pub use catalog::{StatementEvent, StatementOutcome};
pub use operation::DbOperation;
pub(crate) use session::{ExecQueryExt, MapQueryExt, ScalarQueryExt, pool_options, session};
pub(crate) use statement::StatementSink;
pub(crate) use tracked::TrackedPool;
pub use tracked::{PRIMARY_POOL_NAME, PoolObserver, PoolStats};

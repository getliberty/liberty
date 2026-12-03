//! Budgets of the transaction log and content lifecycle: what writers may
//! append, how listeners tail it (M2), how history maintenance tends it, and
//! content release caps and scheduling (M5).
//!
//! - `write`: [`WriteLimits`] (mutations, commits, sequencer, sweeper) and
//!   [`SessionLimits`] (the write connections' Postgres settings).
//! - `key_columns`: [`KeyColumnBounds`] (lengths of B-tree key values, constants).
//! - `listen`: [`ListenLimits`] (tailer, stream, resume).
//! - `presence`: [`PresenceLimits`] (Studio live presence WebSocket and fan-out).
//! - `history`: [`HistoryLimits`] (maintenance cadence, optional snapshots).
//! - `releases`: [`ReleaseLimits`] (release caps and scheduled-publish worker).

mod history;
mod key_columns;
mod listen;
mod presence;
mod releases;
mod write;

pub use history::HistoryLimits;
pub use key_columns::KeyColumnBounds;
pub use listen::ListenLimits;
pub use presence::{PresenceLimits, PresenceLimitsError};
pub use releases::ReleaseLimits;
pub use write::{SessionLimits, WriteLimits};

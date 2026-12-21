//! Persistent one-way mirror state (`public.mirror_state`, migration
//! `0129_mirror_state.sql`) and atomic replica writes.
//!
//! While a dataset has a `mirror_state` row it is a read-only replica:
//! normal commits are rejected inside `liberty_write.commit_txn` (`OL005`),
//! bulk imports (`seed`) and collaboration writes targeting its scope are
//! rejected inside their locked transactions, and webhooks and scheduled
//! releases skip it. Only the mirror engine writes documents and advances the
//! checkpoint atomically in one transaction. Deleting the row (`promote`)
//! unlocks normal writes.
//!
//! Human review: transactions, concurrency, and replica write guard.

mod apply;
mod baseline;
mod checkpoint;
mod encode;
mod guard;
mod lease;
mod state;
mod writes;

pub(crate) use baseline::sequence_mirror_log;
pub use checkpoint::{
    MirrorApplyOutcome, MirrorBaselineDoc, MirrorConfigRow, MirrorOp, MirrorPromoteOutcome,
    MirrorStateRow, MirrorStatus, MirrorTxnInput,
};
pub(crate) use checkpoint::{RawMirrorRow, decode_row};
pub(crate) use guard::{
    ScopeMirrorGuard, ensure_not_mirrored_dataset, ensure_not_mirrored_scope_in_tx,
};
pub use lease::MirrorDaemonLease;

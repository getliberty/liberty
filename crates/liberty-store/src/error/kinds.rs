//! Supporting error kinds and formatting helpers for [`StoreError`](super::StoreError).

use std::fmt;

/// A malformed internal write. The `SQLx` cause may quote stored content.
/// Forward it through the error chain, never through Display or Debug.
#[derive(thiserror::Error)]
#[error("the write path broke an invariant ({what}); this is a bug")]
pub struct RefusedWrite {
    /// Static description of the contract that failed.
    pub what: &'static str,
    /// Original statement error, for trusted diagnostics only.
    #[source]
    pub source: sqlx::Error,
}

impl fmt::Debug for RefusedWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefusedWrite")
            .field("what", &self.what)
            .finish_non_exhaustive()
    }
}

/// How the database's migrations differ from this binary's
/// ([`StoreError::SchemaMismatch`](super::StoreError::SchemaMismatch)).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaMismatchKind {
    /// This migration started and did not finish.
    #[error("migration {0} failed half-way")]
    HalfApplied(i64),
    /// This migration was changed after it was applied (checksum differs).
    #[error("migration {0} was changed after it was applied")]
    Changed(i64),
    /// These applied migrations are unknown to this binary (a newer
    /// version migrated the database).
    #[error("migrations {0:?} are unknown to this binary (a newer version migrated it)")]
    Unknown(Vec<i64>),
}

/// Which scan limit a query exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanLimitKind {
    /// [`ScanLimits::max_rows`](liberty_core::ScanLimits::max_rows).
    Rows,
    /// [`EvaluationMemory::scan`](liberty_core::EvaluationMemory::scan).
    Bytes,
}

const MIB: u64 = 1 << 20;

/// `limit` as a reader says it: "1000000 rows", "128 MiB", "1.5 MiB".
pub(super) fn amount(kind: ScanLimitKind, limit: u64) -> String {
    match kind {
        ScanLimitKind::Rows => format!("{limit} rows"),
        ScanLimitKind::Bytes if limit < MIB => format!("{limit} bytes"),
        ScanLimitKind::Bytes if limit.is_multiple_of(MIB) => format!("{} MiB", limit / MIB),
        ScanLimitKind::Bytes => {
            // Tenths of a MiB, rounded down: exact integer arithmetic.
            let tenths = limit * 10 / MIB;
            format!("{}.{} MiB", tenths / 10, tenths % 10)
        }
    }
}

/// How rows broke the plan that produced them (the runtime self-check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanViolation {
    /// More documents than the slice holds.
    TooLong {
        /// Documents returned.
        len: usize,
        /// The slice's length.
        slice_len: usize,
    },
    /// The document at this position fails a constraint.
    Unmatched(usize),
    /// The document at this position sorts before its predecessor.
    Unsorted(usize),
}

impl fmt::Display for PlanViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong { len, slice_len } => {
                write!(f, "{len} documents for a slice of {slice_len}")
            }
            Self::Unmatched(at) => write!(f, "document {at} fails a constraint"),
            Self::Unsorted(at) => write!(f, "document {at} is out of order"),
        }
    }
}

/// Why an export's snapshot ended before its last page
/// ([`StoreError::ExportSnapshotEnded`](super::StoreError::ExportSnapshotEnded)):
/// a bound of the snapshot, not a failed statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExportSnapshotEnd {
    /// Its reader fell below the minimum rate: the snapshot is older than
    /// the bytes it has read allow (`ExportRequest::min_rate`).
    #[error("the export's reader fell below the minimum result rate")]
    TooSlow,
    /// It outlived the operator's `RequestLimits::export_max_snapshot`.
    #[error("the export outlived its maximum snapshot lifetime")]
    MaxLifetime,
    /// Its reader asked for no page within the idle-in-transaction
    /// timeout, so PostgreSQL ended it (`25P03`).
    #[error("the export's reader stalled past the idle-in-transaction timeout")]
    ReaderIdle,
}

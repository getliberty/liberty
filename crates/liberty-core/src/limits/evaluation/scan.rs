//! [`ScanLimits`]: the documents one query evaluation may read.

/// Rows one query evaluation may read from the store (every scan and `->`
/// lookup of one snapshot, counted as rows arrive). Over it the query fails
/// with a typed error (HTTP 400), never a truncated result.
///
/// The bytes it may read have one home, the evaluation's scan share of
/// the query memory ([`EvaluationMemory::scan`](super::EvaluationMemory)),
/// which the store is handed with each evaluation it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScanLimits {
    /// Stored rows one evaluation reads.
    pub max_rows: u64,
}

impl ScanLimits {
    /// The defaults (`Limits::DEFAULT.scan`). With 1,000,000 rows, the
    /// per-value overhead (≥ 200 B each) stays near 200 MiB.
    pub const DEFAULT: Self = Self {
        max_rows: 1_000_000,
    };
}

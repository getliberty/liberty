//! Which state of a document a history read asks for
//! (`/data/history/{dataset}/documents/{ids}`).

use liberty_core::{Rev, Timestamp};

/// The point in a document's history to read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryPoint {
    /// Each document as it stood right after the transaction `Rev`.
    Revision(Rev),
    /// Each document as its newest write in log order committed at or
    /// before the instant left it (inclusive), resolved per document
    /// along its own writes (write-path design H2). `committed_at` grows
    /// along a document's chain of updates (H3 clamp), but a re-create
    /// after a delete is not clamped, so across one (or clock skew) the
    /// answer is the newest such write by log position; it is always one
    /// write's state, never a mix.
    Time(Timestamp),
    /// Each document's last live revision: its current body when live, or its
    /// body right before deletion when deleted; ids that never existed (or
    /// were deleted beyond retention) are absent.
    LastRevision,
}

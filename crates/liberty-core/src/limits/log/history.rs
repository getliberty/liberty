//! [`HistoryLimits`]: background history retention and optional snapshot
//! cadence over the transaction log (M5).
//!
//! Per-request caps live in `RequestLimits` (`max_history_transactions`,
//! `max_doc_ids`) and are never repeated here.

use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

/// Budgets of history maintenance (retention pruning and optional snapshots)
/// and bounded history event scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HistoryLimits {
    /// How often the history maintenance worker checks datasets for
    /// retention pruning or snapshot upkeep.
    pub maintenance_period: Duration,
    /// Write a document snapshot every `N` revisions on a document when `Some`,
    /// or rely solely on the roll-back walk when `None` (default `Some(200)`
    /// bounds worst-case roll-back to
    /// 199 revisions within the 5 ms p99 budget at 0.5% snapshot density).
    pub snapshot_every: Option<NonZeroU32>,
    /// Maximum number of version document log rows scanned in one release
    /// activity events page request (bounds work while holding a `StoreSlot`).
    pub max_release_event_scan_rows: NonZeroUsize,
    /// Maximum number of family write rows scanned in one document events page
    /// request (bounds backward scans past long runs of non-lifecycle edits
    /// while holding a `StoreSlot`).
    pub max_document_event_scan_rows: NonZeroUsize,
}

impl HistoryLimits {
    /// Default scan budget for one history events page request.
    const DEFAULT_EVENT_SCAN_ROWS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(4_095);

    /// The defaults (`Limits::DEFAULT.history`): 60 s cadence, snapshot every
    /// 200 revisions (bench HB2), at most 4096 rows scanned per history events
    /// page.
    pub const DEFAULT: Self = Self {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: NonZeroU32::new(200),
        max_release_event_scan_rows: Self::DEFAULT_EVENT_SCAN_ROWS,
        max_document_event_scan_rows: Self::DEFAULT_EVENT_SCAN_ROWS,
    };
}

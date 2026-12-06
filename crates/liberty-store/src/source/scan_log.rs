//! What a source's scans ran:
//!
//! - Every scan always records its lightweight [`ScanSummary`] (`coverage`,
//!   `fallback`) into an inline-first [`ScanSummaries`] buffer with zero SQL
//!   copying and zero heap allocation for up to 4 scans (for query telemetry).
//! - Full SQL plans ([`ScanExplain`]) are kept only for a caller that asked
//!   ([`PgSource::explaining`](super::PgSource::explaining)), so an ordinary
//!   query copies no SQL.

use std::cell::RefCell;

use crate::pushdown::{Coverage, Fallback, ScanExplain, ScanSummaries, ScanSummary, SqlPlan};

/// Maximum total SQL text bytes kept across `ScanExplain` entries in one
/// evaluation (SEC-1).
const MAX_EXPLAIN_SQL_BYTES: usize = 128 * 1024;

#[derive(Debug, Default)]
struct ExplainBuffer {
    scans: Vec<ScanExplain>,
    sql_bytes: usize,
    /// Set once a scan overflows `ScanExplain::MAX_SCANS` or
    /// `MAX_EXPLAIN_SQL_BYTES` so retained entries always form a strict prefix
    /// of executed scans (matching `bound_explain` in `liberty-api`).
    saturated: bool,
}

/// The scans recorded so far: lightweight summaries always, SQL plans only
/// when `explain` is `Some`.
#[derive(Debug, Default)]
pub(super) struct ScanLog {
    summaries: RefCell<ScanSummaries>,
    explain: Option<RefCell<ExplainBuffer>>,
}

impl ScanLog {
    /// A log that records both summaries and full SQL plans (`explain=true`).
    pub(super) fn recording() -> Self {
        Self {
            summaries: RefCell::default(),
            explain: Some(RefCell::default()),
        }
    }

    /// Records that `plan` produced a scan's rows, after any `fallback`.
    pub(super) fn record(&self, plan: &SqlPlan, fallback: Option<Fallback>) {
        self.record_entry(plan.sql(), plan.coverage, fallback);
    }

    fn record_entry(&self, sql: &str, coverage: Coverage, fallback: Option<Fallback>) {
        self.summaries
            .borrow_mut()
            .push(ScanSummary { coverage, fallback });
        if let Some(buffer) = &self.explain {
            let mut buffer = buffer.borrow_mut();
            if buffer.saturated {
                return;
            }
            let next_bytes = buffer.sql_bytes.saturating_add(sql.len());
            if buffer.scans.len() < ScanExplain::MAX_SCANS && next_bytes <= MAX_EXPLAIN_SQL_BYTES {
                buffer.sql_bytes = next_bytes;
                buffer.scans.push(ScanExplain {
                    sql: sql.to_owned(),
                    coverage,
                    fallback,
                });
            } else {
                buffer.saturated = true;
            }
        }
    }

    /// The lightweight summaries recorded since the last call, moved out.
    pub(super) fn take_summaries(&self) -> ScanSummaries {
        self.summaries.take()
    }

    /// The SQL plans recorded since the last call, moved out.
    pub(super) fn take_explain(&self) -> Vec<ScanExplain> {
        self.explain
            .as_ref()
            .map_or_else(Vec::new, |buffer| buffer.take().scans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_explain_scans_at_limit() {
        let log = ScanLog::recording();
        for i in 0..200 {
            log.record_entry(&format!("SELECT {i}"), Coverage::Exact, None);
        }
        let explained = log.take_explain();
        assert_eq!(explained.len(), ScanExplain::MAX_SCANS);
        assert_eq!(log.take_summaries().len(), 200);
    }

    #[test]
    fn caps_explain_sql_bytes_at_limit() {
        let log = ScanLog::recording();
        let big_sql = "S".repeat(32 * 1024);
        for _ in 0..10 {
            log.record_entry(&big_sql, Coverage::Filtered, None);
        }
        let explained = log.take_explain();
        assert_eq!(explained.len(), 4);
        let total: usize = explained.iter().map(|s| s.sql.len()).sum();
        assert!(total <= MAX_EXPLAIN_SQL_BYTES);
    }

    #[test]
    fn oversized_middle_scan_stops_recording_to_preserve_prefix_order() {
        let log = ScanLog::recording();
        log.record_entry("SELECT 1", Coverage::Exact, None);
        let huge = "X".repeat(MAX_EXPLAIN_SQL_BYTES + 1);
        log.record_entry(&huge, Coverage::Filtered, None);
        log.record_entry("SELECT 3", Coverage::Exact, None);

        let explained = log.take_explain();
        assert_eq!(explained.len(), 1);
        assert_eq!(explained[0].sql, "SELECT 1");
        assert_eq!(log.take_summaries().len(), 3);
    }
}

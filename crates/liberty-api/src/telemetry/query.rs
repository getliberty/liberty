//! Query and database statement telemetry (OBS-5):
//!
//! - [`RecordedSteps`]: response extension attached by query handlers and read
//!   once by `telemetry::request::record_tenant` to add
//!   `liberty.tenant.query.steps` (`Counter::TenantQuerySteps`) through the
//!   single OBS-3 tenant rule without bypassing `TenantTable` or double-counting
//!   `liberty.tenant.overflow`.
//! - [`record_evaluation`]: records `liberty.query.steps`
//!   (`Histogram::QuerySteps`) and one `liberty.query.scans`
//!   (`Counter::QueryScans`) per scan with closed `liberty.pushdown.coverage`
//!   and `liberty.pushdown.fallback` attributes.
//! - [`aggregate_coverage`]: lattice meet of a query's scan coverages for the
//!   `evaluate` span's `liberty.pushdown.coverage` attribute.
//! - [`record_statement`]: records `db.client.operation.duration`
//!   (`Histogram::DbOperationDuration`) from a store `StatementEvent` with
//!   PostgreSQL semantic convention attributes and zero heap allocations.

use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_groq::EvalReport;
use liberty_store::{Coverage, Fallback, ScanSummaries, StatementEvent};

use super::{Attribute, AttributeValue, Recorder};

/// Response extension attached by a query handler carrying the evaluation's
/// step count so `telemetry::request::record_tenant` can record
/// `liberty.tenant.query.steps` under the exact tenant attribution it
/// already resolves. Never serialized onto the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordedSteps(pub(crate) u64);

/// Closed `liberty.pushdown.fallback` attribute value.
pub(crate) const fn fallback_label(fallback: Option<Fallback>) -> &'static str {
    match fallback {
        None => "none",
        Some(fallback) => fallback.as_str(),
    }
}

/// Lattice meet of all scan coverages in `scans` (`None` when the query ran
/// no database scan). Single-scan queries yield that scan's exact coverage.
/// `O(scans.len())`, zero allocations.
pub(crate) fn aggregate_coverage(scans: &ScanSummaries) -> Option<&'static str> {
    if scans.is_empty() {
        return None;
    }
    let mut filtered = true;
    let mut ordered = true;
    let mut sliced = true;
    for scan in scans.iter() {
        filtered &= scan.coverage.filtered();
        ordered &= scan.coverage.ordered();
        sliced &= scan.coverage.sliced();
    }
    let coverage = if sliced {
        Coverage::Exact
    } else {
        Coverage::of(filtered, ordered)
    };
    Some(coverage.as_str())
}

/// Records `liberty.query.steps` and one `liberty.query.scans` per scan in
/// `scans`. Zero heap allocations.
pub(crate) fn record_evaluation(
    recorder: &dyn Recorder,
    report: EvalReport,
    scans: &ScanSummaries,
) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "QueryLimits::max_steps (10^9) fits losslessly in f64 (2^53)"
    )]
    let steps = report.steps as f64;
    recorder.record(Histogram::QuerySteps, steps, &[]);
    for scan in scans.iter() {
        recorder.add(
            Counter::QueryScans,
            1,
            &[
                Attribute {
                    key: AttributeKey::LibertyPushdownCoverage,
                    value: AttributeValue::Static(scan.coverage.as_str()),
                },
                Attribute {
                    key: AttributeKey::LibertyPushdownFallback,
                    value: AttributeValue::Static(fallback_label(scan.fallback)),
                },
            ],
        );
    }
}

/// Records `steps` on `liberty.tenant.query.steps` under the tenant
/// attributes already resolved by `record_tenant`. Zero heap allocations.
pub(crate) fn record_tenant_steps(recorder: &dyn Recorder, steps: u64, tenant: [Attribute; 2]) {
    recorder.add(Counter::TenantQuerySteps, steps, &tenant);
}

/// Records `db.client.operation.duration` for one completed SQL statement
/// using PostgreSQL semantic convention attributes. Zero heap allocations.
pub(crate) fn record_statement(
    recorder: &dyn Recorder,
    event: &StatementEvent<'_>,
    namespace: Option<&'static str>,
) {
    let placeholder = Attribute {
        key: AttributeKey::DbSystemName,
        value: AttributeValue::Static("postgresql"),
    };
    let mut attrs = [placeholder; 5];
    attrs[1] = Attribute {
        key: AttributeKey::DbOperationName,
        value: AttributeValue::Static(event.operation.as_str()),
    };
    attrs[2] = Attribute {
        key: AttributeKey::DbQuerySummary,
        value: AttributeValue::Static(event.summary),
    };
    let mut len = 3;
    if let Some(ns) = namespace {
        attrs[len] = Attribute {
            key: AttributeKey::DbNamespace,
            value: AttributeValue::Static(ns),
        };
        len += 1;
    }
    if let Some(error_type) = event.outcome.error_type() {
        attrs[len] = Attribute {
            key: AttributeKey::ErrorType,
            value: AttributeValue::Static(error_type),
        };
        len += 1;
    }
    recorder.record(
        Histogram::DbOperationDuration,
        event.duration.as_secs_f64(),
        &attrs[..len],
    );
}

#[cfg(test)]
mod tests {
    use liberty_store::ScanSummary;

    use super::*;

    #[test]
    fn aggregate_coverage_computes_lattice_meet() {
        assert_eq!(aggregate_coverage(&ScanSummaries::default()), None);

        let mut single = ScanSummaries::default();
        single.push(ScanSummary {
            coverage: Coverage::Exact,
            fallback: None,
        });
        assert_eq!(aggregate_coverage(&single), Some("exact"));

        let mut mixed = ScanSummaries::default();
        mixed.push(ScanSummary {
            coverage: Coverage::Exact,
            fallback: None,
        });
        mixed.push(ScanSummary {
            coverage: Coverage::Filtered,
            fallback: None,
        });
        assert_eq!(aggregate_coverage(&mixed), Some("filtered"));

        let mut disjoint = ScanSummaries::default();
        disjoint.push(ScanSummary {
            coverage: Coverage::Filtered,
            fallback: None,
        });
        disjoint.push(ScanSummary {
            coverage: Coverage::Ordered,
            fallback: None,
        });
        assert_eq!(aggregate_coverage(&disjoint), Some("none"));
    }
}

//! Translate the telemetry catalog to Prometheus's default OTLP spelling.
//! Only a configured job and the authorized project ID enter as escaped literals.
//! Each evaluation reduces every matching replica to a single series.

use liberty_core::TelemetryLimits;
use liberty_core::telemetry::{
    AttributeKey, Counter, Histogram, ObservableGauge, ObservableUpDownCounter,
};
use liberty_manage::instance::{HistoryMetric, HistoryWindow, ProjectUsage, UsageMetric};

use liberty_store::{COMMIT_POOL_NAME, PRIMARY_POOL_NAME};

use crate::background::WorkerMetrics;
use crate::telemetry::POOL_USED_STATE;

pub(crate) fn query(metric: HistoryMetric, window: HistoryWindow, job: &str) -> String {
    let job = serde_json::Value::String(job.to_owned());
    let step = window.step_seconds();
    let capacity_span = u64::from(step) + TelemetryLimits::DEFAULT.export_interval.as_secs();
    let host = |gauge: ObservableGauge| {
        let name = gauge.spec().name.replace('.', "_");
        format!("100 * max(max_over_time({name}{{job={job}}}[{capacity_span}s]))")
    };
    let pool = |name: &str| pool_peak(&job, name, capacity_span);
    let series = |histogram: Histogram, kind| {
        distribution(
            Series::Duration(histogram),
            kind,
            &format!("job={job}"),
            step,
        )
    };
    let http = Histogram::HttpServerRequestDuration;
    match metric {
        HistoryMetric::HostCpu => host(ObservableGauge::HostCpuRatio),
        HistoryMetric::HostMemory => host(ObservableGauge::HostMemoryRatio),
        HistoryMetric::PrimaryPool => pool(PRIMARY_POOL_NAME),
        HistoryMetric::CommitPool => pool(COMMIT_POOL_NAME),
        HistoryMetric::Requests => series(http, Measure::Rate),
        HistoryMetric::Errors => series(
            http,
            Measure::Failures(AttributeKey::HttpResponseStatusCode, r#"=~"5..""#),
        ),
        HistoryMetric::Latency => series(http, Measure::P95),
        HistoryMetric::PoolWait => series(Histogram::DbConnectionWaitTime, Measure::P95),
        HistoryMetric::WebhookFailures => series(
            Histogram::WebhookAttemptDuration,
            Measure::Failures(
                AttributeKey::LibertyWebhookResult,
                &format!("=\"{}\"", WorkerMetrics::WEBHOOK_FAILED),
            ),
        ),
    }
}

// A process has a fixed pool limit. Divide within each instance before
// taking the busiest replica, so a larger pool cannot mask a full one.
fn pool_peak(job: &serde_json::Value, pool: &str, span: u64) -> String {
    let state = AttributeKey::DbClientConnectionState
        .as_str()
        .replace('.', "_");
    let key = AttributeKey::DbClientConnectionPoolName
        .as_str()
        .replace('.', "_");
    let peak = |metric: ObservableUpDownCounter, filter: &str| {
        let name = metric.spec().name.replace('.', "_");
        format!(r#"max_over_time({name}{{job={job},{key}="{pool}"{filter}}}[{span}s])"#)
    };
    let used = peak(
        ObservableUpDownCounter::DbConnectionCount,
        &format!(r#",{state}="{POOL_USED_STATE}""#),
    );
    let limit = peak(ObservableUpDownCounter::DbConnectionLimit, "");
    format!("100 * max({used} / ignoring ({state}) ({limit} > 0))")
}

#[derive(Clone, Copy)]
enum Measure<'a> {
    Rate,
    Failures(AttributeKey, &'a str),
    P95,
}

/// Every branch, including missing-error fallback, requires the exact project
/// label. Prometheus cannot match an absent, unadmitted or overflow project.
pub(super) fn usage(request: &ProjectUsage, job: &str) -> String {
    let labels = format!(
        "job={},{}={}",
        serde_json::json!(job),
        AttributeKey::LibertyProject.as_str().replace('.', "_"),
        serde_json::json!(request.project)
    );
    let series = |source, kind| distribution(source, kind, &labels, request.window.step_seconds());
    let requests = Series::Total(Counter::TenantRequests);
    match request.metric {
        UsageMetric::Requests => series(requests, Measure::Rate),
        UsageMetric::Errors => {
            let failures = liberty_api::telemetry::server_error_outcomes()
                .collect::<Vec<_>>()
                .join("|");
            series(
                requests,
                Measure::Failures(AttributeKey::LibertyOutcome, &format!(r#"=~"{failures}""#)),
            )
        }
        UsageMetric::Latency => series(
            Series::Duration(Histogram::TenantRequestDuration),
            Measure::P95,
        ),
        UsageMetric::ResponseBytes => {
            series(Series::Total(Counter::TenantResponseBytes), Measure::Rate)
        }
        UsageMetric::QuerySteps => series(Series::Total(Counter::TenantQuerySteps), Measure::Rate),
    }
}

#[derive(Clone, Copy)]
enum Series {
    Duration(Histogram),
    Total(Counter),
}

/// Use at least four export periods, overlapping adjacent buckets by one export.
pub(super) fn lookback(step: u32) -> u64 {
    let interval = TelemetryLimits::DEFAULT.export_interval.as_secs();
    (u64::from(step) + interval).max(4 * interval)
}

/// Rate before sum preserves resets on each replica.
fn distribution(series: Series, kind: Measure<'_>, labels: &str, step: u32) -> String {
    let span = lookback(step);
    let (name, suffix) = match series {
        Series::Duration(metric) => (metric.spec().name, "seconds_count"),
        Series::Total(metric) => (metric.spec().name, "total"),
    };
    let name = name.replace('.', "_");
    let rate =
        |suffix: &str, filter: &str| format!("rate({name}_{suffix}{{{labels}{filter}}}[{span}s])");
    let total = || format!("sum({})", rate(suffix, ""));
    match kind {
        Measure::Rate => total(),
        // Zero only where the corresponding total is observable.
        Measure::Failures(key, condition) => {
            let filter = format!(",{}{condition}", key.as_str().replace('.', "_"));
            format!("sum({}) or (0 * {})", rate(suffix, &filter), total())
        }
        Measure::P95 => {
            let buckets = rate("seconds_bucket", "");
            format!("histogram_quantile(0.95, sum by (le) ({buckets}))")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_series_never_fall_back_to_other_tenants() {
        let series = |metric| {
            usage(
                &ProjectUsage {
                    project: "p1".parse().unwrap(),
                    window: HistoryWindow::Day,
                    metric,
                    previous: false,
                },
                "prod",
            )
        };
        for metric in [
            UsageMetric::Requests,
            UsageMetric::Errors,
            UsageMetric::Latency,
            UsageMetric::ResponseBytes,
            UsageMetric::QuerySteps,
        ] {
            let query = series(metric);
            assert!(query.contains("liberty_tenant_"));
            assert_eq!(
                query.matches("rate(").count(),
                query.matches(r#"job="prod",liberty_project="p1""#).count(),
                "{query}"
            );
        }
        let errors = series(UsageMetric::Errors);
        assert!(errors.contains("liberty_outcome=~"));
        assert!(errors.ends_with(&format!("or (0 * {})", series(UsageMetric::Requests))));
        assert!(series(UsageMetric::QuerySteps).contains("query_steps_total"));
        assert!(series(UsageMetric::Latency).contains("seconds_bucket"));
    }

    #[test]
    fn escaped_job_and_zero_only_where_there_are_observations() {
        let errors = query(HistoryMetric::Errors, HistoryWindow::Month, "shop\"west");
        assert!(errors.contains(r#"job="shop\"west""#));
        assert!(errors.contains(r#"=~"5..""#));
        let traffic = query(HistoryMetric::Requests, HistoryWindow::Month, "shop\"west");
        assert!(errors.ends_with(&format!("or (0 * {traffic})")));
    }

    #[test]
    fn quantiles_combine_buckets_across_replicas_before_estimating() {
        for metric in [HistoryMetric::PoolWait, HistoryMetric::Latency] {
            let latency = query(metric, HistoryWindow::Hour, "prod");
            assert!(latency.starts_with("histogram_quantile(0.95, sum by (le) (rate("));
            assert!(latency.contains("_seconds_bucket{"));
        }
    }

    #[test]
    fn capacity_queries_overlap_by_one_export_interval_to_avoid_jitter_gaps() {
        let expected = format!(
            "[{}s]",
            u64::from(HistoryWindow::Hour.step_seconds())
                + TelemetryLimits::DEFAULT.export_interval.as_secs()
        );
        for metric in [
            HistoryMetric::HostCpu,
            HistoryMetric::HostMemory,
            HistoryMetric::PrimaryPool,
            HistoryMetric::CommitPool,
        ] {
            let promql = query(metric, HistoryWindow::Hour, "prod");
            assert!(
                promql.contains(&expected),
                "{metric:?} missing overlap span {expected}: {promql}"
            );
        }
    }
}

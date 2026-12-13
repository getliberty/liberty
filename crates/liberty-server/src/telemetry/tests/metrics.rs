//! Metrics: a recording reaches `<endpoint>/v1/metrics` with the
//! configured header, every instrument is built from its catalog row, and
//! a shutdown says when exports were not delivered. `allowlist`: no id or
//! token can label an instrument; `runtime`: the process's own
//! observables; `caches`: the request path's caches.

mod allowlist;
mod caches;
mod runtime;

use std::net::TcpListener;

use liberty_api::telemetry::Recorder as _;
use liberty_core::Limits;
use liberty_core::telemetry::InstrumentKind;
use liberty_core::telemetry::{Counter, Histogram};
use opentelemetry::metrics::MeterProvider as _;
use opentelemetry_sdk::metrics::data::{
    AggregatedMetrics, Metric, MetricData, ResourceMetrics, ScopeMetrics,
};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};

use super::super::recorder::OtelRecorder;
use super::receiver::{Collector, DecodedExports as _, by_attr, sum_points};
use super::{export, lazy_store, start};

#[tokio::test]
async fn a_recorded_counter_reaches_the_endpoint_with_its_headers() {
    let collector = Collector::answering();
    let base = format!("{}/base/", collector.url());
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("{base}v1/metrics"),
        "--otlp-headers",
        "x-api-key=k%201",
    ]);
    let (telemetry, pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    telemetry.recorder().add(Counter::TenantOverflow, 1, &[]);
    let report = pipeline.shutdown().await;
    let exports = collector.posted_to("/base/v1/metrics");
    let head = &exports.first().unwrap().headers;
    assert!(head.contains(&"x-api-key: k 1".to_owned()), "{head:?}");
    assert!(
        head.contains(&"content-type: application/x-protobuf".to_owned()),
        "{head:?}"
    );
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(
        report.deliveries.map(|d| (d.delivered, d.failed)),
        Some((1, 0))
    );
}

#[tokio::test]
async fn shutdown_reports_undelivered_exports() {
    // A port nothing listens on: the connection is refused.
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("http://{closed}/v1/metrics"),
    ]);
    let (telemetry, pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    telemetry.recorder().add(Counter::TenantOverflow, 1, &[]);
    let report = pipeline.shutdown().await;
    assert!(!report.is_clean(), "{report:?}");
    assert!(
        report
            .deliveries
            .is_some_and(|d| d.failed >= 1 && d.delivered == 0),
        "{report:?}"
    );
}

#[test]
fn every_instrument_is_built_from_its_catalog_row() {
    let exporter = InMemoryMetricExporter::default();
    let meters = SdkMeterProvider::builder()
        .with_reader(PeriodicReader::builder(exporter.clone()).build())
        .build();
    let recorder = OtelRecorder::new(&meters.meter("test"));
    for counter in Counter::ALL {
        recorder.add(*counter, 1, &[]);
    }
    for histogram in Histogram::ALL {
        recorder.record(*histogram, 0.3, &[]);
    }
    meters.force_flush().unwrap();
    let exported = exporter.get_finished_metrics().unwrap();
    let metrics: Vec<_> = exported
        .iter()
        .flat_map(ResourceMetrics::scope_metrics)
        .flat_map(ScopeMetrics::metrics)
        .collect();
    let recorded = Counter::ALL.iter().map(|counter| counter.spec());
    let recorded = recorded.chain(Histogram::ALL.iter().map(|histogram| histogram.spec()));
    for spec in recorded {
        let metric = metrics
            .iter()
            .find(|metric| metric.name() == spec.name)
            .unwrap();
        assert_eq!(
            (metric.unit(), metric.description()),
            (spec.unit.as_str(), spec.description)
        );
        assert_eq!(aggregation(metric), spec.kind, "{}", spec.name);
        if let AggregatedMetrics::F64(MetricData::Histogram(histogram)) = metric.data() {
            let bounds: Vec<f64> = histogram.data_points().next().unwrap().bounds().collect();
            assert_eq!(bounds, spec.buckets, "{}", spec.name);
        }
    }
    meters.shutdown().unwrap();
}

/// The catalog kind an exported metric's aggregation implements.
fn aggregation(metric: &Metric) -> InstrumentKind {
    match metric.data() {
        AggregatedMetrics::U64(MetricData::Sum(sum)) if sum.is_monotonic() => {
            InstrumentKind::Counter
        }
        AggregatedMetrics::F64(MetricData::Histogram(_)) => InstrumentKind::Histogram,
        AggregatedMetrics::I64(MetricData::Sum(sum)) if !sum.is_monotonic() => {
            InstrumentKind::ObservableUpDownCounter
        }
        other => panic!(
            "{} exports an unexpected aggregation: {other:?}",
            metric.name()
        ),
    }
}

#[tokio::test]
async fn no_export_starts_nothing() {
    let (_, pipeline) = start(None, Limits::DEFAULT.telemetry).unwrap();
    let report = pipeline.shutdown().await;
    assert!(
        report.is_clean() && report.deliveries.is_none(),
        "{report:?}"
    );
}

#[tokio::test]
async fn admission_and_pool_observables_reach_the_receiver() {
    use std::collections::BTreeMap;

    use liberty_core::HttpLimits;
    use liberty_testkit::{TEST_LIMITS, builder_with_store};

    let collector = Collector::answering();
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("{}/v1/metrics", collector.url()),
    ]);
    let (telemetry, mut pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    let store = lazy_store();
    let commit_limit = store.commit_pool_stats().max;
    let limits = HttpLimits {
        max_concurrent_requests: 12,
        max_listeners: 5,
        ..TEST_LIMITS
    };
    let state = builder_with_store(store.clone())
        .limits(limits)
        .telemetry(telemetry)
        .build()
        .unwrap();
    super::observables(&mut pipeline, &state, &store, false);
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");

    let exported = collector.metrics();
    assert_eq!(
        by_attr(&exported, "liberty.admission.capacity", "liberty.gate"),
        // A pool of 10: reserve 2, export slots 2, query slots 6.
        BTreeMap::from([
            ("export".to_owned(), 2),
            ("listeners".to_owned(), 5),
            ("query_slot".to_owned(), 6),
            ("requests".to_owned(), 12),
        ])
    );
    assert_eq!(
        by_attr(&exported, "liberty.admission.in_use", "liberty.gate"),
        BTreeMap::from([
            ("export".to_owned(), 0),
            ("listeners".to_owned(), 0),
            ("query_slot".to_owned(), 0),
            ("requests".to_owned(), 0),
        ])
    );
    assert_pool_points(&exported, commit_limit);
    let halted = sum_points(&exported, "liberty.sequencer.halted");
    assert_eq!(halted.len(), 1);
    assert_eq!(halted[0].1, 0);
}

fn assert_pool_points(
    exported: &[opentelemetry_proto::tonic::metrics::v1::Metric],
    commit_limit: u32,
) {
    use liberty_store::{COMMIT_POOL_NAME, PRIMARY_POOL_NAME};
    use std::collections::BTreeMap;

    let conn_points = sum_points(exported, "db.client.connection.count");
    assert_eq!(conn_points.len(), 4);
    for pool in [PRIMARY_POOL_NAME, COMMIT_POOL_NAME] {
        let counts: BTreeMap<_, _> = conn_points
            .iter()
            .filter(|(attrs, _)| attrs["db.client.connection.pool.name"] == pool)
            .map(|(attrs, value)| (attrs["db.client.connection.state"].as_str(), *value))
            .collect();
        assert_eq!(counts, BTreeMap::from([("idle", 0), ("used", 0)]));
    }
    assert_eq!(
        by_attr(
            exported,
            "db.client.connection.limit",
            "db.client.connection.pool.name"
        ),
        BTreeMap::from([
            (PRIMARY_POOL_NAME.to_owned(), 10),
            (COMMIT_POOL_NAME.to_owned(), i64::from(commit_limit))
        ])
    );
    assert_eq!(
        by_attr(
            exported,
            "db.client.connection.pending_requests",
            "db.client.connection.pool.name"
        ),
        BTreeMap::from([(PRIMARY_POOL_NAME.to_owned(), 0)])
    );
}

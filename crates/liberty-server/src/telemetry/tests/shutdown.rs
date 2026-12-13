//! The shutdown: it flushes what is pending, and the three providers stop
//! together under one deadline, so a collector that never answers costs
//! one export timeout, not one per signal.

use std::time::{Duration, Instant};

use liberty_core::telemetry::Counter;
use liberty_core::{Limits, TelemetryLimits};

use super::super::logs::LogFormat;
use super::receiver::{Collector, DecodedExports as _};
use super::{QUICK, export, start, subscriber};

#[tokio::test]
async fn shutdown_flushes_pending_spans() {
    let collector = Collector::answering();
    let url = collector.url();
    let export = export(&[
        "--otlp-traces-endpoint",
        &format!("{url}/v1/traces"),
        "--traces-sampler",
        "always_on",
    ]);
    // No batch is due before the shutdown: only its flush delivers.
    let limits = TelemetryLimits {
        export_delay: Duration::from_secs(600),
        ..Limits::DEFAULT.telemetry
    };
    let (_, pipeline) = start(Some(&export), limits).unwrap();
    let (dispatch, _) = subscriber(LogFormat::Json, "info", pipeline.layers());
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info_span!("pending").in_scope(|| {});
    });
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");
    let spans = collector.spans();
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].name, "pending");
}

#[tokio::test]
async fn providers_shut_down_concurrently_under_one_deadline() {
    let hole = Collector::black_hole();
    let url = hole.url();
    let export = export(&["--otlp-endpoint", &url, "--traces-sampler", "always_on"]);
    let (telemetry, pipeline) = start(Some(&export), QUICK).unwrap();
    let (dispatch, _) = subscriber(LogFormat::Json, "info", pipeline.layers());
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info_span!("pending").in_scope(|| tracing::info!("a pending record"));
    });
    telemetry.recorder().add(Counter::TenantOverflow, 1, &[]);
    let started = Instant::now();
    let report = pipeline.shutdown().await;
    let took = started.elapsed();
    // One after the other, the three final exports would take three
    // export timeouts.
    assert!(took < QUICK.export_timeout * 2, "{took:?}");
    assert!(!report.is_clean(), "{report:?}");
    let deliveries = report.deliveries.unwrap();
    assert_eq!(deliveries.delivered, 0, "{report:?}");
    assert!(
        deliveries.failed >= 3,
        "one final export per signal: {report:?}"
    );
}

/// Send a rejected request and a transport failure through the very client
/// the exporter uses. Each successful collection reads the same lifetime sum.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn otlp_failures_are_reported_before_shutdown_without_double_counting() {
    use liberty_testkit::{offline_state, spawn_server};
    use opentelemetry_http::{Bytes, HttpClient as _, Request};

    let collector = Collector::answering();
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("{}/v1/metrics", collector.url()),
    ]);
    let (_, pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    let client = pipeline.client.as_ref().unwrap();
    let meters = pipeline.meters.as_ref().unwrap();
    let request = |url: String| Request::post(url).body(Bytes::new()).unwrap();

    // The local API is not an OTLP receiver and returns a real HTTP error.
    let server = spawn_server(offline_state()).await;
    let rejected = client
        .send_bytes(request(format!("{}/v1/traces", server.base_url)))
        .await
        .unwrap();
    assert!(rejected.status().is_client_error(), "{rejected:?}");
    meters.force_flush().unwrap();
    assert_eq!(export_failures(&collector), [1]);

    let disconnected = Collector::black_hole();
    disconnected.release();
    assert!(
        client
            .send_bytes(request(disconnected.url()))
            .await
            .is_err()
    );
    meters.force_flush().unwrap();
    assert_eq!(export_failures(&collector), [1, 2]);
    let report = pipeline.shutdown().await;
    assert!(!report.is_clean());
    assert_eq!(export_failures(&collector), [1, 2, 2]);
    assert_eq!(
        report.deliveries.map(|d| (d.delivered, d.failed)),
        Some((3, 2))
    );
    server.shutdown().await;
}

fn export_failures(collector: &Collector) -> Vec<i64> {
    use opentelemetry_proto::tonic::metrics::v1::{
        AggregationTemporality, metric::Data, number_data_point::Value,
    };
    collector
        .metrics()
        .into_iter()
        .filter(|m| m.name == "liberty.otlp.request_failures")
        .map(|metric| {
            let Some(Data::Sum(sum)) = metric.data else {
                panic!("expected a cumulative sum")
            };
            assert!(sum.is_monotonic);
            assert_eq!(
                sum.aggregation_temporality(),
                AggregationTemporality::Cumulative
            );
            let [point] = sum.data_points.as_slice() else {
                panic!("expected a single point")
            };
            assert!(
                point.attributes.is_empty(),
                "unexpected labels: {:?}",
                point.attributes
            );
            let Some(Value::AsInt(value)) = point.value else {
                panic!("expected an integer")
            };
            value
        })
        .collect()
}

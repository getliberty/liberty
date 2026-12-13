//! The process's own observables reach the receiver with their catalog
//! names, units and only closed attributes: active requests by method and
//! scheme, the async runtime's tasks and queue, resident memory and host ratios.

use liberty_core::Limits;
use liberty_core::telemetry::{ObservableGauge, ObservableUpDownCounter};
use liberty_testkit::builder_with_store;
use opentelemetry_proto::tonic::metrics::v1::{Metric, metric::Data, number_data_point::Value};

use super::super::receiver::{Collector, DecodedExports as _, sum_points};
use super::super::{export, lazy_store, start};

#[tokio::test]
async fn active_requests_runtime_and_memory_reach_the_receiver() {
    let collector = Collector::answering();
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("{}/v1/metrics", collector.url()),
    ]);
    let (telemetry, mut pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    let store = lazy_store();
    let state = builder_with_store(store.clone())
        .telemetry(telemetry)
        .build()
        .unwrap();
    super::super::observables(&mut pipeline, &state, &store, false);
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");
    let exported = collector.metrics();

    for observable in [
        ObservableUpDownCounter::HttpServerActiveRequests,
        ObservableUpDownCounter::RuntimeTasks,
        ObservableUpDownCounter::RuntimeGlobalQueueDepth,
        ObservableUpDownCounter::ProcessMemoryUsage,
    ] {
        let spec = observable.spec();
        let metric = exported.iter().find(|m| m.name == spec.name).unwrap();
        assert_eq!(
            (metric.unit.as_str(), metric.description.as_str()),
            (spec.unit.as_str(), spec.description)
        );
    }
    let active = sum_points(&exported, "http.server.active_requests");
    // Every method (9 known and `_OTHER`) over both schemes, all idle.
    assert_eq!(active.len(), 20, "{active:?}");
    for (attributes, value) in &active {
        assert_eq!(*value, 0);
        let keys: Vec<_> = attributes.keys().map(String::as_str).collect();
        assert_eq!(keys, ["http.request.method", "url.scheme"]);
    }
    assert!(
        active
            .iter()
            .any(|(a, _)| a["http.request.method"] == "_OTHER")
    );
    assert_host_ratios(&exported);
    let memory = sum_points(&exported, "process.memory.usage");
    assert!(memory.len() == 1 && memory[0].1 > 0, "{memory:?}");
    assert_eq!(sum_points(&exported, "liberty.runtime.tasks").len(), 1);
    let queue = sum_points(&exported, "liberty.runtime.global_queue.depth");
    assert!(queue.len() == 1 && queue[0].1 >= 0, "{queue:?}");
}

fn assert_host_ratios(exported: &[Metric]) {
    for gauge in [
        ObservableGauge::HostCpuRatio,
        ObservableGauge::HostMemoryRatio,
    ] {
        let spec = gauge.spec();
        let metric = exported.iter().find(|m| m.name == spec.name).unwrap();
        assert_eq!(metric.unit, spec.unit.as_str());
        let Some(Data::Gauge(data)) = &metric.data else {
            panic!("expected gauge {metric:?}");
        };
        let [point] = data.data_points.as_slice() else {
            panic!("expected one point {metric:?}");
        };
        assert_eq!(point.attributes, []);
        assert!(matches!(point.value, Some(Value::AsDouble(x)) if (0.0..=1.0).contains(&x)));
    }
}

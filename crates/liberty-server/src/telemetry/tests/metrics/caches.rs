//! The request path's caches reach the receiver as
//! `liberty.cache.{hits,misses,evictions}`: one monotonic point per cache,
//! labelled only by its closed `liberty.cache.name`.

use liberty_core::Limits;
use liberty_core::telemetry::ObservableCounter;
use liberty_testkit::builder_with_store;

use super::super::receiver::{Collector, DecodedExports as _, sum_points};
use super::super::{export, lazy_store, start};

#[tokio::test]
async fn every_cache_instrument_reaches_the_receiver_per_cache() {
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

    for instrument in [
        ObservableCounter::CacheHits,
        ObservableCounter::CacheMisses,
        ObservableCounter::CacheEvictions,
    ] {
        let spec = instrument.spec();
        let metric = exported.iter().find(|m| m.name == spec.name).unwrap();
        assert_eq!(
            (metric.unit.as_str(), metric.description.as_str()),
            (spec.unit.as_str(), spec.description)
        );
        let mut names: Vec<String> = sum_points(&exported, spec.name)
            .into_iter()
            .map(|(attributes, value)| {
                assert_eq!(value, 0, "{}: nothing looked up yet", spec.name);
                let keys: Vec<_> = attributes.keys().map(String::as_str).collect();
                assert_eq!(keys, ["liberty.cache.name"], "{}", spec.name);
                attributes["liberty.cache.name"].clone()
            })
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["cors_origins", "credential", "grant_filter", "groq_compile"],
            "{}",
            spec.name
        );
    }
}

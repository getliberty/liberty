//! The asset observables reach the receiver (OBS-6): the transform cache's
//! counters, the compute pool as the `compute` admission gate, and the GC's
//! counters and last-sweep gauge.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use liberty_api::AppState;
use liberty_api::telemetry::Telemetry;
use liberty_assets::{BlobConfig, GcReport, GcVerdictCounts, PublicCdnUrl};
use liberty_core::Limits;
use liberty_store::Store;
use liberty_testkit::{builder_with_store, saturate_compute};
use opentelemetry_proto::tonic::metrics::v1::metric::Data;

use super::receiver::{Collector, DecodedExports as _, by_attr, sum_points};
use super::{export, lazy_store, start};

/// A state with asset storage over a lazy store, and that store.
async fn state_with_assets(telemetry: Telemetry) -> (AppState, Store) {
    let store = lazy_store();
    let blobs = BlobConfig::from_url("memory://")
        .unwrap()
        .connect(Limits::DEFAULT.assets.blob)
        .await
        .unwrap();
    let state = builder_with_store(store.clone())
        .telemetry(telemetry)
        .blob_storage(
            blobs,
            PublicCdnUrl::new("https://cdn.example.test").unwrap(),
            NonZeroUsize::new(2).unwrap(),
            &Limits::DEFAULT,
        )
        .unwrap()
        .build()
        .unwrap();
    (state, store)
}

#[tokio::test]
async fn asset_observables_reach_the_receiver() {
    let collector = Collector::answering();
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("{}/v1/metrics", collector.url()),
    ]);
    let (telemetry, mut pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    let (state, store) = state_with_assets(telemetry).await;
    let gc = super::observables(&mut pipeline, &state, &store, true).unwrap();
    gc.observe(&Ok(GcReport {
        verdicts: GcVerdictCounts {
            deleted: 2,
            ..GcVerdictCounts::default()
        },
        ..GcReport::default()
    }));
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");

    let exported = collector.metrics();
    let pool = state.compute_pool().unwrap();
    assert_eq!(
        by_attr(&exported, "liberty.admission.capacity", "liberty.gate")["compute"],
        i64::try_from(pool.capacity()).unwrap()
    );
    assert_eq!(
        by_attr(&exported, "liberty.admission.in_use", "liberty.gate")["compute"],
        0
    );
    let cache = |name| by_attr(&exported, name, "liberty.cache.layer");
    assert_eq!(cache("liberty.transform_cache.hits")["memory"], 0);
    for name in [
        "liberty.transform_cache.renders",
        "liberty.transform_cache.memory",
    ] {
        assert_eq!(
            sum_points(&exported, name),
            [(BTreeMap::new(), 0)],
            "{name}"
        );
    }
    assert_eq!(
        by_attr(
            &exported,
            "liberty.transform_cache.writes",
            "liberty.cache.write"
        )["written"],
        0
    );
    assert_eq!(
        by_attr(&exported, "liberty.gc.verdicts", "liberty.gc.verdict")["deleted"],
        2
    );
    let last_sweep = exported
        .iter()
        .find(|metric| metric.name == "liberty.gc.last_sweep")
        .expect("the last sweep gauge is exported once a sweep ran");
    assert!(
        matches!(last_sweep.data, Some(Data::Gauge(_))),
        "{last_sweep:?}"
    );
}

#[tokio::test]
async fn compute_sheds_reach_the_receiver() {
    let collector = Collector::answering();
    let export = export(&[
        "--otlp-metrics-endpoint",
        &format!("{}/v1/metrics", collector.url()),
    ]);
    let (telemetry, mut pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    let (state, store) = state_with_assets(telemetry).await;
    super::observables(&mut pipeline, &state, &store, false);
    let pool = state.compute_pool().unwrap();
    let permits = saturate_compute(pool).await.unwrap();
    let shed = i64::try_from(pool.shed()).unwrap();
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");
    drop(permits);
    assert_eq!(pool.admitted(), 0);
    let refused = by_attr(
        &collector.metrics(),
        "liberty.admission.refused",
        "liberty.gate",
    );
    assert_eq!(refused["compute"], shed);
}

//! The asset observables (OBS-6): the transform cache's counters, read from
//! the cache's own snapshot, and the blob GC's last-sweep age. Registered
//! only when the server has blob storage.

use liberty_api::AppState;
use liberty_api::telemetry::{GcTelemetry, cache_points};
use liberty_core::telemetry::{ObservableCounter, ObservableGauge, ObservableUpDownCounter};

use super::super::pipeline::Pipeline;
use super::u64_to_i64;

/// Registers the transform cache's instruments on `pipeline` when `state`
/// serves assets, and the GC's last-sweep gauge when `gc` is given.
pub(super) fn register(pipeline: &mut Pipeline, state: &AppState, gc: Option<GcTelemetry>) {
    if let Some(assets) = state.assets() {
        for counter in [
            ObservableCounter::TransformCacheHits,
            ObservableCounter::TransformCacheRenders,
            ObservableCounter::TransformCacheWrites,
        ] {
            let assets = assets.clone();
            pipeline.observe_counter(counter, move |emit| {
                cache_points(&assets.counters().cache, counter, emit);
            });
        }
        let assets = assets.clone();
        pipeline.observe(ObservableUpDownCounter::TransformCacheMemory, move || {
            u64_to_i64(assets.counters().cache.memory_bytes)
        });
    }
    if let Some(gc) = gc {
        pipeline.observe_gauge(ObservableGauge::GcLastSweep, move || {
            gc.seconds_since_last_sweep().map(u64_to_i64)
        });
    }
}

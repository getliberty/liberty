//! Observable metric callbacks (OBS-4): reads point-in-time snapshots of
//! admission gates (the asset compute pool among them, OBS-6), the primary and commit
//! database connection pools and the sequencer's halted-dataset counter at
//! OpenTelemetry collection time with zero hot-path overhead. The asset
//! instruments are in `assets`, the request, runtime and process ones in
//! `runtime`, the request path's caches in `caches`.

use std::sync::Arc;

use liberty_api::telemetry::{
    Attribute, AttributeValue, GcTelemetry, ShedReporter, Telemetry, compute_snapshot,
    gate_attribute, pool_name_attribute, pool_observer,
};
use liberty_api::{AdmissionGates, AppState, GateSnapshot};
use liberty_assets::ComputePool;
use liberty_core::telemetry::{AttributeKey, ObservableUpDownCounter};
use liberty_store::{COMMIT_POOL_NAME, PRIMARY_POOL_NAME, Store};

use super::pipeline::Pipeline;
use crate::metrics_reader::SystemMetricsReader;

mod assets;
mod caches;
mod runtime;

/// Attaches the pool telemetry observer to `store` when metrics export is
/// enabled on `pipeline`.
pub(crate) fn attach_pool_observer(pipeline: &Pipeline, store: Store) -> Store {
    match pipeline.counts() {
        Some(recorder) => store.with_pool_observer(pool_observer(recorder)),
        None => store,
    }
}

/// Registers every process-level observable instrument on `pipeline` (no-op
/// when metrics export is disabled), and returns the blob GC's counter set
/// when the server has blob storage (`has_blob_gc`) and exports metrics.
pub(crate) fn register(
    pipeline: &mut Pipeline,
    state: &AppState,
    store: &Store,
    metrics: Arc<SystemMetricsReader>,
    has_blob_gc: bool,
) -> Option<GcTelemetry> {
    pipeline.meters.as_ref()?;
    let halted = store.clone();
    pipeline.observe(ObservableUpDownCounter::SequencerHalted, move || {
        halted.halted_datasets()
    });
    register_admission(pipeline, state);
    register_process(pipeline, state.telemetry(), store, metrics);
    caches::register(pipeline, state);
    let gc = pipeline
        .counts()
        .filter(|_| has_blob_gc)
        .map(GcTelemetry::new);
    assets::register(pipeline, state, gc.clone());
    gc
}

/// Observables shared by the standalone Console and the content server.
pub(crate) fn register_process(
    pipeline: &mut Pipeline,
    telemetry: &Telemetry,
    store: &Store,
    metrics: Arc<SystemMetricsReader>,
) {
    if pipeline.meters.is_some() {
        runtime::register(pipeline, telemetry, metrics);
        register_pool(pipeline, store);
    }
}

/// The admission gates, the compute pool among them: occupancy, capacity,
/// and the compute pool's shed jobs as refusals.
fn register_admission(pipeline: &mut Pipeline, state: &AppState) {
    let gates = state.admission_gates();
    let compute = state.compute_pool().cloned();
    let shed = pipeline.counts().map(ShedReporter::new);
    let in_use = (gates.clone(), compute.clone());
    pipeline.observe_up_down(ObservableUpDownCounter::AdmissionInUse, move |emit| {
        for snap in gate_snapshots(&in_use.0, in_use.1.as_deref()) {
            emit(usize_to_i64(snap.in_use), &[gate_attribute(snap.gate)]);
        }
        report_compute_sheds(in_use.1.as_deref(), shed.as_ref());
    });

    pipeline.observe_up_down(ObservableUpDownCounter::AdmissionCapacity, move |emit| {
        for snap in gate_snapshots(&gates, compute.as_deref()) {
            emit(usize_to_i64(snap.capacity), &[gate_attribute(snap.gate)]);
        }
    });
}

/// Adds the compute pool's newly shed jobs to `liberty.admission.refused`.
/// Run from the `in_use` collection callback: the SDK's only collection-time
/// hook, and `refused` is a sync counter that cannot also be observable
/// under its name. The request path cannot count these (`AssetError::Busy`
/// is also raised by upload limits). Pinned by the receiver test
/// `compute_sheds_reach_the_receiver`.
fn report_compute_sheds(pool: Option<&ComputePool>, shed: Option<&ShedReporter>) {
    if let (Some(pool), Some(shed)) = (pool, shed) {
        shed.report(pool.shed());
    }
}

/// Database connection state selected by pool utilization queries.
pub(crate) const POOL_USED_STATE: &str = "used";

/// Both pools expose occupancy. Only the primary pool tracks pending requests.
fn register_pool(pipeline: &mut Pipeline, store: &Store) {
    let source = store.clone();
    let pools = move || {
        [
            (PRIMARY_POOL_NAME, source.pool_stats()),
            (COMMIT_POOL_NAME, source.commit_pool_stats()),
        ]
    };
    // The pool maxima are fixed at startup. Avoid locking the commit pool twice per export.
    let limits = pools().map(|(pool, stats)| (pool, i64::from(stats.max)));
    pipeline.observe_up_down(ObservableUpDownCounter::DbConnectionCount, move |emit| {
        for (pool, stats) in pools() {
            let name = pool_name_attribute(pool);
            emit(i64::from(stats.idle), &[pool_state("idle"), name]);
            emit(i64::from(stats.used), &[pool_state(POOL_USED_STATE), name]);
        }
    });
    pipeline.observe_up_down(ObservableUpDownCounter::DbConnectionLimit, move |emit| {
        for (pool, limit) in limits {
            emit(limit, &[pool_name_attribute(pool)]);
        }
    });
    let store = store.clone();
    pipeline.observe_up_down(
        ObservableUpDownCounter::DbConnectionPendingRequests,
        move |emit| {
            let stats = store.pool_stats();
            emit(
                u64_to_i64(stats.pending),
                &[pool_name_attribute(PRIMARY_POOL_NAME)],
            );
        },
    );
}

/// The observed admission gates, the compute pool's last (when the server
/// has asset storage).
fn gate_snapshots<'a>(
    gates: &'a AdmissionGates,
    compute: Option<&'a ComputePool>,
) -> impl Iterator<Item = GateSnapshot> + 'a {
    gates
        .snapshots()
        .into_iter()
        .chain(compute.map(compute_snapshot))
}

const fn pool_state(state: &'static str) -> Attribute {
    Attribute {
        key: AttributeKey::DbClientConnectionState,
        value: AttributeValue::Static(state),
    }
}

const fn u64_to_i64(value: u64) -> i64 {
    #[expect(clippy::cast_possible_wrap, reason = "bounded to i64::MAX")]
    let capped = if value > i64::MAX as u64 {
        i64::MAX
    } else {
        value as i64
    };
    capped
}

const fn usize_to_i64(value: usize) -> i64 {
    u64_to_i64(value as u64)
}

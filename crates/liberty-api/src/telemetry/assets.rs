//! Asset, compute and garbage-collection telemetry (OBS-6). Everything here
//! reads or forwards a count the asset crate already keeps; nothing counts
//! a second time.
//!
//! - [`cache_points`]: the transform cache's observable counters
//!   (`liberty.transform_cache.{hits,renders,writes}`) from one
//!   [`CacheCounters`] snapshot.
//! - [`compute_snapshot`] and [`ShedReporter`]: the compute pool as the
//!   admission gate `liberty.gate=compute`, through OBS-4's
//!   `liberty.admission.{in_use,capacity,refused}` instruments. The pool's
//!   shed count is cumulative, so `ShedReporter` adds only the growth since
//!   it last looked.
//! - [`GcTelemetry`]: what a blob garbage-collection sweep did
//!   (`liberty.gc.*`), counted from its [`GcReport`], a stopped sweep's
//!   partial report included.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use liberty_assets::{
    BlobGcVerdict, CacheCounters, ComputePool, GcError, GcReport, GcVerdictCounts,
};
use liberty_core::telemetry::{AttributeKey, Counter, ObservableCounter};

use super::{Attribute, AttributeValue, Recorder, gate_attribute};
use crate::admission::{GateKind, GateSnapshot};

const fn label(key: AttributeKey, value: &'static str) -> Attribute {
    Attribute {
        key,
        value: AttributeValue::Static(value),
    }
}

/// Declares a closed label enum with its exported names: the values of one
/// `liberty.*` attribute, so no value is a bare literal at a call site.
macro_rules! labels {
    ($(#[doc = $doc:literal])* $enum:ident, $key:ident { $($variant:ident = $name:literal),+ $(,)? }) => {
        $(#[doc = $doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum $enum {
            $($variant),+
        }

        impl $enum {
            /// The attribute for this value.
            const fn attribute(self) -> Attribute {
                label(AttributeKey::$key, match self {
                    $(Self::$variant => $name),+
                })
            }
        }
    };
}

labels! {
    /// `liberty.cache.layer`.
    CacheLayer, LibertyCacheLayer { Memory = "memory", Derived = "derived" }
}
labels! {
    /// `liberty.cache.write`.
    CacheWrite, LibertyCacheWrite { Written = "written", Failed = "failed", Skipped = "skipped" }
}
labels! {
    /// `liberty.gc.result`.
    SweepResult, LibertyGcResult { Completed = "completed", Stopped = "stopped" }
}
labels! {
    /// `liberty.gc.staging.result`.
    StagingResult, LibertyGcStagingResult { Deleted = "deleted", Failed = "failed" }
}

/// `liberty.gc.verdict` for `verdict`: a new verdict fails to compile here
/// until it is named.
const fn verdict_attribute(verdict: BlobGcVerdict) -> Attribute {
    label(
        AttributeKey::LibertyGcVerdict,
        match verdict {
            BlobGcVerdict::Deleted => "deleted",
            BlobGcVerdict::Released => "released",
            BlobGcVerdict::Referenced => "referenced",
            BlobGcVerdict::RecentlyClaimed => "recently_claimed",
            BlobGcVerdict::Missing => "missing",
        },
    )
}

/// Emits the points of `instrument` from `counters`: the cache's own
/// cumulative counts, under the attribute each catalog row declares.
/// Non-cache instruments produce no points. Zero heap allocations.
pub fn cache_points(
    counters: &CacheCounters,
    instrument: ObservableCounter,
    emit: &mut dyn FnMut(u64, &[Attribute]),
) {
    // Every field, so a new counter fails to compile until it is exported
    // (`memory_bytes` is the up-down `liberty.transform_cache.memory`).
    let CacheCounters {
        memory_hits,
        derived_hits,
        renders,
        derived_writes,
        derived_write_failures,
        derived_writes_skipped,
        memory_bytes: _,
    } = *counters;
    match instrument {
        ObservableCounter::OtlpRequestFailures
        | ObservableCounter::CacheHits
        | ObservableCounter::CacheMisses
        | ObservableCounter::CacheEvictions => {}
        ObservableCounter::TransformCacheHits => {
            emit(memory_hits, &[CacheLayer::Memory.attribute()]);
            emit(derived_hits, &[CacheLayer::Derived.attribute()]);
        }
        ObservableCounter::TransformCacheRenders => emit(renders, &[]),
        ObservableCounter::TransformCacheWrites => {
            emit(derived_writes, &[CacheWrite::Written.attribute()]);
            emit(derived_write_failures, &[CacheWrite::Failed.attribute()]);
            emit(derived_writes_skipped, &[CacheWrite::Skipped.attribute()]);
        }
    }
}

/// The compute pool as an admission gate: jobs admitted (running or
/// waiting) against its slots. `O(1)`, lock-free.
pub fn compute_snapshot(pool: &ComputePool) -> GateSnapshot {
    GateSnapshot {
        gate: GateKind::Compute,
        in_use: pool.admitted(),
        capacity: pool.capacity(),
    }
}

/// Reports the compute pool's shed jobs on `liberty.admission.refused`
/// (`liberty.gate=compute`), each once.
///
/// The pool refuses with `AssetError::Busy`, which the upload path also
/// raises for its body memory and blob claims, so the request path cannot
/// tell a shed transform from those; the pool's own shed count can. Each
/// report adds the growth since the last one, so any number of collections,
/// in any order, add up to the pool's count.
#[derive(Debug)]
pub struct ShedReporter {
    recorder: Arc<dyn Recorder>,
    reported: AtomicU64,
}

impl ShedReporter {
    /// A reporter into `recorder`, starting from no shed job reported.
    pub fn new(recorder: Arc<dyn Recorder>) -> Self {
        Self {
            recorder,
            reported: AtomicU64::new(0),
        }
    }

    /// Reports the jobs shed since the last report, given the pool's
    /// cumulative `shed_total` (`ComputePool::shed`).
    pub fn report(&self, shed_total: u64) {
        let reported = self.reported.fetch_max(shed_total, Ordering::Relaxed);
        let new = shed_total.saturating_sub(reported);
        if new > 0 {
            let gate = [gate_attribute(GateKind::Compute)];
            self.recorder.add(Counter::AdmissionRefused, new, &gate);
        }
    }
}

/// Counts blob garbage-collection sweeps into the `liberty.gc.*` counters
/// and remembers when the last one ran to the end. Cheap to clone: the
/// sweep worker records, the `liberty.gc.last_sweep` gauge reads.
#[derive(Debug, Clone)]
pub struct GcTelemetry {
    recorder: Arc<dyn Recorder>,
    last_completed: Arc<Mutex<Option<Instant>>>,
}

impl GcTelemetry {
    /// A counter set recording into `recorder`, with no sweep run yet.
    pub fn new(recorder: Arc<dyn Recorder>) -> Self {
        Self {
            recorder,
            last_completed: Arc::default(),
        }
    }

    /// Counts one sweep's outcome. A stopped sweep still counts what it did
    /// before it stopped (its partial report), under
    /// `liberty.gc.result=stopped`; only a completed one marks the last
    /// sweep. Zero heap allocations.
    pub fn observe(&self, outcome: &Result<GcReport, GcError>) {
        let (report, result) = match outcome {
            Ok(report) => (report, SweepResult::Completed),
            Err(stopped) => (&*stopped.partial, SweepResult::Stopped),
        };
        self.count(Counter::GcSweeps, 1, &[result.attribute()]);
        // Every field, so a new one fails to compile until it is counted
        // (the orphan counts are not exported: plan follow-up).
        let GcReport {
            candidates: _,
            abandoned: _,
            verdicts,
            object_failures,
            staging_deleted,
            staging_failures,
            orphans_deleted: _,
            orphan_failures: _,
            scan_wrapped: _,
        } = report;
        let GcVerdictCounts {
            deleted,
            released,
            referenced,
            recently_claimed,
            missing,
        } = *verdicts;
        for (verdict, count) in [
            (BlobGcVerdict::Deleted, deleted),
            (BlobGcVerdict::Released, released),
            (BlobGcVerdict::Referenced, referenced),
            (BlobGcVerdict::RecentlyClaimed, recently_claimed),
            (BlobGcVerdict::Missing, missing),
        ] {
            self.count(Counter::GcVerdicts, count, &[verdict_attribute(verdict)]);
        }
        self.count(Counter::GcObjectFailures, len(object_failures), &[]);
        let staging = |result: StagingResult| [result.attribute()];
        let deleted = staging(StagingResult::Deleted);
        self.count(Counter::GcStaging, *staging_deleted, &deleted);
        let failed = staging(StagingResult::Failed);
        self.count(Counter::GcStaging, len(staging_failures), &failed);
        if outcome.is_ok() {
            *self
                .last_completed
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        }
    }

    /// Whole seconds since the last sweep that ran to the end; `None`
    /// before the first.
    pub fn seconds_since_last_sweep(&self) -> Option<u64> {
        let last = *self
            .last_completed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        last.map(|at| at.elapsed().as_secs())
    }

    fn count(&self, counter: Counter, value: u64, attributes: &[Attribute]) {
        if value > 0 {
            self.recorder.add(counter, value, attributes);
        }
    }
}

fn len<T>(items: &[T]) -> u64 {
    items.len() as u64
}

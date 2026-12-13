//! GC sweeps accumulate into counters; a stopped sweep counts what it did.

use std::sync::Arc;

use liberty_api::telemetry::{AttributeValue, GcTelemetry};
use liberty_assets::{
    BlobError, BlobKey, GcError, GcObjectFailure, GcObjectsError, GcReport, GcStopped,
    GcVerdictCounts, StagingFailure,
};
use liberty_core::Sha256Hex;
use liberty_core::telemetry::{AttributeKey, Counter};
use liberty_testkit::{CapturingRecorder, Instrument};

use super::recorded::count;

fn sweep(deleted: u64, released: u64, object_failures: usize, staging: u64) -> GcReport {
    GcReport {
        verdicts: GcVerdictCounts {
            deleted,
            released,
            ..GcVerdictCounts::default()
        },
        object_failures: (0..object_failures).map(|_| failure()).collect(),
        staging_deleted: staging,
        staging_failures: vec![staging_failure()],
        ..GcReport::default()
    }
}

fn sha256() -> Sha256Hex {
    "0".repeat(64).parse().unwrap()
}

fn failure() -> GcObjectFailure {
    GcObjectFailure {
        sha256: sha256(),
        cause: GcObjectsError::TimedOut,
    }
}

fn staging_failure() -> StagingFailure {
    let key = BlobKey::blob(&sha256());
    StagingFailure {
        cause: BlobError::NotFound(key.clone()),
        key,
    }
}

/// The sum of counter `counter` over the recordings carrying `key` = `label`
/// (all of them when `label` is `None`).
fn total(
    recorder: &CapturingRecorder,
    counter: Counter,
    filter: Option<(AttributeKey, &'static str)>,
) -> u64 {
    recorder
        .of(Instrument::Counter(counter))
        .iter()
        .filter(|recording| {
            filter.is_none_or(|(key, label)| {
                recording.get(key) == Some(AttributeValue::Static(label))
            })
        })
        .map(|recording| count(recording.value))
        .sum()
}

#[test]
fn gc_counters_accumulate_across_sweeps() {
    let recorder = Arc::new(CapturingRecorder::default());
    let gc = GcTelemetry::new(recorder.clone());
    assert_eq!(gc.seconds_since_last_sweep(), None, "no sweep yet");

    gc.observe(&Ok(sweep(3, 1, 2, 4)));
    gc.observe(&Ok(sweep(2, 0, 1, 1)));

    let verdict = |label| Some((AttributeKey::LibertyGcVerdict, label));
    assert_eq!(total(&recorder, Counter::GcVerdicts, verdict("deleted")), 5);
    assert_eq!(
        total(&recorder, Counter::GcVerdicts, verdict("released")),
        1
    );
    assert_eq!(total(&recorder, Counter::GcObjectFailures, None), 3);
    let staging = |label| Some((AttributeKey::LibertyGcStagingResult, label));
    assert_eq!(total(&recorder, Counter::GcStaging, staging("deleted")), 5);
    assert_eq!(total(&recorder, Counter::GcStaging, staging("failed")), 2);
    let result = |label| Some((AttributeKey::LibertyGcResult, label));
    assert_eq!(total(&recorder, Counter::GcSweeps, result("completed")), 2);
    assert_eq!(total(&recorder, Counter::GcSweeps, result("stopped")), 0);
    assert!(gc.seconds_since_last_sweep().is_some());
}

#[test]
fn stopped_sweep_counts_its_partial_report() {
    let recorder = Arc::new(CapturingRecorder::default());
    let gc = GcTelemetry::new(recorder.clone());
    let stopped = GcError {
        partial: Box::new(sweep(4, 0, 1, 2)),
        cause: GcStopped::BlobStoreUnavailable { consecutive: 3 },
    };
    gc.observe(&Err(stopped));

    let verdict = Some((AttributeKey::LibertyGcVerdict, "deleted"));
    assert_eq!(total(&recorder, Counter::GcVerdicts, verdict), 4);
    assert_eq!(total(&recorder, Counter::GcObjectFailures, None), 1);
    let result = |label| Some((AttributeKey::LibertyGcResult, label));
    assert_eq!(total(&recorder, Counter::GcSweeps, result("stopped")), 1);
    assert_eq!(total(&recorder, Counter::GcSweeps, result("completed")), 0);
    assert_eq!(
        gc.seconds_since_last_sweep(),
        None,
        "only a completed sweep marks the last sweep"
    );
}

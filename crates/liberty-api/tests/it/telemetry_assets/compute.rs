//! A shed transform is reported once, on the compute gate.

use std::num::NonZeroUsize;
use std::sync::Arc;

use liberty_api::GateKind;
use liberty_api::telemetry::{AttributeValue, ShedReporter, compute_snapshot};
use liberty_assets::ComputePool;
use liberty_core::Limits;
use liberty_core::telemetry::{AttributeKey, Counter};
use liberty_testkit::{CapturingRecorder, Instrument, saturate_compute};

use super::recorded::count;

#[tokio::test]
async fn compute_shed_reported_once() {
    let compute = ComputePool::new(&Limits::DEFAULT, NonZeroUsize::MIN).unwrap();
    let permits = saturate_compute(&compute).await.unwrap();
    let gate = compute_snapshot(&compute);
    assert_eq!(gate.gate, GateKind::Compute);
    assert_eq!(gate.in_use, compute.admitted());
    assert_eq!(gate.in_use, gate.capacity, "every slot is taken");

    let recorder = Arc::new(CapturingRecorder::default());
    let reporter = ShedReporter::new(recorder.clone());
    let refused = || -> u64 {
        recorder
            .of(Instrument::Counter(Counter::AdmissionRefused))
            .iter()
            .map(|recording| {
                let gate = recording.get(AttributeKey::LibertyGate);
                assert_eq!(gate, Some(AttributeValue::Static("compute")));
                count(recording.value)
            })
            .sum()
    };
    reporter.report(compute.shed());
    reporter.report(compute.shed());
    assert_eq!(refused(), compute.shed(), "each shed job is reported once");

    let shed_before = compute.shed();
    assert!(compute.run(0, || ()).await.is_err());
    reporter.report(compute.shed());
    assert_eq!(compute.shed() - shed_before, 1);
    assert_eq!(refused(), compute.shed(), "a later shed adds only itself");
    drop(permits);
    assert_eq!(compute.admitted(), 0);
}

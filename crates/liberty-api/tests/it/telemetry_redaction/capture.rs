//! The canary and what is sought for it: every `liberty*` span and event
//! at TRACE, everyone else's at INFO, and every metric recording, captured
//! process-wide so the blocking and compute pools' threads are seen too
//! (nextest runs each test in its own process).

use std::sync::Arc;

use liberty_testkit::{CapturingRecorder, TraceCapture, canary};
use tracing::Level;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt as _;

/// What the canary's run recorded.
pub(super) struct Captured {
    pub(super) traces: TraceCapture,
    pub(super) recorder: Arc<CapturingRecorder>,
}

impl Captured {
    /// Installs the process-wide capture.
    pub(super) fn install() -> Self {
        let traces = TraceCapture::default();
        let filter = Targets::new()
            .with_default(Level::INFO)
            .with_target("liberty", Level::TRACE);
        let subscriber = tracing_subscriber::registry().with(traces.clone().with_filter(filter));
        tracing::subscriber::set_global_default(subscriber)
            .expect("the canary installs the only process-wide subscriber (run it under nextest)");
        Self {
            traces,
            recorder: Arc::new(CapturingRecorder::default()),
        }
    }

    /// Fails when nothing was captured (a vacuous pass), or when any form
    /// of the canary appears: as sent, in another case, or hex-encoded (a
    /// byte field's rendering) in either case.
    pub(super) fn assert_no_canary(&self) {
        let spans = self.traces.spans();
        let events = self.traces.events();
        let recordings = self.recorder.recordings();
        assert!(
            spans.iter().any(|span| span.name == "request"),
            "no request span captured"
        );
        assert!(!events.is_empty(), "no event captured");
        assert!(!recordings.is_empty(), "no metric recorded");
        for span in spans {
            canary::assert_absent("captured span", &format!("{span:?}"));
        }
        for event in events {
            canary::assert_absent("captured event", &format!("{event:?}"));
        }
        for recording in recordings {
            canary::assert_absent("metric recording", &format!("{recording:?}"));
        }
    }
}

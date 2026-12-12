//! Response payload bytes handed to hyper. Preserve the request's tenant
//! labels, including placeholders. Never infer identity from the body.

use std::sync::Arc;

use liberty_core::{TelemetryLimits, telemetry::Counter};
use tokio::time::Instant;

use crate::telemetry::{Attribute, Recorder};

/// Travels with the response to the connection's chunk splitter.
#[derive(Clone, Debug)]
pub(crate) struct ResponseUsage {
    recorder: Arc<dyn Recorder>,
    attributes: [Attribute; 2],
    pending: u64,
    last: Instant,
}

impl ResponseUsage {
    pub(super) fn new(recorder: Arc<dyn Recorder>, attributes: [Attribute; 2]) -> Self {
        Self {
            recorder,
            attributes,
            pending: 0,
            last: Instant::now(),
        }
    }

    pub(crate) fn hand(&mut self, bytes: u64) {
        self.pending += bytes;
        // Bound both the lag on long-lived streams and the work per chunk.
        if self.pending >= 1 << 20 || self.last.elapsed() >= TelemetryLimits::DEFAULT.export_delay {
            self.flush();
            self.last = Instant::now();
        }
    }

    fn flush(&mut self) {
        let bytes = std::mem::take(&mut self.pending);
        if bytes != 0 {
            self.recorder
                .add(Counter::TenantResponseBytes, bytes, &self.attributes);
        }
    }
}

impl Drop for ResponseUsage {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::TenantAttribution;
    use liberty_core::telemetry::Histogram;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct Payloads(Mutex<Vec<(u64, Vec<Attribute>)>>);

    impl Recorder for Payloads {
        fn add(&self, counter: Counter, value: u64, attributes: &[Attribute]) {
            assert_eq!(counter, Counter::TenantResponseBytes);
            self.0.lock().unwrap().push((value, attributes.to_vec()));
        }
        fn record(&self, _: Histogram, _: f64, _: &[Attribute]) {
            unreachable!();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn flushes_a_live_stream_and_counts_only_handed_bytes_on_drop() {
        let recorder = Arc::new(Payloads::default());
        let attrs = TenantAttribution::Admitted {
            project: "p",
            dataset: None,
        }
        .attributes();
        let mut usage = ResponseUsage::new(recorder.clone(), attrs);
        usage.hand(16);
        tokio::time::advance(TelemetryLimits::DEFAULT.export_delay).await;
        usage.hand(7);
        assert_eq!(recorder.0.lock().unwrap().len(), 1);
        usage.hand(3);
        drop(usage);
        assert_eq!(
            *recorder.0.lock().unwrap(),
            [(23, attrs.to_vec()), (3, attrs.to_vec())]
        );
    }
}

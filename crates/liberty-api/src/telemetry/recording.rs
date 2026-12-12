//! [`Telemetry`]: the recorder, the tenant table, the trace-context
//! propagation and the request-span level every request shares.

use std::sync::Arc;

use liberty_core::telemetry::Counter;
use liberty_core::{DatasetName, ProjectId, TelemetryLimits};

use super::port::NoRecorder;
use super::propagation::NoPropagation;
use super::tenant::TenantTable;
use super::{ActiveRequests, Completion, Propagation, Recorder, TenantAttribution};

/// The API's telemetry: the recorder, the tenant table and the
/// propagation, shared by every request (an [`AppState`](crate::AppState)
/// field).
#[derive(Debug)]
pub struct Telemetry {
    recorder: Arc<dyn Recorder>,
    propagation: Arc<dyn Propagation>,
    request_spans: RequestSpans,
    /// The requests in progress (`http.server.active_requests`).
    active: Arc<ActiveRequests>,
    /// `None` when telemetry is off: nothing is recorded, so no pair is
    /// admitted and requests take no lock.
    tenants: Option<TenantTable>,
}

impl Telemetry {
    /// Telemetry recording into `recorder`, naming at most
    /// `limits.max_tenants` tenant pairs.
    pub fn new(recorder: Arc<dyn Recorder>, limits: TelemetryLimits) -> Self {
        Self {
            recorder,
            propagation: Arc::new(NoPropagation),
            request_spans: RequestSpans::Debug,
            active: Arc::default(),
            tenants: Some(TenantTable::new(limits.max_tenants)),
        }
    }

    /// No telemetry: every recording is dropped and no trace is continued.
    pub fn disabled() -> Self {
        Self {
            recorder: Arc::new(NoRecorder),
            propagation: Arc::new(NoPropagation),
            request_spans: RequestSpans::Debug,
            active: Arc::default(),
            tenants: None,
        }
    }

    /// This telemetry with requests traced (a server that exports
    /// traces): request spans at `info`, continuing and passing on traces
    /// through `propagation`. Without it, request spans are at `debug`, so
    /// the default filter creates none and a request pays nothing for them.
    #[must_use]
    pub fn with_traces(self, propagation: Arc<dyn Propagation>) -> Self {
        Self {
            propagation,
            request_spans: RequestSpans::Info,
            ..self
        }
    }

    /// Where recordings go.
    pub fn recorder(&self) -> &dyn Recorder {
        self.recorder.as_ref()
    }

    /// Where recordings go, shared: for a stream that outlives the
    /// request (a listener's events).
    pub(crate) fn shared_recorder(&self) -> Arc<dyn Recorder> {
        Arc::clone(&self.recorder)
    }

    /// The requests in progress, which the server observes as
    /// `http.server.active_requests`.
    pub fn active_requests(&self) -> &Arc<ActiveRequests> {
        &self.active
    }

    /// How requests continue and pass on traces.
    pub fn propagation(&self) -> &Arc<dyn Propagation> {
        &self.propagation
    }

    /// Whether recordings go anywhere: when not, the router adds no
    /// recording middleware at all.
    pub(crate) const fn records(&self) -> bool {
        self.tenants.is_some()
    }

    /// The attribution of an admitted (`project`, `dataset`) pair, named
    /// as the request sends it (unvalidated: only valid names are ever
    /// admitted); `None` when the pair is not admitted or telemetry is
    /// off. Lock-free, no allocation, `O(1)` expected.
    pub(crate) fn admitted(
        &self,
        project: &str,
        dataset: Option<&str>,
    ) -> Option<TenantAttribution> {
        self.tenants.as_ref()?.admitted(project, dataset)
    }

    /// The level request spans are created at.
    pub(crate) const fn request_spans(&self) -> RequestSpans {
        self.request_spans
    }

    /// The tenant a request on `project` (and `dataset`, when its endpoint
    /// names one) is recorded under, given how it completed: a success
    /// admits the pair while there is room, and a success past the cap is
    /// counted on `liberty.tenant.overflow`. `O(1)` expected; see
    /// `table` for what it locks.
    pub fn tenant(
        &self,
        project: &ProjectId,
        dataset: Option<&DatasetName>,
        completion: Completion,
    ) -> TenantAttribution {
        let Some(tenants) = &self.tenants else {
            return TenantAttribution::Unresolved;
        };
        let attribution = tenants.attribute(project, dataset, completion);
        if attribution == TenantAttribution::Overflow {
            self.recorder.add(Counter::TenantOverflow, 1, &[]);
        }
        attribution
    }
}

/// The level the request span is created at, chosen once when the router
/// is built: two call sites, so a disabled one costs a cached interest
/// check per request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestSpans {
    /// Traces are exported: every request has a span to export.
    Info,
    /// Nothing traced: a span only when a filter asks for `debug`.
    Debug,
}

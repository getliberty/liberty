//! W3C trace context (`traceparent`, `tracestate`) in and out of HTTP
//! requests: the API's [`Propagation`] port over OpenTelemetry's propagator.

use http::HeaderMap;
use liberty_api::telemetry::Propagation;
use opentelemetry::propagation::TextMapPropagator as _;
use opentelemetry::trace::TraceContextExt as _;
use opentelemetry_http::{HeaderExtractor, HeaderInjector};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use tracing_opentelemetry::{OpenTelemetrySpanExt as _, SetParentError};

/// The W3C header that carries a caller's trace and span.
const TRACEPARENT: &str = "traceparent";

/// W3C trace context in and out of HTTP requests: the server's [`Propagation`].
#[derive(Debug, Default)]
pub struct W3cPropagation(TraceContextPropagator);

impl Propagation for W3cPropagation {
    fn continue_trace(&self, headers: &HeaderMap, span: &tracing::Span) {
        // Most requests carry no trace context: no extraction for them.
        if !headers.contains_key(TRACEPARENT) {
            return;
        }
        let caller = self.0.extract(&HeaderExtractor(headers));
        // No `traceparent`, or one that does not parse: a root span.
        if !caller.span().span_context().is_valid() {
            return;
        }
        match span.set_parent(caller) {
            // Disabled: the request span is filtered out (a log filter
            // below `info`), so there is no span to parent (OBS-D1).
            Ok(()) | Err(SetParentError::SpanDisabled) => {}
            // A wiring bug: the span was entered before, or the layer is
            // missing while this propagation is installed.
            Err(error @ (SetParentError::AlreadyStarted | SetParentError::LayerNotFound)) => {
                tracing::error!(%error, "cannot continue the caller's trace");
            }
        }
    }

    fn inject(&self, span: &tracing::Span, headers: &mut HeaderMap) {
        self.0
            .inject_context(&span.context(), &mut HeaderInjector(headers));
    }
}

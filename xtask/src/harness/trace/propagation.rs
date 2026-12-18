//! The `traceparent` the harness sends with a request. The server's side
//! (continuing it) is `liberty_otel::W3cPropagation`.

use opentelemetry::trace::{SpanId, TraceId};

/// The `traceparent` the harness sends: its own trace and span id, sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Traceparent {
    trace: TraceId,
    span: SpanId,
}

impl Traceparent {
    /// A fresh trace (random, non-zero ids).
    pub(super) fn random() -> Self {
        loop {
            let trace = TraceId::from_bytes(rand::random());
            let span = SpanId::from_bytes(rand::random());
            if trace != TraceId::INVALID && span != SpanId::INVALID {
                return Self { trace, span };
            }
        }
    }

    pub(super) const fn trace(&self) -> TraceId {
        self.trace
    }

    /// The trace id, 32 lowercase hex digits.
    #[cfg(test)]
    pub(crate) fn trace_id(&self) -> String {
        self.trace.to_string()
    }

    /// The span id the server's request span is parented to, 16 hex digits.
    #[cfg(test)]
    pub(crate) fn span_id(&self) -> String {
        self.span.to_string()
    }

    /// The header value: `00-<trace id>-<span id>-01`.
    pub(crate) fn header(&self) -> String {
        format!("00-{}-{}-01", self.trace, self.span)
    }
}

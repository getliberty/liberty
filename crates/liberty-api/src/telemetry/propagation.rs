//! [`Propagation`]: the trace-context port. A request that arrives with a
//! W3C `traceparent` continues the caller's trace, and a request Liberty
//! sends carries its own; `liberty-server` implements both over
//! OpenTelemetry's propagator, so this crate stays free of it. The
//! headers are read, never echoed: a response gains no header.

use std::fmt;

use http::HeaderMap;

/// Reads and writes the trace context of HTTP requests. Implementations
/// must not fail the request: a missing or malformed `traceparent` starts
/// a new trace.
pub trait Propagation: Send + Sync + fmt::Debug {
    /// Makes `span`, a request span not yet entered, continue the trace
    /// that `headers` (`traceparent`, `tracestate`) name.
    fn continue_trace(&self, headers: &HeaderMap, span: &tracing::Span);

    /// Writes `span`'s trace context into `headers` of a request Liberty
    /// sends (webhook delivery), so the receiver joins the trace.
    fn inject(&self, span: &tracing::Span, headers: &mut HeaderMap);
}

/// The propagation of a server that exports no traces: requests start no
/// trace and carry none.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NoPropagation;

impl Propagation for NoPropagation {
    fn continue_trace(&self, _: &HeaderMap, _: &tracing::Span) {}

    fn inject(&self, _: &tracing::Span, _: &mut HeaderMap) {}
}

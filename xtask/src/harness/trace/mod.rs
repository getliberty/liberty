//! The trace of a failing case: the in-process server's spans, captured
//! in memory, kept only for the requests the harness sent and only when
//! their case fails.
//!
//! The harness sends each replayed request with a `traceparent` it made
//! ([`Traceparent`], registered with [`Capture::begin`]); the server's
//! request span continues it (`liberty_otel::W3cPropagation`); the tuned layer
//! (`liberty_otel::span_layer`, `OpenTelemetry` spans from Liberty's own
//! `tracing` spans, [`Capture::layer`]) feeds a `SimpleSpanProcessor` into an exporter that keeps spans
//! of registered traces. [`Capture::finish`] then drops a passing case's
//! spans and turns a failing case's into a [`CaseTrace`]: the summary for
//! the failure line and the OTLP JSON that `write_reports` writes. Nothing
//! here changes a verdict: the server reads `traceparent` and never echoes
//! it, and the capture only reads finished spans. The layer and the
//! propagation are `liberty-otel`'s, the server's own (decision
//! `obs-a-harness-trace-capture`). Only the harness's own sampled traceparents
//! are recorded.
//!
//! - `capture`: the exporter, the layer and the global install.
//! - `otlp`: spans as an OTLP JSON `ExportTraceServiceRequest`, and the summary.
//! - `propagation`: the `traceparent` the harness sends.

mod capture;
mod otlp;
mod propagation;
#[cfg(test)]
mod tests;

pub(crate) use capture::{Capture, install};
pub(crate) use propagation::Traceparent;

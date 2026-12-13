//! The OpenTelemetry adapters for the API's ports: the tuned span layer
//! and W3C trace propagation, shared by `liberty-server` (which exports)
//! and xtask's harness (which captures a failing case's trace).
//!
//! # Architecture
//! Only this crate, `liberty-server` and `xtask` depend on OpenTelemetry;
//! library crates and `liberty-api` record through `tracing` and the
//! API's ports (OBS-D1). The tuning lives here once, so the server and the
//! harness cannot drift: what a span exports is what Liberty's own call
//! site wrote.
//!
//! - [`span_layer`]: the tuned `tracing-opentelemetry` layer over a tracer provider.
//! - [`W3cPropagation`]: the API's `Propagation` port over W3C `traceparent`/`tracestate`.
//! - [`is_ours`]: whether a call site is Liberty's own (the one test of what may be exported).
//!
//! ## Invariants
//! - The layer carries a span's fields and nothing else: no source
//!   location, thread or target attributes, no busy/idle timers, no event
//!   copied into a span event, no `exception.*` from error fields.
//! - Headers are read, never echoed (the API's `Propagation` contract).
//!
//! ## API boundary
//! Public: [`span_layer`], [`W3cPropagation`], [`is_ours`].
//!
//! ## Testing
//! Narrowest loop: `cargo nextest run -p liberty-otel -E 'test(<name>)'`.

mod layer;
mod propagation;

pub use layer::{is_ours, span_layer};
pub use propagation::W3cPropagation;

//! Telemetry: the process's logging and the OTLP export, the crate's only
//! module that knows OpenTelemetry. It installs the one `tracing`
//! subscriber, builds the OTLP/HTTP pipeline the `--otlp-*` flags describe
//! (spans, metrics, log records), implements the API's recording port over
//! it, wires in `liberty-otel`'s tuned span layer and W3C propagation, and
//! shuts the pipeline down explicitly when `serve`, `console` or `import` stops (plan
//! `2026-12-04-observability`).
//!
//! # Modules
//!
//! - `pipeline`: `serve`, `start`, the providers and the layers that feed them.
//! - `shutdown`: `Pipeline::shutdown`, every provider at once under one
//!   deadline, with its report.
//! - `traces`: the tracer provider and the sampler; the span layer and
//!   W3C propagation it hands on are `liberty-otel`'s.
//! - `logs`: [`Logging`] (the subscriber, `--log-format`, `RUST_LOG`), the
//!   logger provider, the log bridge, trace-id formatting (`log_line`),
//!   non-blocking stdout (`stdout`) and warn rate-limiting (`warn_limit`).
//! - `observe`: observable metric callbacks for admission gates, the DB pool
//!   and sequencer health; its `assets` the transform cache and GC, its
//!   `runtime` active requests, async runtime tasks and the process's
//!   resident memory.
//! - `observed`: `Pipeline::observe*`, the observable instruments (up-down
//!   counters, counters, gauges) built from catalog rows.
//! - `recorder`: `OtelRecorder`, the recording port over a `Meter`.
//! - `http_client`: `UreqClient`, the exporters' HTTP client.

mod http_client;
mod logs;
mod observe;
mod observed;
mod pipeline;
mod recorder;
mod shutdown;
#[cfg(test)]
mod tests;
mod traces;

pub(crate) use logs::{DEFAULT_FILTER, LogFormat, LogGuard, Logging};
pub(crate) use observe::{
    POOL_USED_STATE, attach_pool_observer, register as register_observables, register_process,
};
pub(crate) use pipeline::{Pipeline, serve, start};

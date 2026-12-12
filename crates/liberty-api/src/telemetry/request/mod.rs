//! Request telemetry (plan 2026-12-04-observability §2, §3): the
//! instruments every request records through the [`Recorder`](super::Recorder)
//! port, as two middlewares the router adds only when telemetry records
//! (`middleware::trace`), so a server without telemetry pays nothing.
//!
//! - `record_http`, outermost: `http.server.request.duration` and the
//!   request and response body sizes (when known) by method, route
//!   template, status and, for a server error, `error.type`, and
//!   `http.server.active_requests` by method and scheme; every request,
//!   routed or not, whichever layer answered it.
//! - `record_tenant`, inside host resolution and CORS and around the
//!   admission bounds (so a shed 503 and a 504 count, a CORS preflight
//!   does not): `liberty.tenant.requests` by endpoint family and outcome,
//!   and `liberty.tenant.request.duration`, for a routed request that
//!   names a project (its `{project}` segment, else its project host).
//!
//! The tenant pair is named only once admitted (`Telemetry::tenant`). An
//! admitted pair is found lock-free from the request's own text, without
//! allocating; a pair not yet admitted is parsed into typed names, and
//! admitted only when its response is a 2xx that carries the handler's
//! proof (`TenantProven`).
//!
//! # Modules
//!
//! - `outcome`: `Outcome`, how a request ended, from its status.
//! - `route`: `RouteFacts`, what a matched route names.
//! - `proof`: `TenantProof`, the handler's proof that its tenant exists.
//! - `usage`: response byte accounting.
//! - `record`: the two middlewares.
//! - `active`: [`ActiveRequests`], the requests `record_http` holds open.

mod active;
mod outcome;
mod proof;
mod record;
mod route;
#[cfg(test)]
mod tests;
mod usage;

pub use active::ActiveRequests;
pub(crate) use outcome::Outcome;
pub(crate) use proof::{TenantProof, TenantProven, proven_by_commit};
pub(crate) use record::{HttpRecording, method_name, record_http, record_tenant};

pub use record::server_error_outcomes;
pub(crate) use usage::ResponseUsage;

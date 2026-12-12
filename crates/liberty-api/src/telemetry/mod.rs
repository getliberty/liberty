//! Telemetry of the API: what a request records, under which tenant, and
//! which trace it continues. Instruments and attribute keys come from the catalog
//! (`liberty_core::telemetry`); recordings leave through the [`Recorder`]
//! port, which `liberty-server` implements over OpenTelemetry.
//!
//! # Modules
//!
//! - `assets`: transform cache points (`cache_points`), the compute pool as an
//!   admission gate (`compute_snapshot`, `ShedReporter`) and GC sweep counting
//!   (`GcTelemetry`).
//! - `caches`: [`NodeCaches`], the per-node caches' `liberty.cache.*`.
//! - `admission`: refusal recording (`RefusedBy`, `gate_attribute`, at accept
//!   too) and the `PoolObserver` adapter (`pool_observer`) over [`Recorder`].
//! - `delivery`: [`record_delivery_lag`], commit to listener event or webhook.
//! - `port`: [`Recorder`], [`Attribute`] and the no-op recorder.
//! - `propagation`: [`Propagation`], the trace-context port (W3C
//!   `traceparent` in and out).
//! - `query`: query step/scan recording (`RecordedSteps`, `record_evaluation`,
//!   `record_tenant_steps`, `aggregate_coverage`) and `db.client.operation.duration`
//!   statement recording (`record_statement`).
//! - `recording`: [`Telemetry`], the recorder, tenant table,
//!   propagation and request-span level a server shares across requests.
//! - `request_id`: the rule for the request id a span or log line carries
//!   (at most 128 visible ASCII characters, else `[invalid]`).
//! - `tenant`: the tenant rule: [`Completion`], [`TenantAttribution`] and the
//!   bounded `TenantTable` of admitted pairs.
//! - `request`: the request instruments (`http.server.request.duration`,
//!   `liberty.tenant.*`) as two middlewares, with how a request ended
//!   (`Outcome`), what a matched route names (`RouteFacts`) and the proof
//!   a handler gives that its tenant exists (`TenantProof`), and
//!   [`ActiveRequests`] (`http.server.active_requests`).
//! - `write`: `timed_commit`, any commit on `liberty.commit.duration`.

mod admission;
mod assets;
mod caches;
mod delivery;
mod port;
mod propagation;
pub(crate) mod query;
mod recording;
pub(crate) mod request;
pub(crate) mod request_id;
mod tenant;
mod write;

pub(crate) use admission::{RefusedBy, record_refusal};
pub use admission::{gate_attribute, pool_name_attribute, pool_observer};
pub use assets::{GcTelemetry, ShedReporter, cache_points, compute_snapshot};
pub use caches::NodeCaches;
pub use delivery::record_delivery_lag;
pub use port::{Attribute, AttributeValue, Recorder};
pub use propagation::Propagation;
pub(crate) use query::{RecordedSteps, record_evaluation, record_tenant_steps};
pub(crate) use recording::RequestSpans;
pub use recording::Telemetry;
pub use request::{ActiveRequests, server_error_outcomes};
pub(crate) use request::{Outcome, ResponseUsage, TenantProof, proven_by_commit};
pub use tenant::{Completion, TenantAttribution};
pub(crate) use write::timed_commit;

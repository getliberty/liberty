//! Request telemetry through the recording port: every request records
//! `http.server.request.duration` by method, route template and status;
//! a request on a project records the `liberty.tenant.*` instruments by
//! endpoint family and outcome, naming its (project, dataset) pair only
//! once a 2xx carried its handler's proof that the pair exists and the
//! caller may use it (plan 2026-12-04-observability §3). Human review:
//! tenant cardinality.
//!
//! # Modules
//!
//! - `recorded`: a server recording into a `CapturingRecorder`, and how
//!   to read its tenant pairs.
//! - `duration`: `http.server.request.duration` attributes.
//! - `body_size`: the request and response body sizes, when known.
//! - `tenant`: which requests name a pair (sprays never; the cap).
//! - `outcome`: the outcome of each refusal.
//! - `span`: the request span: allowlisted fields, the request-id rule,
//!   its level with and without trace export.

mod body_size;
mod duration;
mod outcome;
mod recorded;
mod span;
mod tenant;

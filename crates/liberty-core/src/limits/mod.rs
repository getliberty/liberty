//! Operational budgets: how much work, memory and nesting one request may use. The home of every
//! budget whose enforcing crate depends on this one (structure §5/§6); those crates take their part
//! of a [`Limits`] (or read [`Limits::DEFAULT`] where a compile-time constant is needed). The
//! server may override fields from configuration; the defaults here are the facts. Every budget
//! turns hostile input into a typed error (or a stated bounded fallback) and never changes the
//! result of a request within it.
//!
//! Leaf-crate limits live in those crates (`liberty_mendoza::WORK_PER_VALUE`, decision
//! `2026-12-03-shared-homes-cl-5`; nesting `liberty_value::MAX_DEPTH`). Identifier syntax caps
//! live with their types (`id/document_id.rs` 128, `id/dataset.rs` 64, `id/project.rs` 32,
//! `perspective.rs` 200; server limits unverified until reference-oracle cases are recorded).
//!
//! One file per group with its `DEFAULT` (`evaluation/`: GROQ/patch; `auth.rs`: tokens, passwords,
//! sessions, throttling; `database.rs`: read pool, PostgreSQL timeouts; `http/`: what a request and
//! a connection may hold, how fast their data must move; `request.rs`: settings, management;
//! `log/`: write, listen, history, releases; `media/`: images, assets; `import.rs`: archive
//! imports; `outbound/`: telemetry, webhooks); `budgets.rs` composes [`Limits`], `check.rs` checks
//! its cross-field rules once ([`Limits::check`]), `plan/` sizes the memory budgets and the thread
//! pools from the host ([`MemoryPlan`], [`ThreadPlan`]).

mod auth;
mod budgets;
mod check;
mod database;
mod evaluation;
mod graphql;
mod http;
mod import;
mod log;
mod mcp;
mod media;
mod outbound;
mod plan;
mod request;
#[cfg(test)]
mod tests;

pub use auth::AuthLimits;
pub use budgets::{Limits, McpRequestBelowSpec, StagingAgeBelowUploads};
pub use check::{CheckedLimits, LimitViolation, LimitsError};
pub use database::DatabaseLimits;
pub use evaluation::{EvaluationMemory, GroqGrammar, PatchLimits, QueryLimits};
pub use evaluation::{QueryCacheLimits, QueryMemory, ScanLimits};
pub use graphql::GraphqlLimits;
pub use http::{BodyReadDeadline, HttpLimits, MinDataRate, MinResponseRate};
pub use import::ImportLimits;
pub use log::{
    HistoryLimits, KeyColumnBounds, ListenLimits, PresenceLimits, PresenceLimitsError,
    ReleaseLimits, SessionLimits, WriteLimits,
};
pub use mcp::McpLimits;
pub use media::{
    AssetLimits, BlobTransportLimits, GcBatch, GcGrace, GcGraceError, ImageLimits, Parallelism,
    StagingAgeTooShort, StagingMaxAge, UploadMemoryBelowImageCap,
};
pub use outbound::{TelemetryLimits, WebhookLimits};
pub use plan::{
    AssetDemand, AssetMemory, MemoryOverrides, MemoryPlan, PlanFit, ThreadOverrides, ThreadPlan,
};
pub use request::{ManagementLimits, RequestLimits, SettingsLimits};

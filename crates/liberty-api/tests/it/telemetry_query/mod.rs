//! Query and database telemetry integration tests (OBS-5):
//!
//! - `capture`: the recorded server over a seeded store.
//! - `spans`: `evaluate_span_carries_steps_and_coverage`, `query_spans_are_bounded`.
//! - `metrics`: `pushdown_fallback_is_counted`, `tenant_steps_accumulate`.
//! - `caches`: the request path's caches (`liberty.cache.*`).
//! - `db`: `db_span_follows_postgres_semconv_without_sql_text`.

mod caches;
pub(crate) mod capture;
mod db;
mod metrics;
mod spans;

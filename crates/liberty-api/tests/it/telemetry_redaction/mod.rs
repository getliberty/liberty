//! The redaction canary (security; plan `2026-12-04-observability` §5): one
//! canary string travels every way a client can send content or secrets
//! through the real router over a real store, and reaches no span, log
//! event or metric recording. (The `--otlp-headers` value is
//! `liberty-server`'s, proved with the same marker in
//! `telemetry::tests::redaction`; the pushdown fallbacks are the store's,
//! `query::plans::redaction`.)
//!
//! # Modules
//!
//! - `capture`: the process-wide capture and the check of
//!   every form of the canary in it.
//! - `requests`: the server and the requests that carry the canary:
//!   `telemetry_never_carries_content_or_secrets`.

mod capture;
mod requests;

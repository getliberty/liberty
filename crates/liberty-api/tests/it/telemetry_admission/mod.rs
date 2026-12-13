//! Admission refusal and DB pool telemetry integration tests (OBS-4).
//!
//! # Modules
//!
//! - `refusals`: `Counter::AdmissionRefused` across `requests`, `listeners`,
//!   `query_slot` and `db_pool`, and byte-identical 503/504 responses.
//! - `pool`: `Store::pool_stats` (`used`, `idle`, `max`, `pending`) and
//!   `DbConnectionWaitTime` / `DbConnectionTimeouts` recording.
//! - `timeout`: post-acquire 504 timeouts are never misattributed to a gate.

mod pool;
mod refusals;
mod timeout;

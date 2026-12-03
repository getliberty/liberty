//! Budgets of what the server sends out on its own, outside any request:
//! the telemetry export and webhook delivery.
//!
//! - `telemetry`: [`TelemetryLimits`] (tenants named, export cadence and batches).
//! - `webhook`: [`WebhookLimits`] (delivery requests, retries, queue and log bounds).

mod telemetry;
mod webhook;

pub use telemetry::TelemetryLimits;
pub use webhook::WebhookLimits;

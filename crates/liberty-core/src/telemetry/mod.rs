//! The telemetry catalog: every instrument Liberty records (name, kind,
//! unit, description, attributes, buckets) and the closed allowlist of
//! attribute keys telemetry may carry. The one home of these facts
//! (structure §6): instrument creation in `liberty-server`, the recording
//! port in `liberty-api`, generated dashboards and the reference doc, and
//! the redaction checks all derive from it.
//!
//! Names follow the OpenTelemetry semantic conventions where one exists
//! (`http.server.request.duration`, `db.client.*`); our own live under
//! `liberty.`. Pure data: no OpenTelemetry dependency.
//!
//! # Modules
//!
//! - `cache`: [`CacheStats`], the counter type each per-node cache keeps
//!   for `liberty.cache.*`, and (feature `quick-cache`) its
//!   `quick_cache` lifecycle `CountEvictions`.
//! - `attribute`: [`AttributeKey`], the allowlist, and the tenant
//!   placeholder values.
//! - `instrument`: [`Counter`], [`Histogram`], [`ObservableUpDownCounter`],
//!   [`ObservableCounter`], [`ObservableGauge`] and their
//!   [`InstrumentSpec`]s.
//! - `unit`: [`Unit`], UCUM units as the semantic conventions write them.

mod attribute;
mod cache;
mod instrument;
#[cfg(test)]
mod tests;
mod unit;

pub use attribute::{
    AttributeKey, AttributeValues, FieldSite, SPAN_CONTROL_FIELDS, TenantPlaceholder,
    UnlistedAttribute,
};
#[cfg(feature = "quick-cache")]
pub use cache::CountEvictions;
pub use cache::{CacheStats, CacheTally};
pub use instrument::{
    Counter, Histogram, InstrumentKind, InstrumentSpec, MAX_ATTRIBUTES, ObservableCounter,
    ObservableGauge, ObservableUpDownCounter, Origin, instruments,
};
pub use unit::Unit;

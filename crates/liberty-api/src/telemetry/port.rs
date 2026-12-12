//! [`Recorder`]: the recording port. The API records catalog instruments
//! through it with allowlisted attributes; `liberty-server` implements it
//! over OpenTelemetry, so this crate never depends on OpenTelemetry and an
//! OpenTelemetry upgrade touches one crate.

use std::fmt;

use http::StatusCode;
use liberty_core::telemetry::{
    AttributeKey, AttributeValues, Counter, Histogram, TenantPlaceholder,
};

/// Where the API's metric recordings go. Implementations must not block
/// and must not fail the request: recording is fire-and-forget, and an
/// export failure is the exporter's to report.
pub trait Recorder: Send + Sync + fmt::Debug {
    /// Adds `value` to `counter`.
    fn add(&self, counter: Counter, value: u64, attributes: &[Attribute]);

    /// Records `value` (in the instrument's unit) into `histogram`.
    fn record(&self, histogram: Histogram, value: f64, attributes: &[Attribute]);
}

/// One attribute of a recording: an allowlisted key and its value. Build
/// it with a typed constructor ([`Attribute::status_code`],
/// [`Attribute::route`], [`TenantAttribution::attributes`](super::TenantAttribution::attributes)),
/// so the value always fits the key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attribute {
    /// The key, from the allowlist.
    pub key: AttributeKey,
    /// The value.
    pub value: AttributeValue,
}

impl Attribute {
    /// `http.response.status_code`.
    pub fn status_code(status: StatusCode) -> Self {
        Self {
            key: AttributeKey::HttpResponseStatusCode,
            value: AttributeValue::Integer(i64::from(status.as_u16())),
        }
    }

    /// `http.route`: the matched route template
    /// (`/{version}/data/query/{dataset}`), never a request path.
    pub fn route(template: &'static str) -> Self {
        Self {
            key: AttributeKey::HttpRoute,
            value: AttributeValue::Static(template),
        }
    }
}

/// The value of an [`Attribute`]: bounded by construction, never free
/// client text. `Copy`: every variant borrows `'static` data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AttributeValue {
    /// A name from a closed enum, a configured name or a route template.
    Static(&'static str),
    /// An admitted tenant's project id or dataset name, interned.
    Tenant(&'static str),
    /// A tenant key's value when no admitted pair names it.
    Placeholder(TenantPlaceholder),
    /// A number (a status code).
    Integer(i64),
}

impl AttributeValue {
    /// Whether this value may be held by a key whose values are `values`
    /// (`AttributeKey::values`). No value fits a per-request key: those
    /// never label an instrument.
    pub fn fits(self, values: AttributeValues) -> bool {
        use AttributeValues::{Closed, Configured, Integer, RouteTemplate, Tenant};
        match self {
            Self::Static(_) => matches!(values, Closed | Configured | RouteTemplate),
            Self::Tenant(_) | Self::Placeholder(_) => values == Tenant,
            Self::Integer(_) => values == Integer,
        }
    }
}

/// The recorder of a server without telemetry: drops every recording.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NoRecorder;

impl Recorder for NoRecorder {
    fn add(&self, _: Counter, _: u64, _: &[Attribute]) {}

    fn record(&self, _: Histogram, _: f64, _: &[Attribute]) {}
}

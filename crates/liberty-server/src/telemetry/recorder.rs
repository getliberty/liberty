//! [`OtelRecorder`]: the API's recording port over the OpenTelemetry
//! Metrics API. Every catalog instrument is built once, from its catalog
//! row, on the `Meter` passed in (compile once, record many); a recording
//! indexes its instrument by enum position and converts the attributes
//! into an inline buffer, so it allocates nothing.

use liberty_api::telemetry::{Attribute, AttributeValue, Recorder};
use liberty_core::telemetry::{AttributeKey, Counter, Histogram, MAX_ATTRIBUTES};
use opentelemetry::metrics::Meter;
use opentelemetry::{KeyValue, metrics};
use smallvec::SmallVec;

/// The catalog's counters and histograms on one `Meter`, indexed by their
/// enum position (`Counter::ALL` and `Histogram::ALL` list them in
/// declaration order, so `counter as usize` is the position).
#[derive(Debug)]
pub(crate) struct OtelRecorder {
    counters: Vec<metrics::Counter<u64>>,
    histograms: Vec<metrics::Histogram<f64>>,
}

impl OtelRecorder {
    /// Builds every counter and histogram of the catalog on `meter`.
    pub(crate) fn new(meter: &Meter) -> Self {
        let counters = Counter::ALL
            .iter()
            .map(|counter| {
                let spec = counter.spec();
                meter
                    .u64_counter(spec.name)
                    .with_unit(spec.unit.as_str())
                    .with_description(spec.description)
                    .build()
            })
            .collect();
        let histograms = Histogram::ALL
            .iter()
            .map(|histogram| {
                let spec = histogram.spec();
                meter
                    .f64_histogram(spec.name)
                    .with_unit(spec.unit.as_str())
                    .with_description(spec.description)
                    .with_boundaries(spec.buckets.to_vec())
                    .build()
            })
            .collect();
        Self {
            counters,
            histograms,
        }
    }
}

impl Recorder for OtelRecorder {
    fn add(&self, counter: Counter, value: u64, attributes: &[Attribute]) {
        debug_assert!(well_formed(counter.spec().attributes, attributes));
        self.counters[counter as usize].add(value, &key_values(attributes));
    }

    fn record(&self, histogram: Histogram, value: f64, attributes: &[Attribute]) {
        debug_assert!(well_formed(histogram.spec().attributes, attributes));
        self.histograms[histogram as usize].record(value, &key_values(attributes));
    }
}

/// Whether every attribute is one its instrument's catalog row declares,
/// with a value its key may hold (a debug check: the typed constructors
/// make both true by construction).
pub(super) fn well_formed(keys: &[AttributeKey], attributes: &[Attribute]) -> bool {
    attributes.iter().all(|attribute| {
        keys.contains(&attribute.key) && attribute.value.fits(attribute.key.values())
    })
}

/// The attributes as OpenTelemetry key-values: every key and value is
/// `'static`, so none is copied.
pub(super) fn key_values(attributes: &[Attribute]) -> SmallVec<[KeyValue; MAX_ATTRIBUTES]> {
    attributes
        .iter()
        .map(|attribute| {
            let key = attribute.key.as_str();
            match attribute.value {
                AttributeValue::Static(value) | AttributeValue::Tenant(value) => {
                    KeyValue::new(key, value)
                }
                AttributeValue::Placeholder(placeholder) => {
                    KeyValue::new(key, placeholder.as_str())
                }
                AttributeValue::Integer(value) => KeyValue::new(key, value),
            }
        })
        .collect()
}

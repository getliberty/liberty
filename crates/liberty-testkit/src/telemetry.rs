//! In-memory telemetry capture, so a test can check what a request
//! recorded: [`CapturingRecorder`] keeps every call of the recording port
//! (`liberty_api::telemetry::Recorder`), and [`TraceCapture`], a
//! `tracing` layer, keeps every span (with its later `record`s) and event
//! with all their fields.
//!
//! - `canary`: privacy markers and requests shared by capture and export tests.
//! - `compute`: controlled admission pressure without blocking threads.

pub mod canary;
mod compute;

pub use compute::saturate_compute;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use liberty_api::telemetry::{Attribute, AttributeValue, Recorder};
use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

/// Which instrument a [`Recording`] went to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instrument {
    /// A counter (`Recorder::add`).
    Counter(Counter),
    /// A histogram (`Recorder::record`).
    Histogram(Histogram),
}

/// One call of the recording port.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    /// The instrument.
    pub instrument: Instrument,
    /// The value added or recorded (a counter's as `f64`).
    pub value: f64,
    /// The attributes, in the order given.
    pub attributes: Vec<Attribute>,
}

impl Recording {
    /// The value of `key`, when the recording carries it.
    pub fn get(&self, key: AttributeKey) -> Option<AttributeValue> {
        self.attributes
            .iter()
            .find(|attribute| attribute.key == key)
            .map(|attribute| attribute.value)
    }
}

/// Keeps every recording, in order.
#[derive(Debug, Default)]
pub struct CapturingRecorder(Mutex<Vec<Recording>>);

impl CapturingRecorder {
    /// Every recording so far.
    pub fn recordings(&self) -> Vec<Recording> {
        self.lock().clone()
    }

    /// The recordings of `instrument` so far.
    pub fn of(&self, instrument: Instrument) -> Vec<Recording> {
        self.lock()
            .iter()
            .filter(|recording| recording.instrument == instrument)
            .cloned()
            .collect()
    }

    /// Forgets every recording so far.
    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Recording>> {
        // A test that panicked while recording already failed; the list
        // stays readable for the next assertion.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, instrument: Instrument, value: f64, attributes: &[Attribute]) {
        self.lock().push(Recording {
            instrument,
            value,
            attributes: attributes.to_vec(),
        });
    }
}

impl Recorder for CapturingRecorder {
    fn add(&self, counter: Counter, value: u64, attributes: &[Attribute]) {
        #[expect(clippy::cast_precision_loss, reason = "test counts are far below 2^53")]
        let value = value as f64;
        self.push(Instrument::Counter(counter), value, attributes);
    }

    fn record(&self, histogram: Histogram, value: f64, attributes: &[Attribute]) {
        self.push(Instrument::Histogram(histogram), value, attributes);
    }
}

/// One span as created, with every field recorded on it since.
#[derive(Debug, Clone)]
pub struct CapturedSpan {
    /// The span's id (unique among the spans alive at once).
    pub id: u64,
    /// Its parent's id: explicit, else the span current when it was made.
    pub parent_id: Option<u64>,
    /// Its name.
    pub name: &'static str,
    /// Its target (the module path of the call site).
    pub target: &'static str,
    /// Its level.
    pub level: Level,
    /// Its recorded fields, by name, values as `tracing` renders them.
    pub fields: BTreeMap<String, String>,
}

/// One event, with every field (the message is the field `message`).
#[derive(Debug, Clone)]
pub struct CapturedEvent {
    /// Its target (the module path of the call site).
    pub target: &'static str,
    /// Its level.
    pub level: Level,
    /// Its fields, by name, values as `tracing` renders them.
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct Captured {
    spans: Vec<CapturedSpan>,
    events: Vec<CapturedEvent>,
}

/// A `tracing` layer that keeps every span and event it is shown; filter
/// it (`Layer::with_filter`) to choose which. Clones share one capture.
#[derive(Debug, Clone, Default)]
pub struct TraceCapture(Arc<Mutex<Captured>>);

impl TraceCapture {
    /// Every span so far, in creation order.
    pub fn spans(&self) -> Vec<CapturedSpan> {
        self.lock().spans.clone()
    }

    /// Every event so far, in order.
    pub fn events(&self) -> Vec<CapturedEvent> {
        self.lock().events.clone()
    }

    /// Forgets every span and event so far.
    pub fn clear(&self) {
        let mut captured = self.lock();
        captured.spans.clear();
        captured.events.clear();
    }

    fn lock(&self) -> MutexGuard<'_, Captured> {
        // As for `CapturingRecorder`: a panicked test already failed.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for TraceCapture {
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        let mut fields = Fields::default();
        attributes.record(&mut fields);
        let parent_id = match attributes.parent() {
            Some(parent) => Some(parent.into_u64()),
            None if attributes.is_contextual() => context.current_span().id().map(Id::into_u64),
            None => None,
        };
        let metadata = attributes.metadata();
        self.lock().spans.push(CapturedSpan {
            id: id.into_u64(),
            parent_id,
            name: metadata.name(),
            target: metadata.target(),
            level: *metadata.level(),
            fields: fields.0,
        });
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, _: Context<'_, S>) {
        let mut fields = Fields::default();
        values.record(&mut fields);
        let id = id.into_u64();
        let mut captured = self.lock();
        if let Some(span) = captured.spans.iter_mut().rev().find(|span| span.id == id) {
            span.fields.extend(fields.0);
        }
    }

    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let metadata = event.metadata();
        self.lock().events.push(CapturedEvent {
            target: metadata.target(),
            level: *metadata.level(),
            fields: fields.0,
        });
    }
}

/// Collects fields as text.
#[derive(Default)]
struct Fields(BTreeMap<String, String>);

impl Visit for Fields {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().to_owned(), value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().to_owned(), value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().to_owned(), value.to_string());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }

    /// As text (lossy), not `tracing`'s default hex, so a search of the
    /// capture finds text sent as bytes.
    fn record_bytes(&mut self, field: &Field, value: &[u8]) {
        let text = String::from_utf8_lossy(value).into_owned();
        self.0.insert(field.name().to_owned(), text);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

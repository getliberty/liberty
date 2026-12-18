//! Spans as an OTLP JSON `ExportTraceServiceRequest` (the protobuf JSON
//! mapping: ids in hex, 64-bit integers as strings) and the summary the
//! failure line prints. Events and links are not written: the tuned layer
//! records none.

use std::time::SystemTime;

use opentelemetry::trace::{SpanKind, Status, TraceId};
use opentelemetry::{Array, KeyValue, Value};
use opentelemetry_sdk::trace::SpanData;
use serde_json::{Value as Json, json};

use crate::report::{CaseId, CaseTrace, SLOWEST_SPANS, SpanBrief, TraceId as ReportTraceId};

/// The `service.name` of a harness trace.
const SERVICE: &str = "liberty-harness";

/// The trace of `case`: `spans` of trace `trace`, summarized and encoded.
pub(super) fn trace(case: &CaseId, trace: TraceId, mut spans: Vec<SpanData>) -> CaseTrace {
    spans.sort_by_key(|span| span.start_time);
    let mut by_duration: Vec<&SpanData> = spans.iter().collect();
    by_duration.sort_by(|a, b| micros(b).cmp(&micros(a)).then_with(|| a.name.cmp(&b.name)));
    CaseTrace {
        trace_id: ReportTraceId::new(trace.to_string()),
        file: CaseTrace::file_name(case),
        slowest: by_duration
            .into_iter()
            .take(SLOWEST_SPANS)
            .map(brief)
            .collect(),
        errored: deepest_errored(&spans).map(brief),
        otlp: request(&spans),
    }
}

/// The first errored span, by start time, that has no errored child: where
/// the error began, not the request span that reports it.
fn deepest_errored(spans: &[SpanData]) -> Option<&SpanData> {
    let errored = |span: &&SpanData| matches!(span.status, Status::Error { .. });
    spans.iter().filter(errored).find(|candidate| {
        !spans
            .iter()
            .filter(errored)
            .any(|other| other.parent_span_id == candidate.span_context.span_id())
    })
}

fn brief(span: &SpanData) -> SpanBrief {
    SpanBrief {
        name: span.name.to_string(),
        micros: micros(span),
    }
}

/// How long `span` ran, in microseconds (zero for a clock that ran back).
fn micros(span: &SpanData) -> u64 {
    span.end_time
        .duration_since(span.start_time)
        .map_or(0, |elapsed| {
            elapsed
                .as_secs()
                .saturating_mul(1_000_000)
                .saturating_add(u64::from(elapsed.subsec_micros()))
        })
}

fn request(spans: &[SpanData]) -> Json {
    json!({"resourceSpans": [{
        "resource": {"attributes": [attribute(&KeyValue::new("service.name", SERVICE))]},
        "scopeSpans": [{
            "scope": {"name": SERVICE},
            "spans": spans.iter().map(span).collect::<Vec<_>>(),
        }],
    }]})
}

fn span(span: &SpanData) -> Json {
    let context = &span.span_context;
    let (code, message) = match &span.status {
        Status::Unset => (0, ""),
        Status::Ok => (1, ""),
        Status::Error { description } => (2, description.as_ref()),
    };
    json!({
        "traceId": context.trace_id().to_string(),
        "spanId": context.span_id().to_string(),
        "parentSpanId": parent(span),
        "name": span.name,
        "kind": kind(&span.span_kind),
        "startTimeUnixNano": nanos(span.start_time),
        "endTimeUnixNano": nanos(span.end_time),
        "attributes": span.attributes.iter().map(attribute).collect::<Vec<_>>(),
        "status": {"code": code, "message": message},
    })
}

/// The parent's id, empty for a root span (the OTLP convention).
fn parent(span: &SpanData) -> String {
    if span.parent_span_id == opentelemetry::trace::SpanId::INVALID {
        String::new()
    } else {
        span.parent_span_id.to_string()
    }
}

const fn kind(kind: &SpanKind) -> u8 {
    match kind {
        SpanKind::Internal => 1,
        SpanKind::Server => 2,
        SpanKind::Client => 3,
        SpanKind::Producer => 4,
        SpanKind::Consumer => 5,
    }
}

/// Nanoseconds since the epoch, as the JSON mapping writes 64-bit integers.
fn nanos(time: SystemTime) -> String {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
        .to_string()
}

fn attribute(pair: &KeyValue) -> Json {
    json!({"key": pair.key.as_str(), "value": any_value(&pair.value)})
}

fn any_value(value: &Value) -> Json {
    match value {
        Value::Bool(b) => json!({"boolValue": b}),
        Value::I64(i) => json!({"intValue": i.to_string()}),
        Value::F64(f) => json!({"doubleValue": f}),
        Value::String(s) => json!({"stringValue": s.as_str()}),
        Value::Array(array) => {
            let values: Vec<Json> = match array {
                Array::Bool(items) => items.iter().map(|b| any_value(&Value::Bool(*b))).collect(),
                Array::I64(items) => items.iter().map(|i| any_value(&Value::I64(*i))).collect(),
                Array::F64(items) => items.iter().map(|f| any_value(&Value::F64(*f))).collect(),
                Array::String(items) => items
                    .iter()
                    .map(|s| any_value(&Value::String(s.clone())))
                    .collect(),
                // `Array` is non-exhaustive: an unknown shape is written
                // as text so the trace still says something.
                other => vec![json!({"stringValue": format!("{other:?}")})],
            };
            json!({"arrayValue": {"values": values}})
        }
        // `Value` is non-exhaustive in the same way.
        other => json!({"stringValue": format!("{other:?}")}),
    }
}

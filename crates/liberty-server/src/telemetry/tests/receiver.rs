//! Protobuf views of the HTTP requests captured by the shared test collector.

use std::collections::BTreeMap;

use liberty_core::telemetry::{InstrumentKind, instruments};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::KeyValue;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::logs::v1::LogRecord;
use opentelemetry_proto::tonic::metrics::v1::{Metric, metric::Data, number_data_point};
use opentelemetry_proto::tonic::trace::v1::Span;
use prost::Message as _;

pub(super) use liberty_testkit::HttpCollector as Collector;

pub(super) trait DecodedExports {
    /// Every span exported to `/v1/traces`.
    fn spans(&self) -> Vec<Span>;
    /// The resource attributes of every span export.
    fn span_resources(&self) -> Vec<Vec<KeyValue>>;
    /// Every metric exported to `/v1/metrics`.
    fn metrics(&self) -> Vec<Metric>;
    /// The names of every metric exported to `/v1/metrics`.
    fn metric_names(&self) -> Vec<String>;
    /// Every log record exported to `/v1/logs`.
    fn log_records(&self) -> Vec<LogRecord>;
}

impl DecodedExports for Collector {
    fn spans(&self) -> Vec<Span> {
        let requests = self.posted_to("/v1/traces");
        let requests = requests
            .iter()
            .map(|export| ExportTraceServiceRequest::decode(export.body.as_slice()).unwrap());
        let resources = requests.flat_map(|request| request.resource_spans);
        let scopes = resources.flat_map(|resource| resource.scope_spans);
        scopes.flat_map(|scope| scope.spans).collect()
    }

    fn span_resources(&self) -> Vec<Vec<KeyValue>> {
        let requests = self.posted_to("/v1/traces");
        let requests = requests
            .iter()
            .map(|export| ExportTraceServiceRequest::decode(export.body.as_slice()).unwrap());
        let resources = requests.flat_map(|request| request.resource_spans);
        resources
            .filter_map(|resource| resource.resource)
            .map(|resource| resource.attributes)
            .collect()
    }

    fn metrics(&self) -> Vec<Metric> {
        let requests = self.posted_to("/v1/metrics");
        let requests = requests
            .iter()
            .map(|export| ExportMetricsServiceRequest::decode(export.body.as_slice()).unwrap());
        let resources = requests.flat_map(|request| request.resource_metrics);
        let scopes = resources.flat_map(|resource| resource.scope_metrics);
        scopes.flat_map(|scope| scope.metrics).collect()
    }

    fn metric_names(&self) -> Vec<String> {
        self.metrics()
            .into_iter()
            .map(|metric| metric.name)
            .collect()
    }

    fn log_records(&self) -> Vec<LogRecord> {
        let requests = self.posted_to("/v1/logs");
        let requests = requests
            .iter()
            .map(|export| ExportLogsServiceRequest::decode(export.body.as_slice()).unwrap());
        let resources = requests.flat_map(|request| request.resource_logs);
        let scopes = resources.flat_map(|resource| resource.scope_logs);
        scopes.flat_map(|scope| scope.log_records).collect()
    }
}

/// The keys of `attributes`, sorted.
pub(super) fn keys(attributes: &[KeyValue]) -> Vec<&str> {
    let mut keys: Vec<_> = attributes.iter().map(|kv| kv.key.as_str()).collect();
    keys.sort_unstable();
    keys
}

/// The string value of `key` in `attributes`.
pub(super) fn string<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    string_value(attributes.iter().find(|kv| kv.key == key)?)
}

fn string_value(kv: &KeyValue) -> Option<&str> {
    match kv.value.as_ref()?.value.as_ref()? {
        Value::StringValue(text) => Some(text),
        _ => None,
    }
}

/// Extract the numeric status from an exported HTTP server span.
pub(super) fn http_status(span: &Span) -> i64 {
    let code = span
        .attributes
        .iter()
        .find(|kv| kv.key == "http.response.status_code")
        .and_then(|kv| kv.value.as_ref()?.value.as_ref());
    let Some(Value::IntValue(status)) = code else {
        panic!("no integer status code: {:?}", span.attributes);
    };
    *status
}

/// Every integer sum point, checking the instrument's declared monotonicity.
pub(super) fn sum_points(exported: &[Metric], name: &str) -> Vec<(BTreeMap<String, String>, i64)> {
    let metric = exported
        .iter()
        .find(|metric| metric.name == name)
        .unwrap_or_else(|| panic!("missing exported metric {name}"));
    let Some(Data::Sum(sum)) = &metric.data else {
        panic!("expected Sum for {name}, got {:?}", metric.data);
    };
    let spec = instruments()
        .find(|spec| spec.name == name)
        .unwrap_or_else(|| panic!("unknown instrument {name}"));
    let monotonic = match spec.kind {
        InstrumentKind::Counter | InstrumentKind::ObservableCounter => true,
        InstrumentKind::ObservableUpDownCounter => false,
        other => panic!("expected a sum instrument for {name}, got {other:?}"),
    };
    assert_eq!(sum.is_monotonic, monotonic, "{name}");
    sum.data_points
        .iter()
        .map(|point| {
            let attrs = point
                .attributes
                .iter()
                .map(|kv| {
                    let value = string_value(kv)
                        .unwrap_or_else(|| panic!("expected a string value for {}", kv.key));
                    (kv.key.clone(), value.to_owned())
                })
                .collect();
            let Some(number_data_point::Value::AsInt(value)) = point.value else {
                panic!("expected integer value for {name}: {:?}", point.value);
            };
            (attrs, value)
        })
        .collect()
}

/// Integer sum points keyed by the required attribute.
pub(super) fn by_attr(exported: &[Metric], name: &str, attr: &str) -> BTreeMap<String, i64> {
    sum_points(exported, name)
        .into_iter()
        .map(|(attrs, value)| (attrs[attr].clone(), value))
        .collect()
}

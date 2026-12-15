//! Exercise the real CLI environment, subscriber and final flush together.
//! Only a proven request may expose the tenant pair. Request content and
//! credentials must stay out of every signal, including failed writes.

mod import;
mod requests;

use liberty_auth::DevToken;
use liberty_core::telemetry::{
    AttributeKey as Key, Counter, Histogram, ObservableCounter, TenantPlaceholder, instruments,
};
use liberty_testkit::HttpCollector;
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::{KeyValue, any_value::Value};
use opentelemetry_proto::tonic::logs::v1::LogRecord;
use opentelemetry_proto::tonic::metrics::v1::{Metric, metric::Data, number_data_point};
use opentelemetry_proto::tonic::trace::v1::{Span, span::SpanKind};
use prost::Message;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{ChildGuard, free_loopback_addr, run_cli, url_of};

const MUTATE: &str = "/{version}/data/mutate/{dataset}";
const QUERY: &str = "/{version}/data/query/{dataset}";
const DOCUMENT: &str = "otel-canary-document";
const TITLE: &str = "otel-canary-content";

#[sqlx::test(migrations = false)]
async fn serve_exports_query_telemetry_on_sigterm(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    run_cli(&url, &["migrate"], None);
    run_cli(&url, &["seed", "--project", "p1", "--dataset", "d1"], None);
    let collector = HttpCollector::answering();
    let token = DevToken::generate();
    let addr = free_loopback_addr();
    let mut child = requests::serve(&url, addr, &token, &collector);
    let _stdout = child.wait_ready().await;
    let token = tokio::task::spawn_blocking(move || {
        requests::exercise(addr, &token);
        token
    })
    .await
    .expect("request worker");
    child.terminate().await;
    requests::assert_private(
        &collector,
        &[token.expose(), DOCUMENT, TITLE, "commit_txn($1"],
    );
    check_signals(&collector);
}

#[sqlx::test(migrations = false)]
async fn console_exports_only_the_matched_route_and_flushes_on_sigterm(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    run_cli(&url, &["migrate"], None);
    let collector = HttpCollector::answering();
    let mut command = crate::console::command(&url);
    command
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", collector.url())
        .env("OTEL_TRACES_SAMPLER", "always_on");
    let (child, addr) = crate::console::start_with(command).await;
    requests::console(addr).await;
    child.terminate().await;
    requests::assert_private(&collector, &requests::CONSOLE_MARKERS);
    let route = "/console/api/v1/commands/principal.me";
    assert!(
        spans(&collector)
            .iter()
            .any(|span| span.name == format!("POST {route}"))
    );
    assert!(logs(&collector).next().is_some());
    assert!(metrics(&collector).iter().any(|metric| {
        let Some(Data::Histogram(hist)) = &metric.data else {
            return false;
        };
        metric.name == Histogram::HttpServerRequestDuration.spec().name
            && hist.data_points.iter().any(|point| {
                text(&point.attributes, Key::HttpRoute) == route
                    && attribute(&point.attributes, Key::HttpResponseStatusCode)
                        == &Value::IntValue(401)
            })
    }));
}

fn exported<M: Message + Default>(
    collector: &HttpCollector,
    path: &str,
) -> impl Iterator<Item = M> {
    collector
        .posted_to(path)
        .into_iter()
        .map(|export| M::decode(export.body.as_slice()).expect("decode OTLP protobuf"))
}

fn spans(collector: &HttpCollector) -> Vec<Span> {
    exported::<ExportTraceServiceRequest>(collector, "/v1/traces")
        .flat_map(|request| request.resource_spans)
        .flat_map(|r| r.scope_spans)
        .flat_map(|s| s.spans)
        .collect()
}

fn metrics(collector: &HttpCollector) -> Vec<Metric> {
    exported::<ExportMetricsServiceRequest>(collector, "/v1/metrics")
        .flat_map(|request| request.resource_metrics)
        .flat_map(|r| r.scope_metrics)
        .flat_map(|s| s.metrics)
        .collect()
}

fn logs(collector: &HttpCollector) -> impl Iterator<Item = LogRecord> {
    exported::<ExportLogsServiceRequest>(collector, "/v1/logs")
        .flat_map(|request| request.resource_logs)
        .flat_map(|r| r.scope_logs)
        .flat_map(|s| s.log_records)
}

fn check_signals(collector: &HttpCollector) {
    check_spans(&spans(collector));
    check_metrics(&metrics(collector));
    let logs: Vec<LogRecord> = logs(collector).collect();
    // Every exported log attribute is a catalog key: the export drops an
    // event's bare and unlisted fields (audit row `cross/log-fields-unlisted`).
    for log in &logs {
        check_keys(&log.attributes, Key::ALL);
    }
    assert!(
        logs.iter().any(|log| matches!(
            log.body.as_ref().and_then(|b| b.value.as_ref()),
            Some(Value::StringValue(message)) if message == "liberty listening"
        )),
        "missing readiness event"
    );
    assert!(
        logs.iter().any(|log| log
            .attributes
            .iter()
            .any(|kv| kv.key == Key::LibertyWorker.as_str())),
        "no background worker event carries liberty.worker"
    );
}

fn check_keys(attributes: &[KeyValue], allowed: &[Key]) {
    for attr in attributes {
        let key = attr
            .key
            .parse::<Key>()
            .expect("unlisted telemetry attribute");
        assert!(allowed.contains(&key), "unexpected attribute {key:?}");
    }
}

fn attribute(attributes: &[KeyValue], key: Key) -> &Value {
    attributes
        .iter()
        .find(|kv| kv.key == key.as_str())
        .and_then(|kv| kv.value.as_ref()?.value.as_ref())
        .unwrap_or_else(|| panic!("missing {key:?}"))
}

fn text(attributes: &[KeyValue], key: Key) -> &str {
    let Value::StringValue(value) = attribute(attributes, key) else {
        panic!("expected a string for {key:?}")
    };
    value
}

fn check_spans(spans: &[Span]) {
    for span in spans {
        check_keys(&span.attributes, Key::ALL);
    }
    let requests: Vec<_> = spans
        .iter()
        .filter(|s| s.kind == SpanKind::Server as i32)
        .collect();
    assert_eq!(requests.len(), 5);
    for (name, route, status, count) in [
        ("POST", MUTATE, 401, 2),
        ("POST", MUTATE, 200, 1),
        ("GET", QUERY, 200, 2),
    ] {
        let expected = format!("{name} {route}");
        let matches = requests.iter().filter(|s| {
            s.name == expected
                && attribute(&s.attributes, Key::HttpResponseStatusCode) == &Value::IntValue(status)
        });
        let mut found = 0;
        for server in matches {
            found += 1;
            for key in [Key::HttpRoute, Key::UrlPath] {
                assert_eq!(text(&server.attributes, key), route);
            }
            if status == 200 {
                assert!(
                    spans.iter().any(|child| child.trace_id == server.trace_id
                        && child.kind == SpanKind::Client as i32
                        && text(&child.attributes, Key::DbSystemName) == "postgresql"),
                    "missing database span for {route}"
                );
            }
        }
        assert_eq!(found, count, "{name} {route} {status}");
    }
}

fn check_metrics(metrics: &[Metric]) {
    for metric in metrics {
        let spec = instruments()
            .find(|spec| spec.name == metric.name)
            .expect("instrument missing from the catalog");
        let labels = |attributes: &[KeyValue]| check_keys(attributes, spec.attributes);
        match metric.data.as_ref().unwrap() {
            Data::Sum(sum) => sum.data_points.iter().for_each(|p| labels(&p.attributes)),
            Data::Gauge(gauge) => gauge.data_points.iter().for_each(|p| labels(&p.attributes)),
            Data::Histogram(hist) => hist.data_points.iter().for_each(|p| labels(&p.attributes)),
            _ => panic!("unexpected metric data for {}", metric.name),
        }
    }
    // A prior periodic collection can precede the final cumulative flush.
    let latest = |name: &str| {
        metrics
            .iter()
            .rev()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("missing exported {name}"))
            .data
            .as_ref()
            .unwrap()
    };
    let Data::Histogram(steps) = latest(Histogram::QuerySteps.spec().name) else {
        panic!("query steps must be a histogram")
    };
    assert_eq!(steps.data_points.iter().map(|p| p.count).sum::<u64>(), 2);
    let Data::Sum(failures) = latest(ObservableCounter::OtlpRequestFailures.spec().name) else {
        panic!("export failures must be a counter")
    };
    assert_eq!(failures.data_points.len(), 1);
    assert_eq!(
        failures.data_points[0].value,
        Some(number_data_point::Value::AsInt(0))
    );
    check_tenant_outcomes(latest(Counter::TenantRequests.spec().name));
    let Data::Sum(bytes) = latest(Counter::TenantResponseBytes.spec().name) else {
        panic!("tenant response bytes must be a counter")
    };
    let point = bytes
        .data_points
        .iter()
        .find(|p| text(&p.attributes, Key::LibertyProject) == "p1")
        .expect("response bytes for the admitted project");
    assert_eq!(text(&point.attributes, Key::LibertyDataset), "d1");
    assert!(matches!(point.value, Some(number_data_point::Value::AsInt(n)) if n > 0));
}

fn check_tenant_outcomes(data: &Data) {
    let Data::Sum(requests) = data else {
        panic!("tenant requests must be a counter")
    };
    assert_eq!(requests.data_points.len(), 2);
    let unknown = TenantPlaceholder::Unresolved.as_str();
    for (outcome, project, dataset, count) in
        [("ok", "p1", "d1", 3), ("unauthorized", unknown, unknown, 2)]
    {
        let point = requests
            .data_points
            .iter()
            .find(|p| text(&p.attributes, Key::LibertyOutcome) == outcome)
            .unwrap_or_else(|| panic!("missing {outcome}"));
        assert_eq!(point.value, Some(number_data_point::Value::AsInt(count)));
        for (key, value) in [
            (Key::LibertyProject, project),
            (Key::LibertyDataset, dataset),
            (Key::LibertyEndpointFamily, "data"),
        ] {
            assert_eq!(text(&point.attributes, key), value);
        }
    }
}

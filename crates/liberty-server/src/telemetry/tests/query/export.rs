//! Verifies `db.client.operation.duration`, `liberty.query.steps`,
//! `liberty.tenant.query.steps`, `liberty.query.scans`, and the DB/evaluate
//! spans reach the in-test OTLP/HTTP receiver when serving a real Postgres
//! query, authenticated writes and a rejected mutation on the same server.

use std::convert::Infallible;
use std::sync::Arc;

use http::StatusCode;
use liberty_auth::{DevToken, DevTokenAuthenticator, User};
use liberty_core::{AclMode, DatasetScope, Limits};
use liberty_store::{DocumentBody, NewProject, Store, StoreOptions};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use opentelemetry_proto::tonic::metrics::v1::{Metric, metric::Data};
use opentelemetry_proto::tonic::trace::v1::Span;
use opentelemetry_proto::tonic::trace::v1::span::SpanKind;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::super::logs::LogFormat;
use super::super::super::observe::attach_pool_observer;
use super::super::super::start;
use super::super::receiver::{Collector, DecodedExports as _, http_status, string};
use super::super::{export, subscriber};

const COMMIT: &str = "SELECT liberty_write.commit_txn";

async fn seeded_store(pool: PgPoolOptions, connect: PgConnectOptions) -> Store {
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p1".parse().unwrap(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "admin")
        .await
        .unwrap();
    let handle = store.dataset(&scope).await.unwrap();
    let body =
        DocumentBody::from_json(r#"{"_id":"post-1","_type":"post","n":7}"#.to_owned()).unwrap();
    store
        .import(&handle, [Ok::<_, Infallible>(body)], "seed")
        .await
        .unwrap();
    store
}

#[sqlx::test(migrations = false)]
async fn query_and_db_telemetry_reach_the_receiver(pool: PgPoolOptions, connect: PgConnectOptions) {
    let expected_db = connect.get_database().unwrap().to_owned();
    let store = seeded_store(pool, connect).await;

    let collector = Collector::answering();
    let url = collector.url();
    let export = export(&["--otlp-endpoint", &url, "--traces-sampler", "always_on"]);
    let (telemetry, pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    let store = attach_pool_observer(&pipeline, store);
    let (dispatch, _) = subscriber(LogFormat::Json, "debug", pipeline.layers());
    let guard = tracing::dispatcher::set_default(&dispatch);
    let token = DevToken::generate();
    let user = User::dev("editor", "Editor", "editor@example.test", "test");
    let auth = DevTokenAuthenticator::new(&token, user, ["p1".parse().unwrap()].into());
    let state = builder_with_store(store)
        .telemetry(telemetry)
        .auth(Arc::new(auth))
        .build()
        .unwrap();
    let server = spawn_server(state).await;
    let response = server
        .request(
            "GET",
            "p1.localhost",
            "/v2025-02-19/data/query/d1?query=*[_type==%22post%22]|order(_id+asc)[0...5]",
            &[],
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
    write_requests(&server, &token).await;
    server.shutdown().await;
    drop(guard);
    assert!(pipeline.shutdown().await.is_clean());

    let metrics = collector.metrics();
    let spans = collector.spans();
    check_db_metrics(&metrics, &expected_db);
    check_query_metrics(&metrics);
    check_query_spans(&spans);
    check_commit_spans(&spans);
    let exported = format!("{spans:?}{metrics:?}");
    for secret in [
        token.expose(),
        "private-body",
        "private-id",
        "commit_txn($1",
    ] {
        assert!(!exported.contains(secret));
    }
}

async fn write_requests(server: &TestServer, token: &DevToken) {
    let bearer = format!("Bearer {}", token.expose());
    let headers = [
        ("content-type", "application/json"),
        ("authorization", bearer.as_str()),
    ];
    let mutate = "/v2025-02-19/data/mutate/d1";
    let action = "/v2025-02-19/data/actions/d1";
    let body =
        r#"{"mutations":[{"create":{"_id":"private-id","_type":"post","title":"private-body"}}]}"#;
    let create = r#"{"actions":[{"actionType":"sanity.action.document.create","publishedId":"article","attributes":{"_id":"drafts.article","_type":"post"},"ifExists":"fail"}]}"#;
    let denied = server
        .send("POST", "p1.localhost", mutate, &headers[..1], body)
        .await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
    for (path, data) in [(mutate, body), (action, create)] {
        let reply = server
            .send("POST", "p1.localhost", path, &headers, data)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    }
}

fn check_db_metrics(metrics: &[Metric], expected_db: &str) {
    let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
    for expected in [
        "db.client.operation.duration",
        "liberty.query.steps",
        "liberty.tenant.query.steps",
        "liberty.query.scans",
    ] {
        assert!(
            names.contains(&expected),
            "missing exported metric `{expected}`; got {names:?}"
        );
    }

    let db_metric = metrics
        .iter()
        .find(|m| m.name == "db.client.operation.duration")
        .unwrap();
    let Some(Data::Histogram(hist)) = &db_metric.data else {
        panic!("expected histogram for db.client.operation.duration");
    };
    assert_ne!(
        hist.data_points.len(),
        0,
        "expected db.client.operation.duration data points"
    );
    for point in &hist.data_points {
        assert_eq!(
            string(&point.attributes, "db.system.name"),
            Some("postgresql")
        );
        assert_eq!(string(&point.attributes, "db.namespace"), Some(expected_db));
        assert!(string(&point.attributes, "db.operation.name").is_some());
        assert!(string(&point.attributes, "db.query.summary").is_some());
    }

    let commits = hist
        .data_points
        .iter()
        .filter(|p| string(&p.attributes, "db.query.summary") == Some(COMMIT))
        .map(|p| p.count)
        .sum::<u64>();
    assert_eq!(commits, 2);
}

fn check_query_metrics(metrics: &[Metric]) {
    let tenant_steps = metrics
        .iter()
        .find(|m| m.name == "liberty.tenant.query.steps")
        .unwrap();
    let Some(Data::Sum(sum)) = &tenant_steps.data else {
        panic!("expected sum for liberty.tenant.query.steps");
    };
    assert!(
        sum.data_points.iter().any(|point| {
            string(&point.attributes, "liberty.project") == Some("p1")
                && string(&point.attributes, "liberty.dataset") == Some("d1")
        }),
        "missing (p1, d1) point on liberty.tenant.query.steps: {sum:?}"
    );

    let scans = metrics
        .iter()
        .find(|m| m.name == "liberty.query.scans")
        .unwrap();
    let Some(Data::Sum(sum)) = &scans.data else {
        panic!("expected sum for liberty.query.scans");
    };
    assert!(
        sum.data_points.iter().any(|point| {
            string(&point.attributes, "liberty.pushdown.coverage") == Some("exact")
                && string(&point.attributes, "liberty.pushdown.fallback") == Some("none")
        }),
        "missing exact/none point on liberty.query.scans: {sum:?}"
    );
}

fn check_query_spans(spans: &[Span]) {
    let query = spans
        .iter()
        .find(|s| {
            s.kind == SpanKind::Server as i32
                && string(&s.attributes, "http.request.method") == Some("GET")
        })
        .unwrap();
    assert!(
        spans.iter().any(|s| s.kind == SpanKind::Client as i32
            && s.trace_id == query.trace_id
            && string(&s.attributes, "db.system.name") == Some("postgresql")
            && string(&s.attributes, "db.query.summary").is_some()),
        "missing PostgreSQL DB client span: {spans:?}"
    );
    assert!(
        spans.iter().any(|s| s.trace_id == query.trace_id
            && s.name == "evaluate"
            && string(&s.attributes, "liberty.pushdown.coverage") == Some("exact")),
        "missing evaluate span with pushdown coverage: {spans:?}"
    );
}

fn check_commit_spans(spans: &[Span]) {
    let sql: Vec<_> = spans
        .iter()
        .filter(|s| string(&s.attributes, "db.query.summary") == Some(COMMIT))
        .collect();
    assert_eq!(sql.len(), 2);
    assert_ne!(sql[0].trace_id, sql[1].trace_id);
    for span in sql {
        assert_eq!(span.kind, SpanKind::Client as i32);
        assert!(
            spans
                .iter()
                .any(|parent| parent.kind == SpanKind::Server as i32
                    && parent.name.starts_with("POST ")
                    && http_status(parent) == 200
                    && parent.trace_id == span.trace_id
                    && parent.span_id == span.parent_span_id)
        );
        assert!(string(&span.attributes, "error.type").is_none());
    }
}

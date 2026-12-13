//! Database client span and `db.client.operation.duration` tests (OBS-5):
//! PostgreSQL semantic conventions, typed statement summaries, `sqlx` statement
//! logging off, and zero SQL text or bind values anywhere in spans, events, or
//! metric attributes.

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, FieldSite, Histogram};
use liberty_testkit::Instrument;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing::Level;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt as _;

use liberty_testkit::TraceCapture;

use super::capture::observed_server;
use crate::data::lake::HOST;

const CANARY: &str = "canary_secret_bind_9f3a7c";

#[sqlx::test]
async fn db_span_follows_postgres_semconv_without_sql_text(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let expected_db = connect.get_database().unwrap().to_owned();
    let doc = format!(r#"{{"_id":"doc-1","_type":"post","secret":"{CANARY}"}}"#);
    let (server, _store, recorder) = observed_server(pool, &connect, &[doc.as_str()]).await;
    recorder.clear();

    let capture = TraceCapture::default();
    let subscriber =
        tracing_subscriber::registry().with(capture.clone().with_filter(LevelFilter::DEBUG));
    let _guard = tracing::subscriber::set_default(subscriber);

    let path = format!(
        "/v2025-02-19/data/query/d1?query=*[_type==%22post%22%26%26secret==$s]&%24s=%22{CANARY}%22"
    );
    let response = server.request("GET", HOST, &path, &[]).await;
    assert_eq!(response.status, StatusCode::OK);
    server.shutdown().await;

    // 1. No `sqlx::query` event may be emitted (pool has log_statements(Off)).
    let events = capture.events();
    let sqlx_events: Vec<_> = events
        .iter()
        .filter(|event| event.target.starts_with("sqlx"))
        .collect();
    assert!(
        sqlx_events.is_empty(),
        "sqlx statement logging must be off; got {sqlx_events:?}"
    );
    for event in &events {
        let rendered = format!("{:?}", event.fields);
        assert!(
            !rendered.contains(CANARY) && !rendered.contains("FROM documents"),
            "event leaked SQL or bind value: {event:?}"
        );
    }

    // 2. DB client spans follow PostgreSQL semconv with zero SQL text / binds.
    let spans = capture.spans();
    let db_spans: Vec<_> = spans
        .iter()
        .filter(|span| span.target == "liberty_store::statement")
        .collect();
    assert!(
        db_spans.len() >= 2,
        "expected >= 2 DB client spans (snapshot + scan), got {db_spans:?}"
    );
    for span in &db_spans {
        assert_eq!(span.level, Level::DEBUG);
        assert_eq!(
            span.fields.get("otel.kind").map(String::as_str),
            Some("client")
        );
        assert_eq!(
            span.fields.get("db.system.name").map(String::as_str),
            Some("postgresql")
        );
        assert_eq!(
            span.fields.get("db.namespace").map(String::as_str),
            Some(expected_db.as_str())
        );
        let op = span
            .fields
            .get("db.operation.name")
            .unwrap_or_else(|| panic!("missing db.operation.name: {span:?}"));
        let summary = span
            .fields
            .get("db.query.summary")
            .unwrap_or_else(|| panic!("missing db.query.summary: {span:?}"));
        assert_eq!(span.fields.get("otel.name"), Some(summary));
        assert!(
            summary.starts_with(op.as_str()),
            "summary `{summary}` should start with op `{op}`"
        );
        for key in span.fields.keys() {
            assert!(
                AttributeKey::allows_field(key, FieldSite::Span),
                "unlisted field `{key}` on DB span"
            );
        }
        let rendered = format!("{span:?}");
        for forbidden in [CANARY, "WHERE", "FROM documents", "$1", "db.query.text"] {
            assert!(
                !rendered.contains(forbidden),
                "DB span leaked `{forbidden}`: {span:?}"
            );
        }
    }

    // 3. `db.client.operation.duration` recorded with semconv attributes and no SQL/binds.
    let durations = recorder.of(Instrument::Histogram(Histogram::DbOperationDuration));
    assert!(
        durations.len() >= db_spans.len(),
        "expected >= {} DbOperationDuration observations, got {}",
        db_spans.len(),
        durations.len()
    );
    for rec in &durations {
        assert!(rec.value >= 0.0, "{rec:?}");
        assert_eq!(
            rec.get(AttributeKey::DbSystemName),
            Some(AttributeValue::Static("postgresql"))
        );
        assert!(
            matches!(
                rec.get(AttributeKey::DbNamespace),
                Some(AttributeValue::Static(ns)) if ns == expected_db
            ),
            "expected db.namespace = {expected_db:?}, got {rec:?}"
        );
        assert!(rec.get(AttributeKey::DbOperationName).is_some(), "{rec:?}");
        assert!(rec.get(AttributeKey::DbQuerySummary).is_some(), "{rec:?}");
        let rendered = format!("{rec:?}");
        for forbidden in [CANARY, "WHERE", "FROM documents", "$1"] {
            assert!(
                !rendered.contains(forbidden),
                "DbOperationDuration leaked `{forbidden}`: {rec:?}"
            );
        }
    }
}

#[sqlx::test]
async fn failed_db_statement_records_error_outcome_without_sql_text(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let expected_db = connect.get_database().unwrap().to_owned();
    let doc = format!(r#"{{"_id":"doc-1","_type":"post","n":42,"secret":"{CANARY}"}}"#);
    let (server, _store, recorder) = observed_server(pool.clone(), &connect, &[doc.as_str()]).await;

    // Make pushed numeric comparison fail in PostgreSQL so the pushed statement
    // fails (`StatementOutcome::Failed`) before fallback recovers the query.
    let admin = pool.connect_with(connect).await.unwrap();
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION liberty_sql.groq_number(v jsonb) RETURNS float8
         LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'broken on purpose'; END $$",
    )
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;
    recorder.clear();

    let capture = TraceCapture::default();
    let subscriber =
        tracing_subscriber::registry().with(capture.clone().with_filter(LevelFilter::DEBUG));
    let _guard = tracing::subscriber::set_default(subscriber);

    let path = format!(
        "/v2025-02-19/data/query/d1?query=*[_type==%22post%22%26%26n%3E1%26%26secret==$s]&%24s=%22{CANARY}%22"
    );
    let response = server.request("GET", HOST, &path, &[]).await;
    assert_eq!(response.status, StatusCode::OK);
    server.shutdown().await;

    let spans = capture.spans();
    let failed_spans: Vec<_> = spans
        .iter()
        .filter(|span| {
            span.target == "liberty_store::statement"
                && span.fields.get("error.type").map(String::as_str) == Some("database")
        })
        .collect();
    assert!(
        !failed_spans.is_empty(),
        "expected at least one failed DB client span with error.type=database: {spans:?}"
    );
    for span in &failed_spans {
        assert_eq!(span.level, Level::DEBUG);
        assert_eq!(
            span.fields.get("otel.status_code").map(String::as_str),
            Some("error")
        );
        assert_eq!(
            span.fields.get("db.namespace").map(String::as_str),
            Some(expected_db.as_str())
        );
        let rendered = format!("{span:?}");
        for forbidden in [CANARY, "WHERE", "FROM documents", "$1", "broken on purpose"] {
            assert!(
                !rendered.contains(forbidden),
                "failed DB span leaked `{forbidden}`: {span:?}"
            );
        }
    }

    let failed_metrics: Vec<_> = recorder
        .of(Instrument::Histogram(Histogram::DbOperationDuration))
        .into_iter()
        .filter(|rec| rec.get(AttributeKey::ErrorType) == Some(AttributeValue::Static("database")))
        .collect();
    assert!(
        !failed_metrics.is_empty(),
        "expected DbOperationDuration with error.type=database"
    );
    for rec in &failed_metrics {
        assert_eq!(
            rec.get(AttributeKey::DbSystemName),
            Some(AttributeValue::Static("postgresql"))
        );
        assert!(matches!(
            rec.get(AttributeKey::DbNamespace),
            Some(AttributeValue::Static(ns)) if ns == expected_db
        ));
        let rendered = format!("{rec:?}");
        for forbidden in [CANARY, "WHERE", "FROM documents", "$1", "broken on purpose"] {
            assert!(
                !rendered.contains(forbidden),
                "failed DbOperationDuration leaked `{forbidden}`: {rec:?}"
            );
        }
    }
}

#[sqlx::test]
async fn shared_pool_observer_isolates_multiple_database_namespaces(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use std::sync::Arc;

    use liberty_api::telemetry::pool_observer;
    use liberty_core::DatasetScope;
    use liberty_store::{Store, StoreOptions};
    use liberty_testkit::CapturingRecorder;

    let test_db = connect.get_database().unwrap().to_owned();
    let other_db = "postgres".to_owned();
    assert_ne!(test_db, other_db);

    let recorder = Arc::new(CapturingRecorder::default());
    let shared = pool_observer(recorder.clone());

    let store_a = Store::from_pool(
        pool.clone().connect_lazy_with(connect.clone()),
        StoreOptions::TEST,
    )
    .unwrap()
    .with_pool_observer(shared.clone());
    let store_b = Store::from_pool(
        pool.connect_lazy_with(connect.database(&other_db)),
        StoreOptions::TEST,
    )
    .unwrap()
    .with_pool_observer(shared);

    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    let (res_a, res_b) = tokio::join!(store_a.dataset(&scope), store_b.dataset(&scope));
    // `store_a` has migrated schema (ProjectNotFound); `store_b` (`postgres` DB) lacks schema (Database error).
    assert!(res_a.is_err() && res_b.is_err());

    let durations = recorder.of(Instrument::Histogram(Histogram::DbOperationDuration));
    let namespaces: Vec<&str> = durations
        .iter()
        .filter_map(|rec| match rec.get(AttributeKey::DbNamespace) {
            Some(AttributeValue::Static(ns)) => Some(ns),
            _ => None,
        })
        .collect();
    assert!(
        namespaces.contains(&test_db.as_str()) && namespaces.contains(&other_db.as_str()),
        "expected both `{test_db}` and `{other_db}` in DbOperationDuration namespaces, got {namespaces:?}"
    );
}

//! Query metric tests (OBS-5): pushdown fallback counting (`liberty.query.scans`)
//! and per-tenant step accumulation (`liberty.query.steps`,
//! `liberty.tenant.query.steps`) respecting the OBS-3 tenant rule.

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, Counter, Histogram, TenantPlaceholder};
use liberty_testkit::Instrument;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::capture::observed_server;
use crate::data::lake::HOST;

const DOCS: [&str; 2] = [
    r#"{"_id":"post-1","_type":"post","n":5}"#,
    r#"{"_id":"post-2","_type":"post","n":20}"#,
];

#[sqlx::test]
async fn pushdown_fallback_is_counted(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _store, recorder) = observed_server(pool.clone(), &connect, &DOCS).await;

    // Make pushed numeric comparisons fail in PostgreSQL so PgSource falls
    // back to the unpushed plan (`Fallback::SqlError`) while still returning
    // the right HTTP 200 result.
    let admin_pool = pool.connect_with(connect).await.unwrap();
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION liberty_sql.groq_number(v jsonb) RETURNS float8
         LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'broken on purpose'; END $$",
    )
    .execute(&admin_pool)
    .await
    .unwrap();
    admin_pool.close().await;
    recorder.clear();

    let path =
        "/v2025-02-19/data/query/d1?query=*[_type==%22post%22%26%26n%3E10]|order(n+desc)._id";
    let response = server.request("GET", HOST, path, &[]).await;
    assert_eq!(response.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["result"], serde_json::json!(["post-2"]));
    server.shutdown().await;

    let scans = recorder.of(Instrument::Counter(Counter::QueryScans));
    assert_eq!(scans.len(), 1, "expected 1 scan recording: {scans:?}");
    assert_eq!(scans[0].value, 1.0);
    assert_eq!(
        scans[0].get(AttributeKey::LibertyPushdownCoverage),
        Some(AttributeValue::Static("none"))
    );
    assert_eq!(
        scans[0].get(AttributeKey::LibertyPushdownFallback),
        Some(AttributeValue::Static("sql_error"))
    );
}

#[sqlx::test]
async fn tenant_steps_accumulate(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _store, recorder) = observed_server(pool, &connect, &DOCS).await;
    recorder.clear();

    // Unknown dataset (404) must never admit a tenant or record steps for it.
    let missing = server
        .request("GET", HOST, "/v2025-02-19/data/query/missing?query=*", &[])
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert!(
        recorder
            .of(Instrument::Counter(Counter::TenantQuerySteps))
            .is_empty(),
        "404 must not record tenant query steps"
    );

    // Two successful queries on admitted tenant (p1, d1) accumulate steps.
    let q1 = "/v2025-02-19/data/query/d1?query=*[_type==%22post%22]._id";
    let q2 = "/v2025-02-19/data/query/d1?query=*[_type==%22post%22]|order(n+desc){_id,n}";
    assert_eq!(
        server.request("GET", HOST, q1, &[]).await.status,
        StatusCode::OK
    );
    assert_eq!(
        server.request("GET", HOST, q2, &[]).await.status,
        StatusCode::OK
    );
    server.shutdown().await;

    let hist = recorder.of(Instrument::Histogram(Histogram::QuerySteps));
    assert_eq!(hist.len(), 2, "expected 2 QuerySteps histograms: {hist:?}");
    assert!(hist[0].attributes.is_empty(), "{hist:?}");
    assert!(hist[1].attributes.is_empty(), "{hist:?}");
    assert!(hist[0].value > 0.0 && hist[1].value > 0.0, "{hist:?}");

    let tenant_steps = recorder.of(Instrument::Counter(Counter::TenantQuerySteps));
    assert_eq!(
        tenant_steps.len(),
        2,
        "expected 2 TenantQuerySteps counter additions: {tenant_steps:?}"
    );
    for (i, rec) in tenant_steps.iter().enumerate() {
        assert_eq!(
            rec.value, hist[i].value,
            "counter must match histogram steps"
        );
        assert_eq!(
            rec.get(AttributeKey::LibertyProject),
            Some(AttributeValue::Tenant("p1"))
        );
        assert_eq!(
            rec.get(AttributeKey::LibertyDataset),
            Some(AttributeValue::Tenant("d1"))
        );
        assert_ne!(
            rec.get(AttributeKey::LibertyProject),
            Some(AttributeValue::Placeholder(TenantPlaceholder::Unresolved))
        );
    }
    let total: f64 = tenant_steps.iter().map(|r| r.value).sum();
    assert!(total > hist[0].value, "steps must accumulate: {total}");
}

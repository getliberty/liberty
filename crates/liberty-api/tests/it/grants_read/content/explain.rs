//! End-to-end PostgreSQL tests for `ProjectReads::explain`: SQL pushdown plan
//! inspection, compile cache hit/miss reporting, SEC-9 SQL gating, custom role
//! document grant enforcement, syntax errors, and output/query size bounds.

use http::StatusCode;
use liberty_api::{ApiError, ProjectReads};
use liberty_core::DatasetScope;
use liberty_manage::content::ScanCoverage;
use liberty_store::Coverage;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::GrantEnv;
use super::{LIMITS, identity, login, query, scope};

#[sqlx::test]
async fn explain_returns_pushdown_plan_cache_status_and_enforces_grants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"p1","title":"First","_type":"post"}"#,
        r#"{"_id":"p2","title":"Second","_type":"post"}"#,
        r#"{"_id":"s1","title":"Top Secret","_type":"secret"}"#,
    ];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    env.create_role(
        "posts-only",
        "Posts Only",
        r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
    )
    .await;

    let admin_token = env.session_for("u-admin", "administrator").await;
    let custom_token = env.session_for("u-custom", "posts-only").await;
    let admin = login(&env, &admin_token).await;
    let custom = login(&env, &custom_token).await;
    let reads = ProjectReads::new(env.store.clone(), &LIMITS).unwrap();

    let groq = r#"*[_type == "post"] | order(_createdAt desc)[0...5]"#;

    // 1. First run as administrator: compile cache miss, parameterized SQL, pushdown coverage.
    let first = reads
        .explain(identity(&env, &admin).await, &scope(), query(groq))
        .await
        .expect("admin explain succeeds");
    assert!(
        !first.compile_cache_hit,
        "first run must miss compile cache"
    );
    assert_eq!(first.perspective, "published");
    assert_eq!(first.result.as_array().unwrap().len(), 2);
    assert_eq!(first.scans.len(), 1);
    let scan = &first.scans[0];
    assert!(
        matches!(
            scan.coverage,
            ScanCoverage(Coverage::Exact | Coverage::FilteredOrdered | Coverage::Filtered)
        ),
        "unexpected pushdown coverage: {:?}",
        scan.coverage
    );
    let sql = scan
        .sql
        .as_deref()
        .expect("administrator receives parameterized SQL");
    assert!(sql.contains("SELECT"), "{sql}");
    assert!(sql.contains("$1"), "SQL must be parameterized: {sql}");
    assert!(
        !sql.contains("\"post\"") && !sql.contains("'post'"),
        "SQL must never inline literal filter values: {sql}"
    );

    // 2. Second identical run hits the project's compile cache.
    let second = reads
        .explain(identity(&env, &admin).await, &scope(), query(groq))
        .await
        .expect("second admin explain succeeds");
    assert!(
        second.compile_cache_hit,
        "second run must hit compile cache"
    );

    // 3. Custom role grant filter strictly hides secret docs and withholds SQL (SEC-9).
    let custom_out = reads
        .explain(identity(&env, &custom).await, &scope(), query("*"))
        .await
        .expect("custom role explain succeeds");
    let ids: Vec<&str> = custom_out
        .result
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|doc| doc["_id"].as_str())
        .collect();
    assert!(
        !ids.contains(&"s1"),
        "custom grant must hide secret doc: {ids:?}"
    );
    assert_eq!(ids.len(), 2);
    assert_eq!(custom_out.scans.len(), 1);
    assert!(
        custom_out.scans[0].sql.is_none(),
        "non-administrator must not receive SQL (SEC-9)"
    );
}

#[sqlx::test]
async fn explain_rejects_syntax_errors_foreign_project_and_oversized_queries(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[r#"{"_id":"a","_type":"post"}"#]).await;
    let admin_token = env.session_for("u-admin", "administrator").await;
    let admin = login(&env, &admin_token).await;

    let mut limits = LIMITS;
    limits.request.query_body_bytes = 64;
    limits.mcp.max_result_bytes = 64;
    let reads = ProjectReads::new(env.store.clone(), &limits).unwrap();

    // Syntax error returns typed QueryParse (400).
    let syntax = reads
        .explain(identity(&env, &admin).await, &scope(), query("*[_type =="))
        .await
        .expect_err("syntax error rejected");
    assert!(matches!(syntax, ApiError::QueryParse { .. }), "{syntax:?}");

    // Foreign project identity mismatch returns 401.
    let foreign = DatasetScope {
        project: "p2".parse().unwrap(),
        ..scope()
    };
    let mismatch = reads
        .explain(identity(&env, &admin).await, &foreign, query("*"))
        .await
        .expect_err("foreign project rejected");
    assert_eq!(mismatch.status(), StatusCode::UNAUTHORIZED);

    // Oversized input query is rejected with 400.
    let mut big = query("1");
    big.params.insert("p".to_owned(), json!("x".repeat(128)));
    let oversize = reads
        .explain(identity(&env, &admin).await, &scope(), big)
        .await
        .expect_err("oversized input rejected");
    assert_eq!(oversize.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn explain_bounds_scans_and_sql_bytes_for_subquery_fanout(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[r#"{"_id":"a","_type":"a"}"#]).await;
    let admin_token = env.session_for("u-admin", "administrator").await;
    let viewer_token = env.session_for("u-viewer", "viewer").await;
    let admin = login(&env, &admin_token).await;
    let viewer = login(&env, &viewer_token).await;
    let reads = ProjectReads::new(env.store.clone(), &LIMITS).unwrap();

    let expr = (0..80)
        .map(|i| format!(r#"count(*[_type == "t{i}"])"#))
        .collect::<Vec<_>>()
        .join(", ");
    let fanout = format!("[{expr}]");
    let admin_out = reads
        .explain(identity(&env, &admin).await, &scope(), query(&fanout))
        .await
        .expect("admin fanout explain succeeds");
    assert_eq!(
        admin_out.scans.len(),
        64,
        "admin scans must hit the 64-scan cap"
    );
    let sql_bytes: usize = admin_out
        .scans
        .iter()
        .filter_map(|s| s.sql.as_deref())
        .map(str::len)
        .sum();
    assert!(
        sql_bytes <= 128 * 1024,
        "admin SQL bytes must be capped, got {sql_bytes}"
    );

    let viewer_out = reads
        .explain(identity(&env, &viewer).await, &scope(), query(&fanout))
        .await
        .expect("viewer fanout explain succeeds");
    assert_eq!(
        viewer_out.scans.len(),
        64,
        "viewer scans must hit the 64-scan cap"
    );
    assert!(viewer_out.scans.iter().all(|s| s.sql.is_none()));
}

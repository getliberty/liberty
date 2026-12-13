//! `/data/query` pushes to the store what the store can apply: the
//! evaluator asks for the filter, an `order()` by plain paths and the page
//! of a scan of `*`, so an index-ordered Studio list is one exact,
//! `LIMIT`ed statement over HTTP as it is through the store
//! (`explain=true` names each scan's SQL and coverage).

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::lake::{ADMIN, HOST, server, store};

const DOCS: &[&str] = &[
    r#"{"_id": "a1", "_type": "a", "_updatedAt": "2026-01-01T00:00:01Z", "n": 3, "title": "one"}"#,
    r#"{"_id": "a2", "_type": "a", "_updatedAt": "2026-01-01T00:00:03Z", "n": 1, "title": "two"}"#,
    r#"{"_id": "a3", "_type": "a", "_updatedAt": "2026-01-01T00:00:02Z", "n": 2, "title": "three"}"#,
    r#"{"_id": "drafts.a1", "_type": "a", "_updatedAt": "2026-01-01T00:00:09Z", "n": 3, "title": "one*"}"#,
    r#"{"_id": "b1", "_type": "b", "_updatedAt": "2026-01-01T00:00:05Z", "n": 9}"#,
];

#[sqlx::test]
async fn studio_list_is_one_exact_page(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let query = "*%5B_type%20%3D%3D%20%24t%5D%20%7C%20order(_updatedAt%20desc)%20%5B0...2%5D%20%7B_id%2C%20title%7D";
    for (perspective, expected) in [
        (
            "published",
            json!([{"_id": "a2", "title": "two"}, {"_id": "a3", "title": "three"}]),
        ),
        (
            "drafts",
            json!([{"_id": "a1", "title": "one*"}, {"_id": "a2", "title": "two"}]),
        ),
    ] {
        let path = format!(
            "/v2025-02-19/data/query/d1?query={query}&%24t=%22a%22&perspective={perspective}&explain=true"
        );
        let response = server.request("GET", HOST, &path, &[ADMIN]).await;
        assert_eq!(response.status, StatusCode::OK, "{perspective}");
        let body = response.json();
        assert_eq!(body["result"], expected, "{perspective}");
        let explain = body["explain"].as_str().expect("explain is text");
        assert!(
            explain.contains("-- coverage: Exact"),
            "{perspective}: {explain}"
        );
        assert!(explain.contains("LIMIT"), "{perspective}: {explain}");
    }
}

/// `[0]` of an ordered scan is a one-row page too, in the order asked
/// for: the newest `a` is `a2`, not the first by id (`a1`), and the SQL
/// orders by `_updatedAt`.
#[sqlx::test]
async fn first_of_an_ordered_scan_is_one_row(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let path = "/v2025-02-19/data/query/d1?query=*%5B_type%20%3D%3D%20%22a%22%5D%20%7C%20order(_updatedAt%20desc)%5B0%5D._id&perspective=published&explain=true";
    let response = server.request("GET", HOST, path, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["result"], json!("a2"));
    let explain = body["explain"].as_str().expect("explain is text");
    assert!(explain.contains("-- coverage: Exact"), "{explain}");
    let order_by = explain.find("ORDER BY").map(|at| &explain[at..]);
    assert!(
        order_by.is_some_and(|sql| sql.contains("_updatedAt")),
        "{explain}"
    );
}

/// An order no index serves is sorted by the evaluator, not the database
/// (decision 2026-12-04 GROQ pushdown, I4): the filter is pushed, the
/// order and page are not, and the result is the same.
#[sqlx::test]
async fn unindexed_order_is_sorted_by_the_evaluator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let path = "/v2025-02-19/data/query/d1?query=*%5B_type%20%3D%3D%20%22a%22%5D%20%7C%20order(n%20desc)%20%5B0...2%5D._id&perspective=published&explain=true";
    let response = server.request("GET", HOST, path, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["result"], json!(["a1", "a3"]));
    let explain = body["explain"].as_str().expect("explain is text");
    assert!(explain.contains("-- coverage: Filtered"), "{explain}");
    assert!(!explain.contains("LIMIT"), "{explain}");
}

//! Query stage span tests (OBS-5): `evaluate` carries steps and pushdown
//! coverage, and total query child spans stay bounded (`<= 4 + statements`)
//! regardless of document count.

use std::collections::HashSet;
use std::convert::Infallible;

use http::StatusCode;
use liberty_core::telemetry::{AttributeKey, FieldSite};
use liberty_core::{AclMode, DatasetScope};
use liberty_store::DocumentBody;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing::Level;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt as _;

use liberty_testkit::{CapturedSpan, TraceCapture};

use super::capture::observed_server;
use crate::data::lake::HOST;

const ONE_DOC: [&str; 1] = [r#"{"_id":"post-0","_type":"post","title":"alpha"}"#];

fn many_docs(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!(r#"{{"_id":"post-{i:03}","_type":"post","title":"doc-{i}"}}"#))
        .collect()
}

/// Returns all spans rooted under `root_id` (excluding `root_id` itself).
fn descendants(spans: &[CapturedSpan], root_id: u64) -> Vec<&CapturedSpan> {
    let mut in_tree = HashSet::from([root_id]);
    let mut changed = true;
    while changed {
        changed = false;
        for span in spans {
            if let Some(parent) = span.parent_id
                && in_tree.contains(&parent)
                && in_tree.insert(span.id)
            {
                changed = true;
            }
        }
    }
    spans
        .iter()
        .filter(|span| span.id != root_id && in_tree.contains(&span.id))
        .collect()
}

#[sqlx::test]
async fn evaluate_span_carries_steps_and_coverage(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _store, _recorder) = observed_server(pool, &connect, &ONE_DOC).await;
    let capture = TraceCapture::default();
    let subscriber =
        tracing_subscriber::registry().with(capture.clone().with_filter(LevelFilter::DEBUG));
    let _guard = tracing::subscriber::set_default(subscriber);

    let path = "/v2025-02-19/data/query/d1?query=*[_type==%22post%22]|order(_id+asc)[0...5]";
    let response = server.request("GET", HOST, path, &[]).await;
    assert_eq!(response.status, StatusCode::OK);
    server.shutdown().await;

    let spans = capture.spans();
    let request = spans
        .iter()
        .find(|span| span.name == "request")
        .unwrap_or_else(|| panic!("missing request span: {spans:?}"));
    let eval = spans
        .iter()
        .find(|span| span.name == "evaluate")
        .unwrap_or_else(|| panic!("missing evaluate span: {spans:?}"));

    assert_eq!(eval.level, Level::DEBUG);
    assert_eq!(
        eval.parent_id,
        Some(request.id),
        "evaluate must be parented to request: {eval:?}"
    );
    let steps: u64 = eval
        .fields
        .get("liberty.query.steps")
        .unwrap_or_else(|| panic!("missing liberty.query.steps on evaluate span: {eval:?}"))
        .parse()
        .expect("steps must be an integer");
    assert!(steps > 0, "steps must be > 0, got {steps}");
    assert_eq!(
        eval.fields
            .get("liberty.pushdown.coverage")
            .map(String::as_str),
        Some("exact"),
        "expected exact pushdown coverage on evaluate span: {eval:?}"
    );
    for key in eval.fields.keys() {
        assert!(
            AttributeKey::allows_field(key, FieldSite::Span),
            "unlisted field `{key}` on evaluate span"
        );
    }
}

#[sqlx::test]
async fn query_spans_are_bounded(pool: PgPoolOptions, connect: PgConnectOptions) {
    // 1 document in `d1` vs 50 documents in `d2` (both fit in one cursor page
    // of 50 rows, so statement count is identical).
    let (server, store, _) = observed_server(pool, &connect, &ONE_DOC).await;
    let d2 = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    store
        .catalog()
        .create_dataset(&d2, AclMode::Public, None, "admin")
        .await
        .unwrap();
    let handle = store.dataset(&d2).await.unwrap();
    let bodies: Vec<Result<_, Infallible>> = many_docs(50)
        .into_iter()
        .map(|text| Ok(DocumentBody::from_json(text).unwrap()))
        .collect();
    store.import(&handle, bodies, "seed").await.unwrap();

    let capture = TraceCapture::default();
    let subscriber =
        tracing_subscriber::registry().with(capture.clone().with_filter(LevelFilter::DEBUG));
    let _guard = tracing::subscriber::set_default(subscriber);

    let path_small = "/v2025-02-19/data/query/d1?query=*[_type==%22post%22]{_id,title}";
    assert_eq!(
        server.request("GET", HOST, path_small, &[]).await.status,
        StatusCode::OK
    );
    let small_spans = capture.spans();
    let small_req = small_spans
        .iter()
        .find(|s| s.name == "request")
        .expect("missing request span for 1-doc query");
    let small_children = descendants(&small_spans, small_req.id);
    let small_db = small_children
        .iter()
        .filter(|s| s.target == "liberty_store::statement")
        .count();
    let small_stage = small_children
        .iter()
        .filter(|s| s.target != "liberty_store::statement")
        .count();
    assert!(small_db >= 1, "expected DB spans: {small_children:?}");
    assert!(
        (1..=4).contains(&small_stage),
        "expected 1..=4 stage child spans, got {small_stage}: {small_children:?}"
    );
    assert!(
        small_children.len() <= 4 + small_db,
        "child spans ({}) exceeded 4 + {small_db}: {small_children:?}",
        small_children.len()
    );
    for span in &small_children {
        assert_eq!(
            span.level,
            Level::DEBUG,
            "child span must be debug: {span:?}"
        );
    }

    // Run the exact same query against 50 documents in `d2`.
    capture.clear();
    let path_large = "/v2025-02-19/data/query/d2?query=*[_type==%22post%22]{_id,title}";
    let large_resp = server.request("GET", HOST, path_large, &[]).await;
    assert_eq!(large_resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&large_resp.body).unwrap();
    assert_eq!(body["result"].as_array().unwrap().len(), 50);
    server.shutdown().await;

    let large_spans = capture.spans();
    let large_req = large_spans
        .iter()
        .find(|s| s.name == "request")
        .expect("missing request span for 50-doc query");
    let large_children = descendants(&large_spans, large_req.id);
    let large_db = large_children
        .iter()
        .filter(|s| s.target == "liberty_store::statement")
        .count();
    let large_stage = large_children
        .iter()
        .filter(|s| s.target != "liberty_store::statement")
        .count();
    assert_eq!(large_stage, 4, "expected 4 stage spans: {large_children:?}");
    assert_eq!(
        large_stage, small_stage,
        "non-DB stage spans must not grow with document count"
    );
    assert!(
        large_children.len() <= 4 + large_db,
        "50-doc child spans ({}) exceeded 4 + {large_db}: {large_children:?}",
        large_children.len()
    );
    for span in &large_children {
        assert_eq!(
            span.level,
            Level::DEBUG,
            "child span must be debug: {span:?}"
        );
    }
}

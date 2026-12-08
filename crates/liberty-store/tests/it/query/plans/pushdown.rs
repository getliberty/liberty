//! What the planner pushes, what PostgreSQL makes of it (`EXPLAIN`, custom
//! and generic plans) and how many statements a scan costs (deterministic
//! gates), task R2. Results are always checked against pushdown off. The
//! fallbacks, limits and `get` are in `fallback.rs`, `index_ddl` orders in
//! `long_key.rs`.

use std::sync::Arc;

use liberty_core::Perspective;
use liberty_groq::{CompareOp, Constraint, DocumentSource, Residual, Scalar, ScanRequest, Slice};
use liberty_store::{Coverage, ReadAccess};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::dataset::{Fixture, with_source, with_system};
use super::cases::{Case, DOCS, DRAFTS, bulk, compare, full_sort, list, order, outcome, string};

/// `plan` (one of an outcome's plans) uses `index` and never sorts in
/// full.
fn assert_index_order(plan: &str, index: &str) {
    assert!(plan.contains(index), "{plan}");
    assert!(!full_sort(plan), "{plan}");
}

fn assert_timestamp_bound(plan: &str) {
    let index_cond = plan.lines().find(|line| line.contains("Index Cond"));
    assert!(
        index_cond.is_some_and(|line| line.contains("_updatedAt")),
        "{plan}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn pushes_studio_list_shape_exactly(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let request = list(vec![], order("_updatedAt", true));
    let outcome = outcome(&fixture, Case::raw(request)).await;
    assert_eq!(outcome.coverage, Coverage::Exact);
    assert!(outcome.sql.contains("d.type = $2::text"), "{}", outcome.sql);
    let limit = "LIMIT $3::int8 OFFSET $4::int8";
    assert!(outcome.sql.ends_with(limit), "{}", outcome.sql);
    // Gate: the opening batch, the dataset lookup and one SELECT.
    assert_eq!(outcome.statements, 3);
    assert_index_order(&outcome.plan, "documents_type_upd");
    assert_index_order(&outcome.generic_plan, "documents_type_upd");
}

/// Drafts overlay: the presented `_id` tie-break (`base_id`) may need an
/// incremental sort, but the index still supplies the key order.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn pushes_studio_list_in_drafts(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let case = Case {
        perspective: Perspective::Drafts,
        ..Case::raw(list(vec![], order("_updatedAt", true)))
    };
    let outcome = outcome(&fixture, case).await;
    assert_eq!(outcome.coverage, Coverage::Exact);
    assert_eq!(outcome.statements, 3);
    assert_index_order(&outcome.plan, "documents_type_upd");
    assert_index_order(&outcome.generic_plan, "documents_type_upd");
}

/// Recently edited documents across types. The overlay still chooses
/// winners and breaks timestamp ties by the presented id.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn recent_drafts_across_types_use_index_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    // These edits tie ahead of the bulk rows. Raw id order would put
    // "b" before the visible draft of "a".
    fixture
        .insert(&[
            with_system("a", json!({"_type":"post"})),
            with_system("drafts.a", json!({"_type":"post"})),
            with_system("b", json!({"_type":"page"})),
        ])
        .await;
    let request = ScanRequest {
        constraints: vec![compare(&["_updatedAt"], CompareOp::Gt, string("001000"))],
        order: vec![order("_updatedAt", true)],
        slice: Some(Slice { start: 0, end: 20 }),
        ..ScanRequest::everything()
    };
    let case = Case {
        perspective: Perspective::Drafts,
        ..Case::raw(request)
    };
    let outcome = outcome(&fixture, case).await;
    assert_eq!(outcome.coverage, Coverage::Exact);
    assert_eq!(outcome.statements, 3);
    for plan in [&outcome.plan, &outcome.generic_plan] {
        assert_index_order(plan, "documents_upd");
        assert_timestamp_bound(plan);
    }
}

/// Drafts overlay, one type, ordered by the presented `_id` or by scan
/// order (the same): `documents_type_base` reads the type's rows in
/// `base_id` order, so neither plan sorts every visible row (I4).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn drafts_pages_of_one_type_by_id_never_sort(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let by_id = list(vec![], order("_id", false));
    let scan_order = ScanRequest {
        order: Vec::new(),
        ..by_id.clone()
    };
    for request in [by_id, scan_order] {
        let case = Case {
            perspective: Perspective::Drafts,
            ..Case::raw(request)
        };
        let outcome = outcome(&fixture, case).await;
        assert_eq!(outcome.coverage, Coverage::Exact);
        assert_index_order(&outcome.plan, "documents_type_base");
        assert_index_order(&outcome.generic_plan, "documents_type_base");
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn doc_predicate_uses_documents_type_upd(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let newer = compare(&["_updatedAt"], CompareOp::Gt, string("002900"));
    let request = list(vec![newer], order("_updatedAt", true));
    let outcome = outcome(&fixture, Case::raw(request)).await;
    assert_eq!(outcome.coverage, Coverage::Exact);
    for plan in [&outcome.plan, &outcome.generic_plan] {
        assert!(plan.contains("documents_type_upd"), "{plan}");
        assert_timestamp_bound(plan);
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn non_identifier_path_is_not_pushed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let odd = compare(&["a-b"], CompareOp::Eq, Scalar::Number(1.0));
    let request = list(vec![odd], order("_id", false));
    let outcome = outcome(&fixture, Case::raw(request)).await;
    assert_eq!(outcome.coverage, Coverage::Ordered);
    assert!(!outcome.sql.contains("a-b"), "{}", outcome.sql);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn not_over_range_is_not_pushed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let range = compare(&["n"], CompareOp::Lt, Scalar::Number(1500.0));
    let negated = Constraint::Not(Box::new(range));
    let request = list(vec![negated], order("_updatedAt", false));
    let outcome = outcome(&fixture, Case::raw(request)).await;
    assert_eq!(outcome.coverage, Coverage::Ordered);
    assert!(!outcome.sql.contains("NOT"), "{}", outcome.sql);
}

/// Gate (decision 2026-12-04 GROQ pushdown, I4): an order no index reads
/// in order is not pushed, so PostgreSQL never sorts every candidate for
/// a page the evaluator charges only the rows of; the evaluator sorts the
/// filtered rows and charges the sort.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unindexed_order_stays_in_the_evaluator(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let outcome = outcome(&fixture, Case::raw(list(vec![], order("n", true)))).await;
    assert_eq!(outcome.coverage, Coverage::Filtered);
    assert!(!outcome.sql.contains("LIMIT"), "{}", outcome.sql);
    assert!(!outcome.sql.contains("groq_sort_key"), "{}", outcome.sql);
    assert!(!full_sort(&outcome.plan), "{}", outcome.plan);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn slice_not_pushed_with_residual(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let request = ScanRequest {
        residual: Residual::Some,
        ..list(vec![], order("_updatedAt", true))
    };
    let outcome = outcome(&fixture, Case::raw(request.clone())).await;
    assert_eq!(outcome.coverage, Coverage::Ordered);
    assert!(!outcome.sql.contains("LIMIT"), "{}", outcome.sql);
    // Gate: reading only the first 20 rows (as the evaluator does after a
    // residual filter) costs the opening batch, the dataset lookup, DECLARE
    // and one 50-row page.
    let statements = read_first(&fixture, request, 20).await;
    assert_eq!(statements, 4);
}

/// Gate: an unsliced scan streams through a cursor, so stopping early
/// (`*[0...5]` evaluated over a whole scan) reads one page.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unsliced_scan_streams(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let statements = read_first(&fixture, ScanRequest::everything(), 5).await;
    assert_eq!(statements, 4);
}

/// Statements sent to read the first `n` documents of `request`.
async fn read_first(fixture: &Fixture, request: ScanRequest, n: usize) -> u64 {
    let raw = Perspective::Raw;
    with_source(
        &fixture.on,
        &fixture.dataset,
        &raw,
        ReadAccess::All,
        move |s| {
            let scan = s.scan(&request).unwrap();
            let page: Result<Vec<_>, _> = scan.docs.take(n).collect();
            assert_eq!(page.unwrap().len(), n);
            s.statements()
        },
    )
    .await
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sql_injection_in_path_and_values_is_inert(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let evil = "a'); DROP TABLE documents;--";
    let constraints = vec![Constraint::Or(vec![
        compare(&[evil], CompareOp::Eq, string(evil)),
        compare(&["title"], CompareOp::Eq, string(evil)),
        Constraint::IdIn(vec![Arc::from(evil), Arc::from("doc3")]),
    ])];
    let request = list(constraints, order(evil, false));
    let outcome = outcome(&fixture, Case::raw(request)).await;
    assert!(!outcome.sql.contains("DROP"), "{}", outcome.sql);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM documents")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(count, DOCS + DRAFTS);
}

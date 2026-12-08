//! The pushdown fallbacks, the scan limits and `get` (task R2): a planner
//! bug caught by the runtime self-check (sliced and streamed), a pushed
//! statement that fails in the database, a query over the scan limit, and
//! one statement per `get` batch and per page of `->`s.

use std::sync::Arc;

use liberty_core::Perspective;
use liberty_groq::{
    CompareOp, DateTime, DocumentSource, EvalContext, Scalar, ScanRequest, Slice, SourceError,
    evaluate, parse,
};
use liberty_store::{
    Coverage, Fallback, PgSource, PushdownPlanner, ReadAccess, ScanLimitKind, ScanView, SqlPlan,
    SqlPlanner, StoreError,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::dataset::{Fixture, LIMITED_ROWS, open, with_source};
use super::super::pushdown_props::complete;
use super::cases::{Case, DOCS, DRAFTS, bulk, compare, list, order, outcome};

/// A planner bug on purpose: every row in scan order, claimed to be
/// exactly the request (`claim`).
#[derive(Debug)]
struct WrongPlanner(Coverage);

impl PushdownPlanner for WrongPlanner {
    fn plan(&self, _request: &ScanRequest, view: &ScanView) -> SqlPlan {
        let mut plan = SqlPlanner::default().plan(&ScanRequest::everything(), view);
        plan.coverage = self.0;
        plan
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn self_check_failure_falls_back_and_logs(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let case = Case {
        planner: Some(Arc::new(WrongPlanner(Coverage::Exact))),
        ..Case::raw(list(vec![], order("_updatedAt", true)))
    };
    let outcome = outcome(&fixture, case).await;
    // The page (every row, unfiltered) failed the check; the scan re-ran
    // unpushed and the evaluator completed it (checked equal to off).
    assert_eq!(outcome.fallback, Some(Fallback::SelfCheck));
    assert_eq!(outcome.coverage, Coverage::None);
}

/// A streamed scan cannot be re-run once rows were handed out: rows that
/// break the claimed order fail the scan with a typed error.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn streamed_plan_violation_fails_the_scan(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let request = ScanRequest {
        order: vec![order("n", true)],
        ..ScanRequest::everything()
    };
    let raw = Perspective::Raw;
    let source = open(&fixture.on, &fixture.dataset, &raw, ReadAccess::All)
        .await
        .with_planner(Arc::new(WrongPlanner(Coverage::FilteredOrdered)));
    let error = tokio::task::spawn_blocking(move || {
        let mut docs = source.scan(&request).unwrap().docs;
        docs.find_map(Result::err).map(|e| e.to_string())
    })
    .await
    .unwrap();
    let expected = StoreError::PlanViolated(liberty_store::PlanViolation::Unsorted(1));
    assert_eq!(error, Some(expected.to_string()));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn failing_pushed_sql_falls_back_and_closes_open_cursors(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    // Every pushed numeric comparison now fails in the database; the
    // unpushed plan never calls the function.
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION liberty_sql.groq_number(v jsonb) RETURNS float8
         LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'broken on purpose'; END $$",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    let numeric = ScanRequest {
        constraints: vec![compare(&["n"], CompareOp::Gt, Scalar::Number(100.0))],
        ..ScanRequest::everything()
    };
    let reference = numeric.clone();
    let raw = Perspective::Raw;
    let expected = with_source(
        &fixture.off,
        &fixture.dataset,
        &raw,
        ReadAccess::All,
        move |s| complete(s, &reference),
    )
    .await;
    let (actual, fallback, open_scan) = with_source(
        &fixture.on,
        &fixture.dataset,
        &raw,
        ReadAccess::All,
        move |s| {
            // A scan in progress: its cursor is past the first page.
            let everything = ScanRequest::everything();
            let mut open = s.scan(&everything).unwrap().docs;
            assert!(open.next().is_some_and(|doc| doc.is_ok()));
            let actual = complete(s, &numeric);
            let fallback = s.take_explain().pop().and_then(|scan| scan.fallback);
            // The rollback closed the open cursor: reading on fails (it
            // never just ends early).
            let rest: Vec<Result<_, SourceError>> = open.collect();
            (actual, fallback, rest)
        },
    )
    .await;
    assert_eq!(actual, expected);
    assert_eq!(fallback, Some(Fallback::SqlError));
    let read = 1 + open_scan.iter().filter(|doc| doc.is_ok()).count();
    assert!(read < usize::try_from(DOCS + DRAFTS).unwrap(), "{read}");
    assert!(open_scan.last().is_some_and(Result::is_err));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_query_over_the_scan_limit_fails_typed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let raw = Perspective::Raw;
    let error = with_source(
        &fixture.limited,
        &fixture.dataset,
        &raw,
        ReadAccess::All,
        |s| {
            let mut scan = s.scan(&ScanRequest::everything()).unwrap();
            scan.docs.find_map(Result::err).map(|e| e.to_string())
        },
    )
    .await;
    let expected = StoreError::ScanTooLarge {
        kind: ScanLimitKind::Rows,
        limit: LIMITED_ROWS,
    };
    assert_eq!(error, Some(expected.to_string()));
}

/// A pushed slice far longer than the data (`[0...100000000]`) is read
/// page by page, so the row limit stops it after two pages (the opening
/// batch, the dataset lookup, DECLARE, 50 rows, 200 rows: 250 of the 3,300
/// rows), never after loading it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_huge_slice_fails_fast_at_the_scan_limit(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let request = ScanRequest {
        order: vec![order("_id", false)],
        slice: Some(Slice {
            start: 0,
            end: 100_000_000,
        }),
        ..ScanRequest::everything()
    };
    let raw = Perspective::Raw;
    let (error, statements) = with_source(
        &fixture.limited,
        &fixture.dataset,
        &raw,
        ReadAccess::All,
        move |s| {
            let error = s.scan(&request).err().map(|e| e.to_string());
            (error, s.statements())
        },
    )
    .await;
    let expected = StoreError::ScanTooLarge {
        kind: ScanLimitKind::Rows,
        limit: LIMITED_ROWS,
    };
    assert_eq!(error, Some(expected.to_string()));
    // The opening batch, the dataset lookup, DECLARE and two pages.
    assert_eq!(statements, 5);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn get_is_one_statement_per_batch(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let (found, statements) = with_source(
        &fixture.on,
        &fixture.dataset,
        &Perspective::Drafts,
        ReadAccess::All,
        |source: &PgSource| {
            let found = source.get(&["doc2", "nope", "doc1", "doc2"]).unwrap();
            (found, source.statements())
        },
    )
    .await;
    let ids: Vec<Option<String>> = found
        .iter()
        .map(|doc| {
            doc.as_ref()
                .map(|d| d.to_json()["_id"].as_str().unwrap().to_owned())
        })
        .collect();
    let some = |id: &str| Some(id.to_owned());
    assert_eq!(ids, [some("doc2"), None, some("doc1"), some("doc2")]);
    // The opening batch, the dataset lookup and one lookup of all ids.
    assert_eq!(statements, 3);
}

/// Gate (audit row `store/deref-roundtrip-per-ref`): a page of 20 posts
/// whose projection dereferences two fields of each is one lookup
/// statement for all 40 references, not one per reference.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_page_of_derefs_is_one_lookup(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    sqlx::query(
        "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         SELECT $1, 'post' || g, 'post', 'r1', b::text, liberty_sql.shadow(b::jsonb), now(), now()
         FROM generate_series(1, 20) AS g,
         LATERAL json_build_object('_id', 'post' || g, '_type', 'post', '_rev', 'r1',
           '_createdAt', '2026-01-01T00:00:00Z', '_updatedAt', '2026-01-01T00:00:00Z',
           'author', json_build_object('_ref', 'doc' || g),
           'editor', json_build_object('_ref', 'doc' || (g % 3 + 1))) b",
    )
    .bind(fixture.dataset.id)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let query = parse(r#"*[_type == "post"][0...20]{"a": author->n, "e": editor->_id}"#).unwrap();
    let (result, statements) = with_source(
        &fixture.on,
        &fixture.dataset,
        &Perspective::Published,
        ReadAccess::All,
        move |source: &PgSource| {
            let cx = EvalContext::new(DateTime::EPOCH);
            let result = evaluate(&query, source, &cx).unwrap();
            (result.to_json(), source.statements())
        },
    )
    .await;
    let posts = result.as_array().unwrap();
    assert_eq!(posts.len(), 20, "{result}");
    assert!(posts.iter().all(|p| p["a"].is_i64()), "{result}");
    // The opening batch, the dataset lookup, the page and one lookup.
    assert_eq!(statements, 4, "{result}");
}

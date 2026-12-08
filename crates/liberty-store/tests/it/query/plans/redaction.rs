//! The pushdown fallbacks leave no query or document content in telemetry
//! (security; plan `2026-12-04-observability` §5): a pushed statement
//! carries the client's attribute names (`d.doc -> '<key>'`) and a failing
//! one's database message can quote a stored value, so the events that
//! report a fallback or a broken plan name the statement summary, the
//! coverage, the fallback and the SQLSTATE only. A canary in an attribute
//! name and in a stored value is sought in every captured span and event.

use std::sync::Arc;

use liberty_core::Perspective;
use liberty_groq::{CompareOp, DocumentSource as _, Scalar, ScanRequest, Slice};
use liberty_store::{
    Coverage, Fallback, PgSource, PushdownPlanner, ReadAccess, ScanView, SqlPlan, SqlPlanner,
};
use liberty_testkit::{CapturedEvent, TraceCapture};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing::Level;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt as _;

use super::super::dataset::{Fixture, open, with_source, with_system};
use super::cases::{compare, order};

/// An attribute name and a stored value no telemetry may carry.
const CANARY: &str = "cnry7Qx9Zp4Lw2Vt";

/// Captures every `liberty*` span and event at TRACE (and everyone else's
/// at INFO) process-wide, so the blocking threads scans run on are seen;
/// nextest runs each test in its own process.
fn capture() -> TraceCapture {
    let capture = TraceCapture::default();
    let filter = Targets::new()
        .with_default(Level::INFO)
        .with_target("liberty", Level::TRACE);
    let subscriber = tracing_subscriber::registry().with(capture.clone().with_filter(filter));
    tracing::subscriber::set_global_default(subscriber)
        .expect("the test installs the only process-wide subscriber (run it under nextest)");
    capture
}

/// The captured `liberty_store` event whose message is `message`, after
/// checking that no span or event carries the canary.
fn event(capture: &TraceCapture, message: &str) -> CapturedEvent {
    let lower = CANARY.to_lowercase();
    for text in capture
        .spans()
        .iter()
        .map(|span| format!("{}: {:?}", span.name, span.fields))
        .chain(
            capture
                .events()
                .iter()
                .map(|event| format!("{:?}", event.fields)),
        )
    {
        assert!(
            !text.to_lowercase().contains(&lower),
            "the canary reached telemetry: {text}"
        );
    }
    let events = capture.events();
    let found = events
        .iter()
        .find(|event| event.fields.get("message").is_some_and(|m| m == message));
    found
        .cloned()
        .unwrap_or_else(|| panic!("no event {message:?} in {events:?}"))
}

/// A fixture of two documents with the canary as an attribute name and in
/// its values: `a` (`n` 1) and `b` (`n` 0).
async fn fixture(pool: PgPoolOptions, connect: PgConnectOptions) -> Fixture {
    let fixture = Fixture::new(pool, connect).await;
    let doc = |n: u32, suffix: &str| {
        let mut doc = json!({"_type": "t", "n": n});
        doc[CANARY] = json!(format!("{CANARY}-{suffix}"));
        doc
    };
    fixture
        .insert(&[
            with_system("a", doc(1, "value")),
            with_system("b", doc(0, "a")),
        ])
        .await;
    fixture
}

/// Runs `f` on a blocking thread with a source of the fixture whose
/// planner is `planner`.
async fn with_planner<R: Send + 'static>(
    fixture: &Fixture,
    planner: CanaryPlanner,
    f: impl FnOnce(&PgSource) -> R + Send + 'static,
) -> R {
    let source = open(
        &fixture.on,
        &fixture.dataset,
        &Perspective::Raw,
        ReadAccess::All,
    )
    .await
    .with_planner(Arc::new(planner));
    tokio::task::spawn_blocking(move || f(&source))
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_failing_pushed_scan_reports_no_sql_or_values(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = fixture(pool, connect).await;
    // The pushed comparison fails, quoting the stored value; the unpushed
    // plan never calls the function.
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION liberty_sql.groq_number(v jsonb) RETURNS float8
         LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'broken on purpose: %', v; END $$",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    let capture = capture();
    let request = ScanRequest {
        constraints: vec![compare(&[CANARY], CompareOp::Gt, Scalar::Number(0.0))],
        ..ScanRequest::everything()
    };
    let fallback = with_source(
        &fixture.on,
        &fixture.dataset,
        &Perspective::Raw,
        ReadAccess::All,
        move |s| {
            drop(s.scan(&request).unwrap().docs.collect::<Vec<_>>());
            s.take_explain().pop().and_then(|scan| scan.fallback)
        },
    )
    .await;
    assert_eq!(fallback, Some(Fallback::SqlError));
    let event = event(&capture, "pushed scan failed; re-running it unpushed");
    assert_eq!(
        event.fields.get("error.type").map(String::as_str),
        Some("P0001"),
        "{event:?}"
    );
    assert_eq!(
        event
            .fields
            .get("liberty.pushdown.fallback")
            .map(String::as_str),
        Some("sql_error")
    );
    assert!(event.fields.contains_key("db.query.summary"), "{event:?}");
}

/// A planner bug on purpose: every row with a canary attribute, in id
/// order, claimed to be exactly the request (`claim`).
#[derive(Debug)]
struct CanaryPlanner(Coverage);

impl PushdownPlanner for CanaryPlanner {
    fn plan(&self, request: &ScanRequest, view: &ScanView) -> SqlPlan {
        let wrong = ScanRequest {
            constraints: vec![compare(&[CANARY], CompareOp::Gt, Scalar::String("".into()))],
            slice: request.slice,
            ..ScanRequest::everything()
        };
        let mut plan = SqlPlanner::default().plan(&wrong, view);
        plan.coverage = self.0;
        plan
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_failed_self_check_reports_no_sql(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = fixture(pool, connect).await;
    let capture = capture();
    let request = ScanRequest {
        constraints: vec![compare(
            &["_type"],
            CompareOp::Eq,
            Scalar::String("other".into()),
        )],
        slice: Some(Slice { start: 0, end: 10 }),
        ..ScanRequest::everything()
    };
    let fallback = with_planner(&fixture, CanaryPlanner(Coverage::Exact), move |s| {
        drop(s.scan(&request).unwrap().docs.collect::<Vec<_>>());
        s.take_explain().pop().and_then(|scan| scan.fallback)
    })
    .await;
    assert_eq!(fallback, Some(Fallback::SelfCheck));
    let event = event(
        &capture,
        "sliced page failed the self-check; re-running it unpushed",
    );
    assert_eq!(
        event
            .fields
            .get("liberty.pushdown.coverage")
            .map(String::as_str),
        Some("exact")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_broken_streamed_plan_reports_no_sql(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = fixture(pool, connect).await;
    let capture = capture();
    // `n` ascending is `b`, `a`; the id order hands out `a`, `b`.
    let request = ScanRequest {
        order: vec![order("n", false)],
        ..ScanRequest::everything()
    };
    let failed = with_planner(
        &fixture,
        CanaryPlanner(Coverage::FilteredOrdered),
        move |s| {
            let docs: Vec<_> = s.scan(&request).unwrap().docs.collect();
            docs.iter().any(Result::is_err)
        },
    )
    .await;
    assert!(failed, "the broken order fails the scan");
    let event = event(&capture, "streamed scan broke its plan");
    assert!(event.fields.contains_key("db.query.summary"), "{event:?}");
}

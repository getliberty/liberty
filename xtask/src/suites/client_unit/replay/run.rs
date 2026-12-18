//! Replaying a plan against a fresh in-process Liberty and judging every
//! request. Tests run concurrently (each in its own scratch projects, so
//! the order between them cannot change a verdict); a test's requests run
//! in order.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use camino::Utf8Path;
use liberty_wire::hosts::LOCAL_API_SUFFIX;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::plan::{Group, Plan, Request};
use super::send::Sender;
use super::verdict::{Answer, AnswerBody, NotComparable, Verdict, comparable, judge};
use crate::harness::{self, Capture, ServerSpec, Traceparent};
use crate::report::{CaseId, CaseResult, CaseTiming, Outcome};
use crate::suites::client_unit::record::canned::{Canned, CannedBody};
use crate::suites::client_unit::record::fixture::Fixture;
use crate::suites::client_unit::route::Kind;

/// Tests replayed at once.
const CONCURRENT_TESTS: usize = 8;

/// The crate a failing case most likely points at.
const HINT_CRATE: &str = "liberty-api";

/// What a replay produced.
#[derive(Default)]
pub(in crate::suites::client_unit) struct Replayed {
    /// One per request, sorted by id.
    pub(in crate::suites::client_unit) results: Vec<CaseResult>,
    /// One per request, sorted by id.
    pub(in crate::suites::client_unit) timings: Vec<CaseTiming>,
    /// The requests whose canned answer was not compared, and why.
    pub(in crate::suites::client_unit) not_compared: Vec<(CaseId, NotComparable)>,
}

/// Replays `plan` against a server over a new database of the test
/// Postgres of the checkout at `root`.
pub(in crate::suites::client_unit) fn replay(
    root: &Utf8Path,
    plan: Plan,
) -> anyhow::Result<Replayed> {
    let runtime = tokio::runtime::Runtime::new().context("starting the Tokio runtime")?;
    runtime.block_on(async {
        let spec = ServerSpec::client(
            &[LOCAL_API_SUFFIX],
            &plan.catalog,
            harness::Authentication::DevToken,
        );
        let server = harness::start(root, spec).await?;
        let sender = Sender::new(server.addr, &server.token);
        let capture = server.capture;
        let answered = run_groups(&sender, capture, plan.groups).await;
        Ok(judged(server.stop_after(answered).await?, capture))
    })
}

/// One request, how the server answered it and the trace it was sent under.
struct Exchange {
    request: Request,
    answer: Answer,
    elapsed: Duration,
    trace: Traceparent,
}

/// Judges every answer. Run after the server stopped: every span has ended,
/// so a failed request's trace is whole.
fn judged(answered: Vec<Exchange>, capture: &Capture) -> Replayed {
    let mut not_compared: Vec<(CaseId, NotComparable)> = answered
        .iter()
        .filter_map(|exchange| {
            comparable(&exchange.request.fixture.canned)
                .err()
                .map(|why| (exchange.request.fixture.id.clone(), why))
        })
        .collect();
    not_compared.sort();
    let (mut results, mut timings): (Vec<CaseResult>, Vec<CaseTiming>) = answered
        .into_iter()
        .map(|exchange| {
            let Exchange {
                request,
                answer,
                elapsed,
                trace,
            } = exchange;
            let timing = CaseTiming::new(request.fixture.id.clone(), elapsed);
            let mut result = result(&request.fixture, request.kind, &answer);
            result.trace = capture.finish(&trace, &result.id, result.outcome.is_pass());
            (result, timing)
        })
        .unzip();
    results.sort_by(|a, b| a.id.cmp(&b.id));
    timings.sort_by(|a, b| a.id.cmp(&b.id));
    Replayed {
        results,
        timings,
        not_compared,
    }
}

async fn run_groups(
    sender: &Sender,
    capture: &'static Capture,
    groups: Vec<Group>,
) -> anyhow::Result<Vec<Exchange>> {
    let permits = Arc::new(Semaphore::new(CONCURRENT_TESTS));
    let mut tasks = JoinSet::new();
    for group in groups {
        let sender = sender.clone();
        let permits = Arc::clone(&permits);
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await?;
            let mut answered = Vec::with_capacity(group.len());
            for request in group {
                let trace = capture.begin();
                let started = Instant::now();
                let answer = sender.send(&request, &trace).await;
                let elapsed = started.elapsed();
                answered.push(Exchange {
                    request,
                    answer,
                    elapsed,
                    trace,
                });
            }
            anyhow::Ok(answered)
        });
    }
    let mut all = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        all.extend(joined.context("a replay task panicked")??);
    }
    Ok(all)
}

fn result(fixture: &Fixture, kind: Kind, answer: &Answer) -> CaseResult {
    let outcome = match judge(kind, &fixture.canned, answer) {
        Verdict::Accepted => Outcome::Pass,
        Verdict::Rejected(diff) => Outcome::Fail {
            expected: Some(canned_json(&fixture.canned)),
            actual: Some(answer_json(answer)),
            diff,
        },
    };
    // Sorted: one display per shape, whatever order the client used.
    let query = if fixture.query.is_empty() {
        String::new()
    } else {
        let pairs = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&fixture.query)
            .finish();
        format!("?{pairs}")
    };
    CaseResult {
        input: Some(format!("{} {}{query}", fixture.method, fixture.path)),
        hint_crate: Some(HINT_CRATE.to_owned()),
        ..CaseResult::new(fixture.id.clone(), fixture.test.clone(), outcome)
    }
}

fn canned_json(canned: &Canned) -> serde_json::Value {
    match canned {
        Canned::Status { status, body } => {
            let body = match body {
                CannedBody::Empty => json!(null),
                CannedBody::Typed(kind) => json!({ "error_type": kind }),
                CannedBody::Boom => json!("boom"),
                CannedBody::Message => json!("message"),
                CannedBody::Unshaped => json!("unshaped"),
            };
            json!({ "canned_status": status, "canned_body": body })
        }
        Canned::Contradicted { status } => {
            json!({ "canned_status": status, "canned": "contradicted by a 2xx twin" })
        }
        Canned::TransportError => json!({ "canned": "transport error" }),
        Canned::Unknown => json!({ "canned": "unknown" }),
    }
}

fn answer_json(answer: &Answer) -> serde_json::Value {
    match answer {
        Answer::Status { status, body } => {
            let body = match body {
                AnswerBody::Typed(typed) => {
                    json!({ "error_type": typed.kind, "item_types": typed.items })
                }
                AnswerBody::Named => json!("named"),
                AnswerBody::Generic => json!(null),
            };
            json!({ "status": status, "body": body })
        }
        Answer::None(why) => json!({ "no_response": why }),
    }
}

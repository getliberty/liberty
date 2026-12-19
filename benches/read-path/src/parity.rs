//! Parity before timing: a fast wrong answer is not a result. Two checks,
//! both hard failures, on a dataset small enough to read unpushed:
//!
//! 1. the store request of every query (`Plan`, pushed down) returns what
//!    the GROQ evaluator returns over the unpushed store (pushdown off), so
//!    the timings measure the right query and pushdown changes nothing;
//! 2. the HTTP body equals the evaluator's result.
//!
//! An empty answer fails check 1: two empty pages agree whatever the plan.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use storage_spike::generate::Layout;

use crate::direct::Direct;
use crate::http::Http;
use crate::workloads::{Request, WORKLOADS, draw};

const SEED: u64 = 0x5eed_0006;

fn describe(request: &Request) -> String {
    match request {
        Request::Doc { id } => format!("doc {id}"),
        Request::Query {
            text,
            perspective,
            params,
            ..
        } => format!("{text} [{perspective}] {params:?}"),
    }
}

fn fail(what: &str, workload: &str, request: &Request, left: &Value, right: &Value) -> Result<()> {
    bail!(
        "PARITY FAILURE: {what} for {workload} ({}): {} bytes vs {} bytes",
        describe(request),
        left.to_string().len(),
        right.to_string().len()
    )
}

/// An answer that compares equal whatever the store did: no document.
fn empty(answer: &Value) -> bool {
    answer.is_null() || answer.as_array().is_some_and(Vec::is_empty)
}

/// The store request, with pushdown, equals the GROQ query evaluated over
/// the unpushed store (pushdown off: every document, the evaluator does the
/// rest): the correctness reference. Returns the requests compared.
pub(crate) async fn pushed_equals_reference(
    on: &Direct,
    off: &Direct,
    data: &Layout,
    samples: usize,
) -> Result<usize> {
    let mut compared = 0;
    for workload in WORKLOADS.iter().filter(|w| !w.is_doc()) {
        for request in draw(workload, data, SEED, samples)? {
            let (pushed, reference) = (
                on.run(&request).await?.json,
                off.evaluate(&request).await?.json,
            );
            if empty(&reference) {
                bail!(
                    "PARITY FAILURE: {} ({}) has an empty answer on the parity dataset, \
                     so the comparison proves nothing; draw it from what the dataset holds",
                    workload.id,
                    describe(&request)
                );
            }
            if pushed != reference {
                fail(
                    "the pushed store request differs from the query over the unpushed store",
                    workload.id,
                    &request,
                    &pushed,
                    &reference,
                )?;
            }
            compared += 1;
        }
    }
    Ok(compared)
}

/// The HTTP response carries the evaluator's result. Returns the requests
/// compared.
pub(crate) async fn http_equals_evaluator(
    http: &Http,
    direct: &Direct,
    data: &Layout,
    samples: usize,
) -> Result<usize> {
    let mut compared = 0;
    for workload in &WORKLOADS {
        for request in draw(workload, data, SEED, samples)? {
            let body: Value = serde_json::from_slice(&http.get(&request).await?)
                .context("the response is not JSON")?;
            let key = match request {
                Request::Doc { .. } => "documents",
                Request::Query { .. } => "result",
            };
            let over_http = body
                .get(key)
                .with_context(|| format!("no {key:?} in the response to {}", describe(&request)))?;
            let expected = direct.evaluate(&request).await?.json;
            if *over_http != expected {
                fail(
                    "HTTP and the evaluator disagree",
                    workload.id,
                    &request,
                    over_http,
                    &expected,
                )?;
            }
            compared += 1;
        }
    }
    Ok(compared)
}

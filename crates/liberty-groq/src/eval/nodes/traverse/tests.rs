//! Work-count tests: streamed traversals stop the scan as soon as they
//! have their elements.

use serde_json::json;

use crate::eval::{Budget, EvalContext, Evaluator, Scope};
use crate::lower::bind;
use crate::source::MemorySource;
use crate::value::{DateTime, Value};
use crate::{Error, parse};

const DOCUMENTS: usize = 10_000;

fn numbered() -> MemorySource {
    MemorySource::new(
        (0..DOCUMENTS)
            .map(|i| Value::from(json!({"_id": format!("d{i}"), "n": i})))
            .collect(),
    )
}

/// The result of `query` and the budget steps it took.
fn steps(query: &str, source: &MemorySource) -> (Result<Value, Error>, u64) {
    let query = parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let cx = EvalContext::new(DateTime::EPOCH);
    let mut budget = Budget::new(cx.limits);
    let bound = bind(query.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
    let mut evaluator = Evaluator::with_params(source, &cx, budget, &bound.params);
    let result = evaluator.eval(&bound.ir.root, &Scope::root(&Value::Null));
    (result, evaluator.steps())
}

#[test]
fn element_access_stops_the_scan_at_the_element() {
    let source = numbered();
    let (all, full) = steps("*[n >= 0]", &source);
    assert!(matches!(all, Ok(Value::Array(ref items)) if items.len() == DOCUMENTS));
    let per_document = full / DOCUMENTS as u64;
    assert!(per_document >= 3, "{full} steps for {DOCUMENTS} documents");

    let (first, early) = steps("*[n >= 0][0]._id", &source);
    assert_eq!(first.ok(), Some(Value::from("d0")));
    assert!(
        early <= 3 * per_document,
        "{early} steps for the first match"
    );

    let (tenth, early) = steps("*[n >= 0][9]._id", &source);
    assert_eq!(tenth.ok(), Some(Value::from("d9")));
    assert!(
        early <= 11 * per_document,
        "{early} steps for the tenth match"
    );
}

#[test]
fn slices_and_maps_stop_the_scan_at_their_end() {
    let source = numbered();
    let (slice, early) = steps("*[n >= 0][2...4]._id", &source);
    assert_eq!(slice.map(|v| v.to_json()).ok(), Some(json!(["d2", "d3"])));
    assert!(early < 60, "{early} steps for a four-document prefix");
    let (mapped, early) = steps("*{_id}[1]._id", &source);
    assert_eq!(mapped.ok(), Some(Value::from("d1")));
    assert!(early < 40, "{early} steps for a two-document prefix");
    // A negative bound needs the length: the whole scan.
    let (last, late) = steps("*[-1]._id", &source);
    assert_eq!(last.ok(), Some(Value::from(format!("d{}", DOCUMENTS - 1))));
    assert!(late > DOCUMENTS as u64, "{late} steps");
}

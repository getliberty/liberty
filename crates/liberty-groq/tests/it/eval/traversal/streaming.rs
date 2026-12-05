//! Streaming and early exit, counted in budget steps.

use liberty_groq::{Error, LimitExceeded, MemorySource, Value};
use serde_json::json;

use crate::harness::Run;

fn numbered(n: usize) -> MemorySource {
    MemorySource::new(
        (0..n)
            .map(|i| Value::from(json!({"_id": format!("d{i}"), "n": i})))
            .collect(),
    )
}

fn limited(query: &str, source: &MemorySource, max_steps: u64) -> Result<Value, Error> {
    let mut setup = Run::default();
    setup.cx.limits.max_steps = max_steps;
    setup.value(query, source)
}

fn exceeds_steps(result: &Result<Value, Error>) -> bool {
    matches!(result, Err(Error::Limit(LimitExceeded::Steps { .. })))
}

#[test]
fn streams_stop_early() {
    let docs = numbered(10_000);
    // Filtering all 10k documents costs more than 30k steps; stopping at the
    // match in the middle costs less.
    assert!(exceeds_steps(&limited("*[n >= 0]", &docs, 30_000)));
    let first = limited("*[n >= 0][0]._id", &docs, 100);
    assert_eq!(first.ok(), Some(Value::from("d0")));
    let middle = limited("*[n >= 5000][0]._id", &docs, 30_000);
    assert_eq!(middle.ok(), Some(Value::from("d5000")));
    let slice = limited("*[n >= 0][2...4]._id", &docs, 100).map(|v| v.to_json());
    assert_eq!(slice.ok(), Some(json!(["d2", "d3"])));
    let mapped = limited("*{_id}[1]._id", &docs, 100);
    assert_eq!(mapped.ok(), Some(Value::from("d1")));
}

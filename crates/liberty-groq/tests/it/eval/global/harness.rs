//! Fixtures for the global tests: a fixed `now()` and a signed-in caller.

use std::sync::Arc;

use liberty_groq::{DateTime, Error, MemorySource, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

pub(super) const NOW: &str = "2024-01-02T03:04:05Z";

/// The defaults at [`NOW`], with identity `me`.
pub(super) fn setup() -> Run {
    let mut run = Run::default();
    run.cx.now = DateTime::parse(NOW).unwrap_or_else(|| panic!("{NOW} parses"));
    run.cx.identity = Some(Arc::from("me"));
    run
}

pub(super) fn eval(query: &str) -> Json {
    setup().eval(query, &MemorySource::default())
}

pub(super) fn documents(n: usize) -> MemorySource {
    MemorySource::new(
        (0..n)
            .map(|i| Value::from(json!({"_id": format!("doc{i}")})))
            .collect(),
    )
}

/// Evaluates `query` over `n` documents with at most `max_steps` steps.
pub(super) fn with_steps(query: &str, n: usize, max_steps: u64) -> Result<Json, Error> {
    let mut run = setup();
    run.cx.limits.max_steps = max_steps;
    run.json(query, &documents(n))
}

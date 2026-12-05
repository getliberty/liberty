//! What the cache tests share: caches, contexts, documents, and `both`,
//! a query through the cache next to a fresh compile.

use std::sync::Arc;

use liberty_core::{Limits, ProjectId, QueryCacheLimits};
use liberty_groq::{
    DateTime, EvalContext, EvalReport, MemorySource, ParseOptions, Query, QueryCache, Value,
    evaluate_reported, parse_in,
};
use serde_json::json;

/// A cache large enough that nothing is evicted.
pub(super) fn roomy() -> QueryCache {
    QueryCache::new(QueryCacheLimits {
        bytes: 64 << 20,
        max_entry_bytes: 1 << 20,
    })
}

/// The project the tests keep their queries for.
pub(super) fn project() -> ProjectId {
    "p1".parse().unwrap()
}

/// A context with the default limits, no deadline and `params`.
pub(super) fn context(params: serde_json::Value) -> EvalContext {
    let mut cx = EvalContext::new(DateTime::EPOCH);
    if let serde_json::Value::Object(params) = params {
        cx.params = params;
    }
    cx
}

/// Posts and authors: what the evaluated queries read.
fn documents() -> MemorySource {
    MemorySource::new(
        (0..12)
            .map(|i| {
                Value::from(json!({
                    "_id": format!("doc-{i}"),
                    "_type": if i % 3 == 0 { "author" } else { "post" },
                    "title": format!("title {i}"),
                    "rank": i,
                    "author": {"_type": "reference", "_ref": "doc-0"},
                }))
            })
            .collect(),
    )
}

/// `query` evaluated over [`documents`] with `cx`: its value and report.
pub(super) fn run(query: &Query, cx: &EvalContext) -> (Value, EvalReport) {
    evaluate_reported(query, &documents(), cx).unwrap_or_else(|e| panic!("{e}"))
}

/// `text` compiled through `cache`, and compiled afresh by `parse_in`.
pub(super) fn both(cache: &QueryCache, text: &str, cx: &EvalContext) -> (Arc<Query>, Query) {
    let options = ParseOptions::default();
    let kept = cache
        .compile(&project(), text, &options, cx)
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    let fresh = parse_in(text, &options, cx).unwrap_or_else(|e| panic!("{text}: {e}"));
    (kept, fresh)
}

/// The default limits, for tests that change one field.
pub(super) const DEFAULT: Limits = Limits::DEFAULT;

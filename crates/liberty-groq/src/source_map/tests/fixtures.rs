//! Shared fixtures and helpers for `source_map` unit tests.

use serde_json::{Value as Json, json};

use crate::source_map::{SourceMap, SourceMapMapping, SourceMapMode, SourceMapSource};
use crate::{DateTime, EvalContext, MemorySource, Value, evaluate_with_source_map, parse};

pub(super) const ORACLE_QUERY: &str = r#"*[_id == "s1"][0]{title, "texts": body[].text, "second": body[_key == "k2"][0].text, tags, "name": author.name}"#;

pub(super) fn eval(
    docs: &[Json],
    query: &str,
    params: &[(&str, Json)],
    mode: SourceMapMode,
) -> (Json, SourceMap) {
    let parsed = parse(query).unwrap_or_else(|e| panic!("parse {query}: {e}"));
    let source = MemorySource::new(docs.iter().map(Value::from).collect());
    let mut cx = EvalContext::new(DateTime::EPOCH);
    for (k, v) in params {
        cx.params.insert((*k).to_owned(), v.clone());
    }
    let (val, map) = evaluate_with_source_map(&parsed, &source, &cx, mode)
        .unwrap_or_else(|e| panic!("eval {query}: {e}"));
    (val.to_json(), map)
}

pub(super) fn mapping(document: usize, path: usize) -> SourceMapMapping {
    SourceMapMapping {
        source: SourceMapSource::DocumentValue { document, path },
    }
}

pub(super) fn oracle_doc() -> Json {
    json!({
        "_id": "s1",
        "_type": "post",
        "title": "T",
        "body": [
            {"_key": "k1", "_type": "block", "text": "a"},
            {"_key": "k2", "_type": "block", "text": "b"}
        ],
        "tags": ["x", "y"],
        "author": {"name": "N"}
    })
}

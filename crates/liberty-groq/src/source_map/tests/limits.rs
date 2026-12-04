//! Budget, memory, DAG OOM resistance and wide-object scaling tests.

use serde_json::{Value as Json, json};

use super::{ORACLE_QUERY, eval, oracle_doc};
use crate::source_map::{SourceMapMode, SourceMapSource};
use crate::{DateTime, EvalContext, MemorySource, Value, evaluate_with_source_map, parse};

/// Chained `{a: @, b: @}` DAG hits the evaluation limit cleanly instead of
/// exponential cloning / OOM.
#[test]
fn dag_duplication_hits_budget_limit_instead_of_ooming() {
    let mut query = String::from(r#"*[_id == "s1"][0]"#);
    for _ in 0..24 {
        query.push_str(r#"{"a": @, "b": @}"#);
    }
    let parsed = parse(&query).unwrap();
    let source = MemorySource::new(vec![Value::from(oracle_doc())]);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.max_steps = 5_000;
    cx.limits.memory.output = 32_768;
    let err = evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
        .expect_err("2^24 DAG must fail with a budget limit");
    assert!(matches!(err, crate::Error::Limit(_)), "got {err:?}");
}

/// Tight `memory.output` byte budget rejects oversized source maps cleanly
/// even when the plain result itself fits within the budget.
#[test]
fn source_map_bytes_respect_output_memory_limit() {
    let parsed = parse(ORACLE_QUERY).unwrap();
    let source = MemorySource::new(vec![Value::from(oracle_doc())]);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.memory.output = 2_000;
    assert!(
        crate::evaluate(&parsed, &source, &cx).is_ok(),
        "plain evaluation must fit within 2000 bytes"
    );
    let err = evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
        .expect_err("tight output byte budget must reject source map allocation");
    assert!(
        matches!(
            err,
            crate::Error::Limit(crate::LimitExceeded::OutputBytes { .. })
        ),
        "got {err:?}"
    );
}

/// `eval_shared` respects `QueryLimits::memory.cache` and still charges reuse.
#[test]
fn shared_subquery_cache_respects_cache_allowance() {
    let docs = vec![
        Value::from(oracle_doc()),
        Value::from(json!({"_id": "s2", "_type": "post", "title": "U"})),
    ];
    let source = MemorySource::new(docs);
    let parsed = parse(r#"*[_type == "post"]{_id, "first": *[_id == "s1"][0].title}"#).unwrap();
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.memory.cache = 0;
    let (val, map) =
        evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
            .expect("zero cache allowance must fall back to unshared evaluation");
    assert_eq!(
        val.to_json(),
        json!([{"_id": "s1", "first": "T"}, {"_id": "s2", "first": "T"}])
    );
    let m = &map.mappings["$[1]['first']"];
    let SourceMapSource::DocumentValue { document, path } = m.source;
    assert_eq!(map.documents[document].id, "s1");
    assert_eq!(map.paths[path], "$['title']");
}

/// Wide object projection + splat runs in `O(K)` and preserves all fields.
#[test]
fn wide_projection_and_splat_preserve_all_fields() {
    let mut obj = serde_json::Map::new();
    obj.insert("_id".into(), json!("wide-1"));
    obj.insert("_type".into(), json!("wide"));
    for i in 0..400 {
        obj.insert(format!("f{i}"), json!(format!("v{i}")));
    }
    let (_, map) = eval(
        &[Json::Object(obj)],
        r#"*[_id == "wide-1"][0]{..., "extra": f0}"#,
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    assert_eq!(map.documents.len(), 1);
    assert!(map.mappings.contains_key("$['f399']"));
    let extra = &map.mappings["$['extra']"];
    let SourceMapSource::DocumentValue { path, .. } = extra.source;
    assert_eq!(map.paths[path], "$['f0']");
}

/// Round 2 Fix 1: slicing a newly constructed array of built strings must NOT
/// release the surviving strings' byte charges from `QueryLimits::memory.output`.
#[test]
fn sliced_built_strings_cannot_bypass_output_byte_budget() {
    let mut items = Vec::with_capacity(10);
    for i in 0..10 {
        items.push(format!("([title + $p + \"{i}\"])[0..1]"));
    }
    let query = format!(r#"*[_id == "s1"][0]{{ "out": [{}] }}"#, items.join(", "));
    let parsed = parse(&query).unwrap();
    let source = MemorySource::new(vec![Value::from(oracle_doc())]);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.insert("p".into(), json!("x".repeat(3_000)));
    cx.limits.memory.output = 15_000;

    let plain_err = crate::evaluate(&parsed, &source, &cx)
        .expect_err("plain evaluate must reject >8KB built strings");
    assert!(
        matches!(
            plain_err,
            crate::Error::Limit(crate::LimitExceeded::OutputBytes { .. })
        ),
        "plain got {plain_err:?}"
    );

    let sm_err = evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::Index)
        .expect_err("evaluate_with_source_map must not bypass memory.output on sliced arrays");
    assert!(
        matches!(
            sm_err,
            crate::Error::Limit(crate::LimitExceeded::OutputBytes { .. })
        ),
        "source_map got {sm_err:?}"
    );
}

/// Round 2 Fix 2: documents rejected by a downstream filter drop immediately
/// (no provisional `DocTable` accumulation) and never appear in `SourceMap::documents`.
#[test]
fn filtered_out_documents_do_not_accumulate_in_source_map() {
    let docs: Vec<Value> = (0..500)
        .map(|i| {
            Value::from(json!({
                "_id": format!("doc-{i}"),
                "_type": "post",
                "keep": i == 499,
                "title": format!("Title {i}")
            }))
        })
        .collect();
    let source = MemorySource::new(docs);
    let parsed = parse("(*{_id, keep, title})[keep == true]").unwrap();
    let cx = EvalContext::new(DateTime::EPOCH);
    let (val, map) =
        evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
            .unwrap();
    assert_eq!(val.to_json().as_array().map(Vec::len), Some(1));
    assert_eq!(map.documents.len(), 1);
    assert_eq!(map.documents[0].id, "doc-499");
}

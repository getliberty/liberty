//! Streaming early-stop, `->` batch prefetching, `order()` charging and
//! differential value-parity tests.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as Json, json};

use super::{ORACLE_QUERY, oracle_doc};
use crate::source_map::{SourceMapMode, SourceMapSource};
use crate::{
    DateTime, DocumentSource, EvalContext, MemorySource, Scan, ScanRequest, SourceError, Value,
    evaluate_with_source_map, parse,
};

/// `[0]` and `[0...3]` over a map stream early without materialising all 2,000 docs.
#[test]
fn element_access_and_slice_stream_without_materializing_full_map() {
    let docs: Vec<Value> = (0..2_000)
        .map(|i| {
            Value::from(json!({"_id": format!("d{i}"), "_type": "post", "title": format!("T{i}")}))
        })
        .collect();
    let source = MemorySource::new(docs);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.max_output_values = 50;

    let q_first = parse(r#"*[_type == "post"]{_id, title}[0]"#).unwrap();
    let (val, map) =
        evaluate_with_source_map(&q_first, &source, &cx, SourceMapMode::WithKeyArraySelector)
            .expect("streaming [0] must not exceed max_output_values=50");
    assert_eq!(val.to_json(), json!({"_id": "d0", "title": "T0"}));
    assert_eq!(map.documents.len(), 1);
    assert_eq!(map.documents[0].id, "d0");

    let q_slice = parse(r#"*[_type == "post"]{_id, title}[0...3]"#).unwrap();
    let (val, map) =
        evaluate_with_source_map(&q_slice, &source, &cx, SourceMapMode::WithKeyArraySelector)
            .expect("streaming [0...3] must not exceed max_output_values=50");
    assert_eq!(val.to_json().as_array().map(Vec::len), Some(3));
    assert_eq!(map.documents.len(), 3);
}

/// `map` with `->` batches `DocumentSource::get` calls instead of N+1 lookups.
#[test]
fn map_deref_batches_source_get_calls() {
    struct CountingSource {
        inner: MemorySource,
        get_calls: AtomicUsize,
    }
    impl DocumentSource for CountingSource {
        fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
            self.inner.scan(request)
        }
        fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
            self.get_calls.fetch_add(1, Ordering::Relaxed);
            self.inner.get(ids)
        }
    }

    let mut docs = Vec::new();
    for i in 0..30 {
        docs.push(Value::from(json!({
            "_id": format!("p{i}"),
            "_type": "post",
            "author": {"_ref": format!("a{i}")}
        })));
        docs.push(Value::from(json!({
            "_id": format!("a{i}"),
            "_type": "author",
            "name": format!("Author {i}")
        })));
    }
    let source = CountingSource {
        inner: MemorySource::new(docs),
        get_calls: AtomicUsize::new(0),
    };
    let cx = EvalContext::new(DateTime::EPOCH);
    // Materialised, and streamed to a pipe or a filter that reads it all.
    for rest in ["", " | order(author)", "[defined(author)]"] {
        let query = format!(r#"*[_type == "post"]{{_id, "author": author->name}}{rest}"#);
        let parsed = parse(&query).unwrap();
        let (val, map) =
            evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
                .unwrap();
        assert_eq!(val.to_json().as_array().map(Vec::len), Some(30));
        let calls = source.get_calls.swap(0, Ordering::Relaxed);
        assert!(
            calls <= 8,
            "{query}: expected batched get() calls, got {calls}"
        );
        let m = &map.mappings["$[0]['author']"];
        let SourceMapSource::DocumentValue { document, path } = m.source;
        assert_eq!(map.documents[document].id, "a0");
        assert_eq!(map.paths[path], "$['name']");
    }
}

/// `order()` on a nested array does not double-charge intermediate base outputs.
#[test]
fn order_does_not_double_charge_outputs() {
    let items: Vec<Json> = (0..40)
        .map(|i| json!({"_key": format!("k{i}"), "n": 40 - i, "text": format!("t{i}")}))
        .collect();
    let doc = Value::from(json!({"_id": "d1", "_type": "post", "items": items}));
    let source = MemorySource::new(vec![doc]);
    let parsed = parse(r#"*[_id == "d1"][0]{ "sorted": items | order(n asc) }"#).unwrap();
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.max_output_values = 50;
    let (_, map) =
        evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
            .expect("order() should not double-charge outputs");
    let m = &map.mappings["$['sorted'][0]"];
    let SourceMapSource::DocumentValue { path, .. } = m.source;
    assert_eq!(map.paths[path], "$['items'][?(@._key=='k39')]");
}

/// Differential value parity between `evaluate()` and `evaluate_with_source_map()`.
#[test]
fn differential_value_parity_with_normal_evaluator() {
    let docs: Vec<Value> = vec![
        Value::from(oracle_doc()),
        Value::from(json!({"_id": "a1", "_type": "author", "name": "Ada"})),
        Value::from(json!({
            "_id": "s2",
            "_type": "post",
            "title": "Second",
            "ref": {"_ref": "a1"},
            "body": [{"_key": "x1", "text": "hello"}, {"_key": "x2", "text": "world"}],
            "tags": ["z"]
        })),
    ];
    let source = MemorySource::new(docs);
    let cx = EvalContext::new(DateTime::EPOCH);
    let queries = [
        ORACLE_QUERY,
        r#"*[_type == "post"] | order(title desc)[0..1]{title, tags}"#,
        r#"*[_type == "post"] | score(title match "Second")[0]{title, _score}"#,
        r#"*[_type == "post"]{_id, "a": ref->name, "c": coalesce(missing, title)}"#,
        r#"*[_id == "s1"][0]{..., "sel": select(title == "T" => author.name, "nope")}"#,
        r#"*[_type == "post"][].body[].text"#,
        r#"*[_id == "s1"][0].body[-1].text"#,
        r#"*[_id == "s1"][0]{title, title == "T" => {"ok": author.name}}"#,
        r#"*[_type == "post"]{_id, "others": *[_type == "author" && _id == ^.ref._ref].name}"#,
        r#"[*[_id == "s1"][0].title, ...*[_id == "s1"][0].tags]"#,
    ];
    for q in queries {
        let parsed = parse(q).unwrap_or_else(|e| panic!("parse {q}: {e}"));
        let plain =
            crate::evaluate(&parsed, &source, &cx).unwrap_or_else(|e| panic!("eval {q}: {e}"));
        let (tracked, _) =
            evaluate_with_source_map(&parsed, &source, &cx, SourceMapMode::WithKeyArraySelector)
                .unwrap_or_else(|e| panic!("sm {q}: {e}"));
        assert_eq!(tracked.to_json(), plain.to_json(), "value mismatch on {q}");
    }
}

//! Benchmarks for the 2026-12-12 performance audit rows in `liberty-groq`:
//! `groq/join-allocs`, `groq/deref-paths-per-eval`, `groq/bind-clones-ir`.

use std::hint::black_box;

use criterion::Criterion;
use liberty_groq::{DateTime, EvalContext, MemorySource, Value, evaluate, evaluate_at, parse};
use serde_json::json;

/// `array::join` over 1,000 strings, numbers and datetimes (`groq/join-allocs`).
pub(crate) fn array_join(c: &mut Criterion) {
    let source = MemorySource::default();
    let cx = EvalContext::new(DateTime::EPOCH);
    let query = parse("array::join(@, ',')").unwrap_or_else(|e| panic!("{e}"));
    let strings = Value::array(
        (0..1_000)
            .map(|i| Value::from(format!("item-{i:04}")))
            .collect::<Vec<_>>(),
    );
    let numbers = Value::array(
        (0..1_000)
            .map(|i| Value::number(f64::from(i) * 1.25))
            .collect::<Vec<_>>(),
    );
    let datetimes = Value::array(
        (0..1_000)
            .map(|i| {
                DateTime::from_millis(1_700_000_000_000 + i64::from(i) * 1_001)
                    .map_or(Value::Null, Value::from)
            })
            .collect::<Vec<_>>(),
    );
    for (name, root) in [
        ("strings_1k", strings),
        ("numbers_1k", numbers),
        ("datetimes_1k", datetimes),
    ] {
        let out =
            evaluate_at(&query, &source, &cx, &root).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(out.as_str().is_some(), "{name}: expected string");
        c.bench_function(&format!("array_join/{name}"), |b| {
            b.iter(|| {
                evaluate_at(black_box(&query), &source, &cx, black_box(&root))
                    .unwrap_or_else(|e| panic!("{e}"))
            });
        });
    }
}

/// Nested map with 20 deref fields over 500 documents (`groq/deref-paths-per-eval`).
pub(crate) fn deref_paths(c: &mut Criterion) {
    let fields: String = (0..20)
        .map(|i| format!(r#""f{i}": r{i}->name"#))
        .collect::<Vec<_>>()
        .join(", ");
    let text = format!("*[_type == 'post'].items[]{{{fields}}}");
    let query = parse(&text).unwrap_or_else(|e| panic!("{e}"));
    let source = MemorySource::new(
        (0..500)
            .map(|i| {
                Value::from(json!({
                    "_id": format!("post-{i}"),
                    "_type": "post",
                    "items": [],
                }))
            })
            .collect(),
    );
    let cx = EvalContext::new(DateTime::EPOCH);
    assert_eq!(
        evaluate(&query, &source, &cx).unwrap_or_else(|e| panic!("{e}")),
        Value::array(Vec::new())
    );
    c.bench_function("deref_paths/nested_map_500x20", |b| {
        b.iter(|| evaluate(black_box(&query), &source, &cx).unwrap_or_else(|e| panic!("{e}")));
    });
}

/// Parameterized Studio query setup + empty-source evaluation
/// (`groq/bind-clones-ir`): isolates per-eval bind cost from document scans.
pub(crate) fn bind_params(c: &mut Criterion) {
    let source = MemorySource::default();
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.insert("type".into(), json!("post"));
    cx.params.insert("t0".into(), json!("groq*"));
    cx.params.insert("exclude".into(), json!(["post-2"]));
    for (name, text) in super::studio::STUDIO {
        let query = parse(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            evaluate(&query, &source, &cx).unwrap_or_else(|e| panic!("{name}: {e}")),
            Value::array(Vec::new())
        );
        c.bench_function(&format!("bind_params/{name}"), |b| {
            b.iter(|| evaluate(black_box(&query), &source, &cx).unwrap_or_else(|e| panic!("{e}")));
        });
    }
}

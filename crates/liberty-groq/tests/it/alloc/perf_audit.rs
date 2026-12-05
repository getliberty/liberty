//! Deterministic allocation gates for the 2026-12-12 performance audit rows
//! (`groq/join-allocs`, `groq/deref-paths-per-eval`, `groq/bind-clones-ir`).

use allocation_counter::measure;
use liberty_groq::{DateTime, EvalContext, MemorySource, Value, evaluate_at, parse};

/// `array::join` pre-sizes its buffer and formats numbers and datetimes in
/// place: constant allocations regardless of array length, and zero buffer
/// allocations when an element disqualifies the join.
#[test]
fn array_join_allocates_constantly_across_lengths() {
    let query = parse("array::join(@, ',')").unwrap_or_else(|e| panic!("{e}"));
    let source = MemorySource::default();
    let cx = EvalContext::new(DateTime::EPOCH);
    let datetimes = |n: u32| {
        Value::array(
            (0..n)
                .map(|i| {
                    DateTime::from_millis(1_700_000_000_000 + i64::from(i) * 1_001)
                        .map_or(Value::Null, Value::from)
                })
                .collect::<Vec<_>>(),
        )
    };
    let numbers = |n: u32| {
        Value::array(
            (0..n)
                .map(|i| Value::number(f64::from(i) * 1.25))
                .collect::<Vec<_>>(),
        )
    };
    let strings = |n: u32| {
        Value::array(
            (0..n)
                .map(|i| Value::from(format!("item-{i:04}")))
                .collect::<Vec<_>>(),
        )
    };
    for (label, small, large) in [
        ("datetimes", datetimes(10), datetimes(1_000)),
        ("numbers", numbers(10), numbers(1_000)),
        ("strings", strings(10), strings(1_000)),
    ] {
        let small_cost = measure(|| {
            let v = evaluate_at(&query, &source, &cx, &small).unwrap_or_else(|e| panic!("{e}"));
            assert!(v.as_str().is_some());
        });
        let large_cost = measure(|| {
            let v = evaluate_at(&query, &source, &cx, &large).unwrap_or_else(|e| panic!("{e}"));
            assert!(v.as_str().is_some());
        });
        assert_eq!(
            small_cost.count_total, large_cost.count_total,
            "{label}: 10 items={small_cost:?}, 1000 items={large_cost:?}"
        );
        assert!(
            large_cost.count_total <= 4,
            "{label}: expected <= 4 allocs, got {large_cost:?}"
        );
    }
    let mut disqualified: Vec<Value> = (0..1_000).map(|i| Value::from(format!("x-{i}"))).collect();
    disqualified.push(Value::Null);
    let disqualified = Value::array(disqualified);
    let invalid_cost = measure(|| {
        let v = evaluate_at(&query, &source, &cx, &disqualified).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(v, Value::Null);
    });
    assert_eq!(
        invalid_cost.count_total, 0,
        "disqualified join should allocate nothing: {invalid_cost:?}"
    );
}

/// Nested map bodies with dereference paths precompute their `AttrPath` list
/// once at lowering (`NodeKind::Map { deref_paths }`): entering the map per
/// outer document allocates nothing for the paths (`groq/deref-paths-per-eval`).
#[test]
fn nested_map_deref_paths_allocate_nothing_per_outer_document() {
    let fields: String = (0..16)
        .map(|i| format!(r#""f{i}": r{i}->name"#))
        .collect::<Vec<_>>()
        .join(", ");
    let query =
        parse(&format!("*[_type == 'post'].items[]{{{fields}}}")).unwrap_or_else(|e| panic!("{e}"));
    let make_source = |n: usize| {
        MemorySource::new(
            (0..n)
                .map(|i| {
                    Value::from(serde_json::json!({
                        "_id": format!("post-{i}"),
                        "_type": "post",
                        "items": [],
                    }))
                })
                .collect(),
        )
    };
    let cx = EvalContext::new(DateTime::EPOCH);
    let small_src = make_source(100);
    let large_src = make_source(400);
    // Warm up one-time process statics (empty array Arc).
    assert_eq!(
        liberty_groq::evaluate(&query, &small_src, &cx).unwrap_or_else(|e| panic!("{e}")),
        Value::array(Vec::new())
    );
    let small = measure(|| {
        let out = liberty_groq::evaluate(&query, &small_src, &cx).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(out, Value::array(Vec::new()));
    });
    let large = measure(|| {
        let out = liberty_groq::evaluate(&query, &large_src, &cx).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(out, Value::array(Vec::new()));
    });
    assert_eq!(
        small.count_total, large.count_total,
        "100 docs={small:?}, 400 docs={large:?}"
    );
    assert!(
        large.count_total <= 6,
        "expected constant <= 6 allocs, got {large:?}"
    );
}

/// Evaluating a cached parameterized Studio query does not clone its IR tree
/// (`groq/bind-clones-ir`): allocations depend only on the bound parameters,
/// not on the size of the query's projection/filter AST.
#[test]
fn parameterized_studio_queries_do_not_clone_ir() {
    let list = parse(concat!(
        r#"*[_type == $type && !(_id in path("drafts.**"))] | order(_updatedAt desc) [0...50] "#,
        r#"{_id, _type, _updatedAt, title, "slug": slug.current, "author": author->name}"#,
    ))
    .unwrap_or_else(|e| panic!("{e}"));
    let search = parse(concat!(
        r#"*[_type in ["post", "author", "category"] && !(_id in path("versions.**")) && "#,
        r#"(title match $t0 || name match $t0 || slug.current match $t0 || pt::text(body) match $t0)] "#,
        r#"| score(boost(title match $t0, 10), boost(name match $t0, 10), boost(slug.current match $t0, 5), pt::text(body) match $t0) "#,
        r#"| order(_score desc) [0...50] {_type, _id, _score, "w0": title, "w1": name, "w2": slug.current, "w3": pt::text(body)}"#,
    ))
    .unwrap_or_else(|e| panic!("{e}"));
    let ref_search = parse(concat!(
        r#"*[_type == $type && !(_id in path("drafts.**")) && (title match $t0 || slug.current match $t0) && !(_id in $exclude)] "#,
        r#"| order(_score desc, _updatedAt desc) [0...50] {_id, _type, _updatedAt, title, "author": author->{_id, name}, "categories": categories[]->title}"#,
    ))
    .unwrap_or_else(|e| panic!("{e}"));

    let source = MemorySource::default();
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.insert("type".into(), serde_json::json!("post"));
    cx.params.insert("t0".into(), serde_json::json!("groq*"));
    cx.params
        .insert("exclude".into(), serde_json::json!(["post-2"]));

    for (name, query, max_allocs) in [
        ("studio_list", &list, 12_u64),
        ("studio_search", &search, 24_u64),
        ("studio_reference_search", &ref_search, 26_u64),
    ] {
        // Warm up any one-time statics.
        let _val = liberty_groq::evaluate(query, &source, &cx).unwrap_or_else(|e| panic!("{e}"));
        let cost = measure(|| {
            let out = liberty_groq::evaluate(query, &source, &cx).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(out, Value::array(Vec::new()));
        });
        assert!(
            cost.count_total <= max_allocs,
            "{name}: expected <= {max_allocs} allocs without IR clone, got {cost:?}"
        );
    }
}

//! Global functions and `select()`.

use liberty_groq::{Error, GroqVersion, LimitExceeded, MemorySource, ValidationKind, Value};
use serde_json::json;

use super::harness::{NOW, documents, eval, setup, with_steps};
use crate::harness::{Run, rejected};

#[test]
fn coalesce_returns_the_first_non_null_argument() {
    assert_eq!(eval("coalesce(null, 1, 2)"), json!(1));
    assert_eq!(eval("coalesce(null, false)"), json!(false));
    assert_eq!(eval("coalesce(null, null)"), json!(null));
    assert_eq!(eval("coalesce()"), json!(null));
}

#[test]
fn coalesce_stops_evaluating_at_the_first_non_null() {
    assert_eq!(
        with_steps("coalesce(1, count(*))", 1_000, 100).ok(),
        Some(json!(1))
    );
    assert!(matches!(
        with_steps("coalesce(null, count(*))", 1_000, 100),
        Err(Error::Limit(LimitExceeded::Steps { .. }))
    ));
}

#[test]
fn count_counts_array_elements_and_is_null_otherwise() {
    assert_eq!(eval("count([1, null, [2]])"), json!(3));
    assert_eq!(eval("count([])"), json!(0));
    assert_eq!(eval("count(1)"), json!(null));
    assert_eq!(eval("count('abc')"), json!(null));
    assert_eq!(eval("count(null)"), json!(null));
}

#[test]
fn count_streams_without_materialising() {
    let mut run = setup();
    run.cx.limits.max_output_values = 10;
    assert_eq!(run.json("count(*)", &documents(100)).ok(), Some(json!(100)));
}

#[test]
fn date_time_parses_rfc3339_strings() {
    assert_eq!(
        eval("dateTime('2020-01-01T10:00:00+02:00')"),
        json!("2020-01-01T08:00:00Z")
    );
    assert_eq!(
        eval("dateTime('2020-01-01T00:00:00.120Z')"),
        json!("2020-01-01T00:00:00.120Z")
    );
    assert_eq!(
        eval("dateTime(dateTime('2020-01-01T00:00:00Z'))"),
        json!("2020-01-01T00:00:00Z")
    );
    assert_eq!(eval("dateTime('2020-01-01')"), json!(null));
    assert_eq!(eval("dateTime('2020-02-30T00:00:00Z')"), json!(null));
    assert_eq!(eval("dateTime(1)"), json!(null));
    assert_eq!(eval("dateTime(null)"), json!(null));
    assert_eq!(
        eval("dateTime('2020-01-01T00:00:01Z') - dateTime('2020-01-01T00:00:00Z')"),
        json!(1)
    );
}

#[test]
fn defined_is_false_only_for_null() {
    assert_eq!(eval("defined(null)"), json!(false));
    for arg in ["0", "false", "''", "[]", "{}"] {
        assert_eq!(eval(&format!("defined({arg})")), json!(true), "{arg}");
    }
}

#[test]
fn identity_is_the_context_identity() {
    assert_eq!(eval("identity()"), json!("me"));
    assert_eq!(
        Run::default()
            .json("identity()", &MemorySource::default())
            .ok(),
        Some(json!(null))
    );
}

#[test]
fn length_counts_code_points_and_elements() {
    assert_eq!(eval("length('abc')"), json!(3));
    assert_eq!(eval("length('héllo😀')"), json!(6));
    assert_eq!(eval("length('')"), json!(0));
    assert_eq!(eval("length([1, [2, 3]])"), json!(2));
    for arg in ["1", "true", "null", "{}"] {
        assert_eq!(eval(&format!("length({arg})")), json!(null), "{arg}");
    }
}

#[test]
fn path_builds_a_path_from_a_string() {
    assert_eq!(eval("path('a.b')"), json!("a.b"));
    assert_eq!(eval("'a.b' in path('a.*')"), json!(true));
    assert_eq!(eval("'b.a' in path('a.*')"), json!(false));
    assert_eq!(eval("path(1)"), json!(null));
}

#[test]
fn string_formats_scalars_like_javascript() {
    assert_eq!(eval("string(1)"), json!("1"));
    assert_eq!(eval("string(1.5)"), json!("1.5"));
    assert_eq!(eval("string(-0.0001)"), json!("-0.0001"));
    assert_eq!(eval("string(1e21)"), json!("1e+21"));
    assert_eq!(eval("string(true)"), json!("true"));
    assert_eq!(eval("string('x')"), json!("x"));
    assert_eq!(
        eval("string(dateTime('2020-01-01T00:00:00.5Z'))"),
        json!("2020-01-01T00:00:00.500Z")
    );
    for arg in ["null", "[1]", "{}", "path('a')"] {
        assert_eq!(eval(&format!("string({arg})")), json!(null), "{arg}");
    }
}

#[test]
fn round_rounds_half_away_from_zero() {
    let cases = [
        ("round(1.5)", json!(2)),
        ("round(2.5)", json!(3)),
        ("round(-1.5)", json!(-2)),
        ("round(-0.5)", json!(-1)),
        ("round(1.4)", json!(1)),
        ("round(-1.4)", json!(-1)),
        ("round(3)", json!(3)),
        ("round(2.71828, 2)", json!(2.72)),
        ("round(1.25, 1)", json!(1.3)),
        ("round(-1.25, 1)", json!(-1.3)),
        ("round(1.005, 2)", json!(1)),
        ("round(1.2345, 3)", json!(1.234)),
        ("round(123.456, 0)", json!(123)),
        ("round(2, 3)", json!(2)),
        ("round(5e-324, 400)", json!(5e-324)),
        ("round(1e21, 2)", json!(1e21)),
    ];
    for (query, expected) in cases {
        assert_eq!(eval(query), expected, "{query}");
    }
}

#[test]
fn round_is_null_for_bad_arguments() {
    for query in [
        "round('1')",
        "round(null)",
        "round(1, 1.5)",
        "round(1, -1)",
        "round(1, '1')",
        "round(1, null)",
    ] {
        assert_eq!(eval(query), json!(null), "{query}");
    }
}

#[test]
fn now_is_the_context_instant() {
    assert_eq!(eval("now()"), json!("2024-01-02T03:04:05.000Z"));
    assert_eq!(eval("dateTime::now()"), json!(NOW));
    assert_eq!(eval("dateTime(now()) == dateTime::now()"), json!(true));
}

#[test]
fn select_picks_the_first_true_alternative() {
    assert_eq!(
        eval("select(false => 1, true => 2, true => 3, 4)"),
        json!(2)
    );
    assert_eq!(eval("select(null => 1, 1 => 2, 'x')"), json!("x"));
    assert_eq!(eval("select(false => 1)"), json!(null));
    assert_eq!(eval("select(5)"), json!(5));
    assert_eq!(eval("select()"), json!(null));
}

#[test]
fn select_stops_at_the_first_true_condition() {
    let query = "select(true => 1, count(*) > 0 => 2)";
    assert_eq!(with_steps(query, 1_000, 100).ok(), Some(json!(1)));
    let query = "select(false => 1, count(*) > 0 => 2)";
    assert!(matches!(
        with_steps(query, 1_000, 100),
        Err(Error::Limit(LimitExceeded::Steps { .. }))
    ));
}

#[test]
fn select_rejects_misplaced_fallbacks() {
    assert_eq!(
        rejected("select(1, true => 2)").0,
        ValidationKind::SelectFallbackNotLast
    );
    assert_eq!(
        rejected("select(true => 1, 2, 3)").0,
        ValidationKind::SelectMultipleFallbacks
    );
    assert_eq!(
        rejected("select(true => count(1 => 2))").0,
        ValidationKind::PairOutsideSelect
    );
}

const REFS: &str = "[{'_ref': 'a'}, {'_ref': 'b'}, 1, {'_ref': 'a', '_score': 2}, \
                    {'x': [{'_ref': 'a'}, {'_ref': 'b'}]}]";

#[test]
fn references_searches_for_ref_attributes() {
    // `score()` sets `@` to each element, so it exercises `references()`
    // without traversal.
    assert_eq!(
        eval(&format!("{REFS} | score(references('a'))")),
        json!([
            {"_ref": "a", "_score": 3},
            {"_ref": "a", "_score": 1},
            {"x": [{"_ref": "a"}, {"_ref": "b"}], "_score": 1},
            {"_ref": "b", "_score": 0},
        ])
    );
    assert_eq!(
        eval(&format!("{REFS} | score(references(['b', 'c'], 'x'))")),
        json!([
            {"_ref": "a", "_score": 2},
            {"_ref": "b", "_score": 1},
            {"x": [{"_ref": "a"}, {"_ref": "b"}], "_score": 1},
            {"_ref": "a", "_score": 0},
        ])
    );
    assert_eq!(eval("references('a')"), json!(false));
}

#[test]
fn references_needs_string_ids_and_stops_at_an_objects_own_ref() {
    let no_ids = "[{'_ref': 'a'}] | score(references(1, [2], null))";
    assert_eq!(eval(no_ids), json!([{"_ref": "a", "_score": 0}]));
    let nested = "[{'_ref': 'a', 'b': {'_ref': 'b'}}] | score(references('b'))";
    assert_eq!(
        eval(nested),
        json!([{"_ref": "a", "b": {"_ref": "b"}, "_score": 0}])
    );
}

/// Match a key after the first row has paid for a set. Truthy `_ref`
/// stops descent even on a miss. Nested arrays and paths are never ids,
/// including in the legacy dialect where `in` accepts paths as strings.
#[test]
fn references_matches_only_flat_string_ids_with_or_without_a_cache() {
    let source = MemorySource::new(vec![
        Value::from(json!({"_id": "first", "_ref": "hit"})),
        Value::from(json!({"_id": "nested", "a": [{"_ref":"miss"}, {"_ref":"hit"}]})),
        Value::from(json!({"_id": "blocked", "_ref": "miss", "x": {"_ref":"hit"}})),
        Value::from(json!({"_id": "array", "_ref": "inner"})),
        Value::from(json!({"_id": "path", "_ref": "other"})),
        Value::from(json!({"_id": "falsy", "_ref": false, "x": {"_ref":"hit"}})),
    ]);
    let queries = [
        "*[references(['hit', 'hit', 2, null, ['inner'], true, {}, path('other')])]._id",
        "*[references($ids)]._id",
    ];
    let ids = json!(["hit", "hit", 2, null, ["inner"], true, {}, 0]);
    let expected = json!(["first", "nested", "falsy"]);
    for version in [GroqVersion::Modern, GroqVersion::Legacy] {
        let mut run = setup().version(version).param("ids", ids.clone());
        for allowance in [run.cx.limits.memory.cache, 0] {
            run.cx.limits.memory.cache = allowance;
            for query in queries {
                assert_eq!(run.eval(query, &source), expected, "{query}");
            }
        }
    }
}

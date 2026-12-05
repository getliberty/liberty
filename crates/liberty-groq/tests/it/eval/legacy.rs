//! Legacy GROQ (`0.1`), served to old API versions. Each test compares one
//! legacy rule with the GROQ 1.x result of the same query. The tests use documents of their
//! own (not the suite's).

use liberty_core::ApiVersion;
use liberty_groq::{Error, GroqVersion, MemorySource};
use serde_json::{Value as Json, json};

use crate::harness::{Run, source};

fn run(query: &str, version: GroqVersion, source: &MemorySource) -> Result<Json, Error> {
    let mut run = Run::default().version(version);
    run.cx.identity = Some("caller".into());
    run.json(query, source)
}

fn legacy_in(query: &str, source: &MemorySource) -> Json {
    run(query, GroqVersion::Legacy, source).unwrap_or_else(|e| panic!("{query}: {e}"))
}

fn legacy(query: &str) -> Json {
    legacy_in(query, &MemorySource::default())
}

fn modern(query: &str) -> Result<Json, Error> {
    run(query, GroqVersion::Modern, &MemorySource::default())
}

fn documents() -> MemorySource {
    source(json!([
        {"_id": "a", "kind": "x", "other": {"_ref": "b"}, "list": [[1, 2], [3, 4]],
         "items": [{"n": 1, "tags": ["p", "q"]}, {"n": 2, "tags": ["r"]}],
         "child": {"_id": "c", "n": 3}},
        {"_id": "b", "kind": "x", "n": 1},
        {"_id": "d", "kind": "y", "n": 2},
    ]))
}

#[test]
fn v1_is_legacy_and_dated_versions_are_modern() {
    assert_eq!(GroqVersion::for_api(ApiVersion::V1), GroqVersion::Legacy);
    let dated = ApiVersion::dated(2021, 3, 25).map(GroqVersion::for_api);
    assert_eq!(dated, Some(GroqVersion::Modern));
    assert_eq!(
        GroqVersion::for_api(ApiVersion::Experimental),
        GroqVersion::Modern
    );
}

#[test]
fn l1_comparisons_are_never_null() {
    assert_eq!(
        legacy("[1 < null, \"b\" > \"B\", 2 >= 1]"),
        json!([false, false, true])
    );
    assert_eq!(modern("1 < null").ok(), Some(json!(null)));
}

#[test]
fn l2_logic_is_strict_but_literal_booleans_simplify() {
    assert_eq!(
        legacy("[true && 1, 1 && false, \"s\" && 1, 1 || true]"),
        json!([1, false, null, true])
    );
    assert_eq!(modern("true && 1").ok(), Some(json!(null)));
}

#[test]
fn l4_null_equals_nothing() {
    assert_eq!(
        legacy("[null == null, null in [null]]"),
        json!([false, false])
    );
    assert_eq!(modern("null == null").ok(), Some(json!(true)));
}

#[test]
fn l5_parent_is_lexical() {
    let source = documents();
    assert_eq!(
        legacy_in(
            "*[_id == \"a\"]{child{\"up\": ^._id, \"upup\": ^.^._id}}",
            &source
        ),
        json!([{"child": {"up": "c", "upup": "c"}}])
    );
    assert_eq!(
        legacy_in("*[_id == \"a\"]{\"same\": *[kind == ^.kind]._id}", &source),
        json!([{"same": ["a", "b"]}])
    );
}

#[test]
fn l6_null_attributes_are_omitted_and_attributes_beat_splats() {
    assert_eq!(legacy("{\"a\": null, \"b\": 1}"), json!({"b": 1}));
    assert_eq!(legacy("{\"a\": 1, ...{\"a\": 2}}"), json!({"a": 1}));
    assert_eq!(
        modern("{\"a\": 1, ...{\"a\": 2}}").ok(),
        Some(json!({"a": 2}))
    );
}

#[test]
fn l7_projections_of_non_objects() {
    let source = documents();
    assert_eq!(legacy_in("*[_id == \"none\"][0]{n}", &source), json!({}));
    assert_eq!(
        legacy_in(
            "*[_id == \"a\"][0]{\"i\": items{n}, \"m\": missing{n}}",
            &source
        ),
        json!({"i": {}})
    );
}

#[test]
fn l8_root_traversal() {
    let source = documents();
    // `->` is null outside every filter and projection, but not inside one.
    assert_eq!(
        legacy_in("*[_id == \"a\"][0].other->_id", &source),
        json!(null)
    );
    assert_eq!(
        legacy_in("*[_id == \"a\"][0]{\"o\": other->_id}", &source),
        json!({"o": "b"})
    );
    // `[]` never flattens; attributes map one level.
    assert_eq!(
        legacy_in("*[_id == \"a\"][0].items[].tags[]", &source),
        json!([["p", "q"], ["r"]])
    );
    // A filter on one value keeps or drops it whole.
    assert_eq!(
        legacy_in("*[_id == \"a\"][0].items[n == 1]", &source),
        json!(null)
    );
    // An array of arrays yields its first element; a slice of a value is
    // the value.
    assert_eq!(
        legacy_in("*[_id == \"a\"][0].list[1]", &source),
        json!([1, 2])
    );
    assert_eq!(
        legacy_in("*[_id == \"a\"][0].list[0..0]", &source),
        json!([[1, 2], [3, 4]])
    );
    // Stream subscripts: `|n|`, `end - start` elements, `-1` unlimited.
    assert_eq!(legacy_in("*[kind == \"x\"][-1]._id", &source), json!("b"));
    assert_eq!(legacy_in("*[2..0]._id", &source), json!(["d"]));
    assert_eq!(legacy_in("*[0..-1]._id", &source), json!([]));
    // A constant filter decides a literal array whole, not `*`.
    assert_eq!(legacy("[1, 2][false]"), json!(null));
    assert_eq!(legacy_in("*[false]", &source), json!([]));
}

#[test]
fn l9_order() {
    assert_eq!(
        legacy("[2, \"a\", null, true] | order(@)"),
        json!([null, true, "a", 2])
    );
    assert_eq!(
        legacy("[{\"v\": 1} | order(v), null | order(v)]"),
        json!([[], null])
    );
    let source = documents();
    assert_eq!(
        legacy_in("*[kind == \"x\"][0] | order(_id desc) {_id}", &source),
        json!({"_id": "b"})
    );
}

#[test]
fn l10_functions() {
    assert_eq!(
        legacy("[defined([]), defined({}), defined(0)]"),
        json!([false, false, true])
    );
    assert_eq!(legacy("joinPaths(\"a.b\", path(\"c\"))"), json!("a.b.c"));
    assert!(modern("joinPaths(\"a\", \"b\")").is_err());
    assert_eq!(
        legacy("[select(2, true => 1), select(false => 1, 3, 4)]"),
        json!([2, 3])
    );
}

#[test]
fn l11_identity_parameter_defaults_to_the_caller() {
    assert_eq!(legacy("$identity"), json!("caller"));
    assert!(modern("$identity").is_err());
}

#[test]
fn l12_l15_arithmetic() {
    assert_eq!(
        legacy("dateTime(\"2020-01-01T00:00:00Z\") + 1.5"),
        json!("2020-01-01 00:00:01.5 +0000 UTC")
    );
    assert_eq!(
        legacy("9223372036854775807 + 1"),
        json!(-9_223_372_036_854_775_808.0)
    );
}

#[test]
fn l13_syntax() {
    assert_eq!(legacy("1 => 2 => 3"), json!([[1, 2], 3]));
    assert_eq!(legacy("[length \"abc\", length (\"ab\")]"), json!([3, 2]));
    assert_eq!(legacy("{\"n\": 1}.[n == 1].n"), json!(1));
    assert_eq!(legacy("{\"n\": 1}.[n == 2]"), json!(null));
    assert!(modern("1 => 2").is_err());
}

#[test]
fn l3_match_is_null_on_null_and_per_string() {
    assert_eq!(
        legacy("[\"a b\" match null, [\"k\", \"x y\"] match [\"k\", \"y\"]]"),
        json!([null, false])
    );
}

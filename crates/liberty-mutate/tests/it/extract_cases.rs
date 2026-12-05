//! `extract` and `extractWithPath` tests of `@sanity/mutator`.

use liberty_mutate::{Path, PathSegment, extract, extract_with_path};
use serde_json::{Value, json};

use crate::fixtures::{assert_all_pass, doc, json, load};

fn parse(path: &str) -> Path {
    Path::parse(path).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn extract_cases() {
    let cases = load("matcher_cases.json")["extract"].clone();
    let list = cases
        .as_array()
        .cloned()
        .expect("the fixture holds an array");
    let failures: Vec<String> = list
        .iter()
        .filter_map(|case| {
            let path = case["path"].as_str().expect("the fixture holds a string");
            match extract(&parse(path), &doc(&case["value"])) {
                Ok(values)
                    if Value::Array(values.iter().map(json).collect()) == case["expected"] =>
                {
                    None
                }
                Ok(values) => Some(format!("{path}: got {values:?}")),
                Err(e) => Some(format!("{path}: {e}")),
            }
        })
        .collect();
    assert_eq!(list.len(), 10);
    assert_all_pass("extract", list.len(), &failures);
}

fn segment_json(segment: &PathSegment) -> Value {
    match segment {
        PathSegment::Key(key) => json!(key),
        PathSegment::Index(i) => json!(i),
    }
}

#[test]
fn extract_with_path_cases() {
    let cases = load("matcher_cases.json")["extractWithPath"].clone();
    for case in cases
        .as_array()
        .cloned()
        .expect("the fixture holds an array")
    {
        let path = case["path"].as_str().expect("the fixture holds a string");
        let found =
            extract_with_path(&parse(path), &doc(&case["value"])).unwrap_or_else(|e| panic!("{e}"));
        let json: Vec<Value> = found
            .iter()
            .map(|(at, value)| {
                json!({"path": at.iter().map(segment_json).collect::<Vec<_>>(), "value": json(value)})
            })
            .collect();
        assert_eq!(Value::Array(json), case["expected"], "{path}");
    }
}

#[test]
fn attribute_of_a_primitive_is_an_error() {
    // The original throws "getAttribute only applies to plain objects".
    assert!(extract(&parse("a.b"), &doc(&json!({"a": 5}))).is_err());
}

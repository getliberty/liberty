//! The path language tests of `@sanity/mutator` (`parse`, `tokenize`,
//! `toPath`, `arrayToJSONMatchPath`).

use liberty_mutate::path::{Path, segments_to_path, tokenize};
use serde_json::Value;

use crate::fixtures::{assert_all_pass, doc, json, load};

fn cases(kind: &str) -> Value {
    load("path_cases.json")[kind].clone()
}

#[test]
fn parse() {
    let table = cases("parse");
    let table = table
        .as_object()
        .cloned()
        .expect("the fixture holds an object");
    let failures: Vec<String> = table
        .iter()
        .filter_map(|(path, expected)| match Path::parse(path) {
            Ok(parsed) if json(&parsed.expr().to_json()) == *expected => None,
            Ok(parsed) => Some(format!("{path}: got {}", json(&parsed.expr().to_json()))),
            Err(e) => Some(format!("{path}: {e}")),
        })
        .collect();
    assert_eq!(table.len(), 17);
    assert_all_pass("parse", table.len(), &failures);
}

#[test]
fn tokenize_cases() {
    let table = cases("tokenize");
    let table = table
        .as_object()
        .cloned()
        .expect("the fixture holds an object");
    let failures: Vec<String> = table
        .iter()
        .filter_map(|(path, expected)| match tokenize(path) {
            Ok(tokens) => {
                let json =
                    Value::Array(tokens.iter().map(|token| json(&token.to_json())).collect());
                (json != *expected).then(|| format!("{path}: got {json}"))
            }
            Err(e) => Some(format!("{path}: {e}")),
        })
        .collect();
    assert_eq!(table.len(), 8);
    assert_all_pass("tokenize", table.len(), &failures);
}

#[test]
fn to_path_round_trips() {
    let table = cases("toPath");
    let list = table
        .as_array()
        .cloned()
        .expect("the fixture holds an array");
    let failures: Vec<String> = list
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|path| match Path::parse(path) {
            Ok(parsed) if parsed.to_string() == path => None,
            Ok(parsed) => Some(format!("{path}: printed {parsed}")),
            Err(e) => Some(format!("{path}: {e}")),
        })
        .collect();
    assert_eq!(list.len(), 7);
    assert_all_pass("toPath", list.len(), &failures);
}

#[test]
fn segments_to_path_cases() {
    let table = cases("arrayToJSONMatchPath");
    let list = table
        .as_array()
        .cloned()
        .expect("the fixture holds an array");
    let failures: Vec<String> = list
        .iter()
        .filter_map(|case| {
            let segments: Vec<_> = case[0].as_array().into_iter().flatten().map(doc).collect();
            let expected = case[1].as_str().expect("the fixture holds a string");
            let got = segments_to_path(&segments);
            (got != expected).then(|| format!("{}: got {got}, expected {expected}", case[0]))
        })
        .collect();
    assert_eq!(list.len(), 7);
    assert_all_pass("arrayToJSONMatchPath", list.len(), &failures);
}

#[test]
fn errors_carry_spans() {
    let Err(liberty_mutate::Error::PathSyntax { span, .. }) = Path::parse("a.b[1") else {
        panic!("expected a syntax error");
    };
    assert_eq!((span.start, span.end), (5, 5));
    let Err(liberty_mutate::Error::PathSyntax { span, .. }) = Path::parse("a.%") else {
        panic!("expected a syntax error");
    };
    assert_eq!((span.start, span.end), (2, 3));
}

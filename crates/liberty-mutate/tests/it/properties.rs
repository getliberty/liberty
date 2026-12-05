//! Parsing and applying never panic, whatever the input.

use liberty_mutate::path::{Path, tokenize};
use liberty_mutate::{Patch, Semantics, apply_patch, extract};
use proptest::prelude::*;
use serde_json::{Value, json};

use crate::fixtures;

/// Characters that make up mutator paths, so that random strings reach
/// deep into the parser instead of failing at the first character.
fn path_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("a".to_owned()),
            Just("b".to_owned()),
            Just("_key".to_owned()),
            Just(".".to_owned()),
            Just("..".to_owned()),
            Just("[".to_owned()),
            Just("]".to_owned()),
            Just(",".to_owned()),
            Just(":".to_owned()),
            Just("?".to_owned()),
            Just("@".to_owned()),
            Just("==".to_owned()),
            Just(">".to_owned()),
            Just("<=".to_owned()),
            Just("\"x\"".to_owned()),
            Just("'y'".to_owned()),
            Just("-1".to_owned()),
            Just("0".to_owned()),
            Just("2".to_owned()),
            Just("1.5".to_owned()),
            Just("true".to_owned()),
            Just(" ".to_owned()),
            "[^\\x00]{0,2}",
        ],
        0..12,
    )
    .prop_map(|parts| parts.concat())
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        (-5i64..5).prop_map(Value::from),
        prop_oneof![Just("x"), Just("The rabid dog"), Just("\u{1F600}é")].prop_map(Value::from),
    ];
    leaf.prop_recursive(4, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec(
                (prop_oneof![Just("a"), Just("b"), Just("_key")], inner),
                0..4
            )
            .prop_map(|entries| {
                Value::Object(
                    entries
                        .into_iter()
                        .map(|(k, v)| (k.to_owned(), v))
                        .collect(),
                )
            }),
        ]
    })
}

fn dmp_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("@@ -1,13 +1,12 @@\n The \n-rabid\n+nice\n  dog\n".to_owned()),
        Just("@@ -1,4 +1,1 @@\n-%F0%9F%98%80\n+x\n".to_owned()),
        "@@ -[0-9]{1,3},[0-9]{0,2} \\+[0-9]{1,2} @@\n[-+ ][a-z%0-9]{0,6}\n",
        ".{0,12}",
    ]
}

fn patch_json() -> impl Strategy<Value = Value> {
    (path_text(), json_value(), dmp_text(), 0usize..7).prop_map(|(path, value, dmp, kind)| {
        match kind {
            0 => json!({"id": "a", "set": {path: value}}),
            1 => json!({"id": "a", "setIfMissing": {path: value}}),
            2 => json!({"id": "a", "unset": [path]}),
            3 => json!({"id": "a", "inc": {path: 2}}),
            4 => json!({"id": "a", "dec": {path: 1.5}}),
            5 => json!({"id": "a", "diffMatchPatch": {path: dmp}}),
            _ => json!({"id": "a", "insert": {"after": path, "items": [value]}}),
        }
    })
}

/// Only a panic fails the `never_panics` properties: either outcome is fine,
/// but an error must still say what went wrong.
fn settled<T, E: std::fmt::Display>(outcome: Result<T, E>) {
    if let Err(error) = outcome {
        assert!(!error.to_string().is_empty(), "an error without a message");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn tokenizing_and_parsing_never_panic(path in path_text()) {
        settled(tokenize(&path));
        if let Ok(parsed) = Path::parse(&path) {
            // Printing returns no `Result`; only a panic could fail it.
            std::hint::black_box(parsed.to_string());
            std::hint::black_box(parsed.expr().to_json());
        }
    }

    #[test]
    fn arbitrary_text_never_panics(path in ".{0,40}") {
        settled(Path::parse(&path));
    }

    #[test]
    fn applying_never_panics(doc in json_value(), patch in patch_json()) {
        let mut doc = doc;
        if let Value::Object(map) = &mut doc {
            map.insert("_id".to_owned(), json!("a"));
        }
        if let Ok(patch) = serde_json::from_value::<Patch>(patch) {
            let doc = fixtures::doc(&doc);
            settled(apply_patch(&doc, &patch, Semantics::MutatorJs));
            settled(apply_patch(&doc, &patch, Semantics::ContentLake));
        }
    }

    #[test]
    fn extracting_never_panics(value in json_value(), path in path_text()) {
        if let Ok(parsed) = Path::parse(&path) {
            settled(extract(&parsed, &fixtures::doc(&value)));
        }
    }
}

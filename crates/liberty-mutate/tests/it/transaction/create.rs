//! `create`, `createOrReplace` and `createIfNotExists`: ids, conflicts,
//! replacement and the document checks.

use super::build::{
    create, create_if_not_exists, create_or_replace, delete, doc, mutation_error, patch, results,
    writes,
};
use super::memory::{Memory, NOW_TEXT, plan};
use crate::fixtures;
use liberty_core::{DocumentType, DocumentTypeError, KeyColumnBounds};
use liberty_mutate::{Document, InvalidDocument, MutationErrorKind, NewDocument, Operation};
use liberty_value::{Array, Value};
use serde_json::json;

#[test]
fn create_existing_id_is_already_exists_with_index() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    let mutations = [
        create(&json!({"_id": "b", "_type": "t"})),
        create(&json!({"_id": "a", "_type": "t"})),
    ];
    let (index, id, kind) = mutation_error(plan(&mutations, &mut memory));
    assert_eq!((index, id.as_str()), (1, "a"));
    assert!(matches!(kind, MutationErrorKind::AlreadyExists), "{kind:?}");
    // Once deleted earlier in the transaction, the id is free again.
    let recreate = [
        delete("a", None),
        create(&json!({"_id": "a", "_type": "u"})),
    ];
    let plan = plan(&recreate, &mut memory).unwrap();
    assert_eq!(
        writes(&plan)[0].1.as_ref().map(|a| a["_type"].clone()),
        Some(json!("u"))
    );
}

#[test]
fn create_id_ending_in_dot_is_prefix() {
    let mut memory = Memory::default();
    let mutations = [create(&json!({"_id": "drafts.", "_type": "t"}))];
    let plan = plan(&mutations, &mut memory).unwrap();
    let (id, after) = writes(&plan).pop().unwrap();
    assert_eq!(id, "drafts.gen-1");
    assert_eq!(after.unwrap()["_id"], json!("drafts.gen-1"));
    assert!(NewDocument::new(fixtures::doc(&json!({"_id": "-.", "_type": "t"}))).is_err());
}

/// The id comes from the caller's generator (the server's draws a UUID).
#[test]
fn create_without_id_generates_uuid() {
    let mut memory = Memory::default();
    let mutations = [create(&json!({"_type": "t"}))];
    let plan = plan(&mutations, &mut memory).unwrap();
    let (id, after) = writes(&plan).pop().unwrap();
    assert_eq!(id, "gen-1");
    assert_eq!(
        after.unwrap(),
        json!({"_type": "t", "_id": "gen-1", "_createdAt": NOW_TEXT, "_updatedAt": NOW_TEXT, "_rev": "t1"})
    );
}

#[test]
fn create_or_replace_type_change_is_delete_plus_create() {
    let stored = json!({"_id": "a", "_type": "t", "_createdAt": "2020-01-01T00:00:00Z", "old": 1});
    let mut memory = Memory::with(&[stored]);
    let mutations = [create_or_replace(
        &json!({"_id": "a", "_type": "t", "new": 1}),
    )];
    let same = plan(&mutations, &mut memory).unwrap();
    let after = writes(&same).pop().unwrap().1.unwrap();
    assert_eq!(after["_createdAt"], json!("2020-01-01T00:00:00Z"));
    assert_eq!((after.get("old"), &after["new"]), (None, &json!(1)));
    let mutations = [create_or_replace(&json!({"_id": "a", "_type": "u"}))];
    let changed = plan(&mutations, &mut memory).unwrap();
    let after = writes(&changed).pop().unwrap().1.unwrap();
    assert_eq!(after["_createdAt"], json!(NOW_TEXT));
    assert_eq!(results(&changed), [("a".to_owned(), Operation::Update)]);
    let mutations = [create_or_replace(&json!({"_id": "b", "_type": "u"}))];
    let missing = plan(&mutations, &mut memory).unwrap();
    assert_eq!(results(&missing), [("b".to_owned(), Operation::Create)]);
}

/// E2E "M5 cases" `DisplayedDocument`: the suite writes a version through
/// `/data/mutate` with `_system.delete`, which must be stored as sent.
#[test]
fn create_version_keeps_client_system_delete() {
    let mut memory = Memory::default();
    let version = json!({"_id": "versions.r1.a", "_type": "t", "_system": {"delete": true}});
    let mutations = [create(&version)];
    let plan = plan(&mutations, &mut memory).unwrap();
    let (id, after) = writes(&plan).pop().unwrap();
    assert_eq!(id, "versions.r1.a");
    assert_eq!(after.unwrap()["_system"], json!({"delete": true}));
}

#[test]
fn create_if_not_exists_on_existing_is_operation_none() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    let mutations = [create_if_not_exists(&json!({"_id": "a", "_type": "u"}))];
    let plan = plan(&mutations, &mut memory).unwrap();
    assert_eq!(writes(&plan), []);
    let result = plan.results().next().unwrap();
    assert_eq!(result.operation, Operation::None);
    assert_eq!(result.document.map(fixtures::json), Some(doc("a", "t")));
}

/// Documents nest at most `MAX_DEPTH` levels, on create and through a
/// patch. Size is the store's check, on the bytes it writes (W4).
#[test]
fn document_depth_limit_is_an_error() {
    let mut deep = Value::Null;
    for _ in 0..=liberty_value::MAX_DEPTH {
        let mut array = Array::builder();
        array.push(deep);
        deep = Value::Array(array.build());
    }
    let mut body = fixtures::doc(&json!({"_id": "a", "_type": "t"}));
    body.as_object_mut().unwrap().insert("deep", deep);
    assert_eq!(
        Document::new(body.clone()).unwrap_err(),
        InvalidDocument::TooDeep
    );
    assert_eq!(
        NewDocument::new(body).unwrap_err(),
        InvalidDocument::TooDeep
    );

    let mut memory = Memory::with(&[doc("a", "t")]);
    let path = "x".to_string().clone() + &".x".repeat(liberty_value::MAX_DEPTH);
    let (_, _, kind) = mutation_error(plan(
        &[patch(json!({"id": "a", "set": {path: 1}}))],
        &mut memory,
    ));
    assert!(matches!(kind, MutationErrorKind::Patch(_)), "{kind:?}");
}

/// Every `_type` rule is `DocumentType`'s, the one every write path
/// applies: a created body and a body a patch makes are both checked
/// before any write (an empty one is none, as `@sanity/client` reads it).
#[test]
fn type_verdict_is_document_types() {
    let overlong = "t".repeat(KeyColumnBounds::MAX_TYPE_BYTES + 1);
    for kind in ["", " ", "post", "a\u{0}b", overlong.as_str()] {
        let expected = match DocumentType::check(kind) {
            Ok(()) => None,
            Err(DocumentTypeError::Empty) => Some(InvalidDocument::MissingType),
            Err(other) => Some(InvalidDocument::InvalidType(other)),
        };
        let created = NewDocument::new(fixtures::doc(&json!({"_id": "a", "_type": kind})));
        assert_eq!(created.err(), expected, "create {kind:?}");
        let mut memory = Memory::with(&[doc("a", "t")]);
        let mutations = [patch(json!({"id": "a", "set": {"_type": kind}}))];
        let patched = plan(&mutations, &mut memory);
        let refused = match patched {
            Ok(_) => None,
            Err(_) => match mutation_error(patched).2 {
                MutationErrorKind::InvalidDocument(invalid) => Some(invalid),
                other => panic!("patch {kind:?}: {other:?}"),
            },
        };
        assert_eq!(refused, expected, "patch {kind:?}");
    }
}

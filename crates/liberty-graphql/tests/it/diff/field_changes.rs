//! Field-level changes: fields of objects and inputs, and query arguments.

use serde_json::{Value, json};

use super::support::{at, breaking, changes, changes_back, dangerous, push, remove};

#[test]
fn optional_input_field_added_is_reported_the_cli_ignores_it() {
    let changes = changes(|s| {
        push(
            s,
            "/types/4/fields",
            json!({"fieldName": "views", "type": "Int"}),
        );
    });
    assert!(changes.breaking.is_empty(), "{:?}", changes.breaking);
    assert_eq!(
        dangerous(&changes),
        [(
            "OPTIONAL_INPUT_FIELD_ADDED",
            "An optional field views on input type PostFilter was added."
        )]
    );
}

#[test]
fn required_input_field_added() {
    let changes = changes(|s| {
        push(
            s,
            "/types/4/fields",
            json!({"fieldName": "views", "type": "Int", "isNullable": false}),
        );
    });
    assert_eq!(
        breaking(&changes),
        [(
            "REQUIRED_INPUT_FIELD_ADDED",
            "A required field views on input type PostFilter was added."
        )]
    );
}

#[test]
fn input_field_removed_and_changed_kind() {
    let removed = changes(|s| remove(s, "/types/4/fields", 0));
    assert_eq!(
        breaking(&removed),
        [("FIELD_REMOVED", "PostFilter.title was removed.")]
    );
    let changed = changes(|s| *at(s, "/types/4/fields/0/type") = json!("Boolean"));
    assert_eq!(
        breaking(&changed),
        [(
            "FIELD_CHANGED_KIND",
            "PostFilter.title changed type from String to Boolean."
        )]
    );
}

#[test]
fn field_removed_and_changed_kind() {
    let removed = changes(|s| remove(s, "/types/0/fields", 1));
    assert_eq!(
        breaking(&removed),
        [("FIELD_REMOVED", "Post.title was removed.")]
    );
    let changed = changes(|s| {
        *at(s, "/types/0/fields/1") =
            json!({"fieldName": "title", "kind": "List", "children": {"type": "String"}});
    });
    assert_eq!(
        breaking(&changed),
        [(
            "FIELD_CHANGED_KIND",
            "Post.title changed type from String to [String]."
        )]
    );
}

#[test]
fn output_field_may_become_non_null_input_may_become_nullable() {
    let non_null_title = |s: &mut Value| at(s, "/types/0/fields/1")["isNullable"] = json!(false);
    assert!(
        changes(non_null_title).is_empty(),
        "String -> String! on an output field is safe"
    );
    let required_title = |s: &mut Value| at(s, "/types/4/fields/0")["isNullable"] = json!(false);
    assert_eq!(
        breaking(&changes(required_title)),
        [(
            "FIELD_CHANGED_KIND",
            "PostFilter.title changed type from String to String!."
        )]
    );
    assert!(
        changes_back(required_title).is_empty(),
        "String! -> String on an input field is safe"
    );
}

#[test]
fn query_arg_removed_and_changed_kind() {
    let removed = changes(|s| remove(s, "/queries/0/args", 0));
    assert_eq!(
        breaking(&removed),
        [("ARG_REMOVED", "Query.allPost arg where was removed.")]
    );
    let changed = changes(|s| at(s, "/queries/0/args/1")["isNullable"] = json!(false));
    assert_eq!(
        breaking(&changed),
        [(
            "ARG_CHANGED_KIND",
            "Query.allPost arg limit has changed type from Int to Int!."
        )]
    );
}

#[test]
fn query_arg_added_optional_and_required() {
    let optional = changes(|s| {
        push(
            s,
            "/queries/0/args",
            json!({"name": "offset", "type": "Int"}),
        );
    });
    assert_eq!(
        dangerous(&optional),
        [(
            "OPTIONAL_ARG_ADDED",
            "An optional arg offset on Query.allPost was added."
        )]
    );
    let required = changes(|s| {
        push(
            s,
            "/queries/0/args",
            json!({"name": "offset", "type": "Int", "isNullable": false}),
        );
    });
    assert_eq!(
        breaking(&required),
        [(
            "REQUIRED_ARG_ADDED",
            "A required arg offset on Query.allPost was added."
        )]
    );
}

//! Type-level changes: types, unions, enums and implemented interfaces.

use liberty_graphql::{ExecutableSchema, diff};
use serde_json::{Value, json};

use super::support::{at, breaking, changes, changes_back, dangerous, push, remove};
use crate::schema::{BLOG, parse};

#[test]
fn type_removed() {
    let changes = changes(|s| remove(s, "/types", 1));
    assert_eq!(breaking(&changes), [("TYPE_REMOVED", "Seo was removed.")]);
}

#[test]
fn standard_scalar_removed_when_no_longer_referenced() {
    let changes = changes(|s| remove(s, "/types/0/fields", 2));
    assert_eq!(
        breaking(&changes),
        [
            (
                "TYPE_REMOVED",
                "Standard scalar Float was removed because it is not referenced anymore."
            ),
            ("FIELD_REMOVED", "Post.rating was removed."),
        ]
    );
}

#[test]
fn type_changed_kind() {
    let changes = changes(|s| {
        *at(s, "/types/1") = json!({"kind": "Enum", "name": "Seo", "values": [{"name": "A"}]});
    });
    assert_eq!(
        breaking(&changes),
        [(
            "TYPE_CHANGED_KIND",
            "Seo changed from an Object type to an Enum type."
        )]
    );
}

#[test]
fn union_member_added_and_removed() {
    let add_seo = |s: &mut Value| push(s, "/types/2/types", json!("Seo"));
    assert_eq!(
        dangerous(&changes(add_seo)),
        [(
            "TYPE_ADDED_TO_UNION",
            "Seo was added to union type PostOrSeo."
        )]
    );
    assert_eq!(
        breaking(&changes_back(add_seo)),
        [(
            "TYPE_REMOVED_FROM_UNION",
            "Seo was removed from union type PostOrSeo."
        )]
    );
}

#[test]
fn enum_value_added_and_removed() {
    let add_desc = |s: &mut Value| push(s, "/types/3/values", json!({"name": "DESC", "value": 2}));
    assert_eq!(
        dangerous(&changes(add_desc)),
        [(
            "VALUE_ADDED_TO_ENUM",
            "DESC was added to enum type SortOrder."
        )]
    );
    assert_eq!(
        breaking(&changes_back(add_desc)),
        [(
            "VALUE_REMOVED_FROM_ENUM",
            "DESC was removed from enum type SortOrder."
        )]
    );
}

#[test]
fn implemented_interface_added_and_removed() {
    let drop_document = |s: &mut Value| remove(s, "/types/0/interfaces", 0);
    assert_eq!(
        breaking(&changes(drop_document)),
        [(
            "IMPLEMENTED_INTERFACE_REMOVED",
            "Post no longer implements interface Document."
        )]
    );
    assert_eq!(
        dangerous(&changes_back(drop_document)),
        [(
            "IMPLEMENTED_INTERFACE_ADDED",
            "Document added to interfaces implemented by Post."
        )]
    );
}

#[test]
fn blog_spec_against_itself_is_empty() {
    let blog = parse(BLOG).expect("parses");
    let schema = ExecutableSchema::build(&blog).expect("builds");
    assert!(diff(&schema, &schema).is_empty());
}

//! The diff tests' base specification and the edits and views they use.

use liberty_graphql::{ExecutableSchema, SchemaChanges, diff};
use serde_json::{Value, json};

use crate::schema::parse;

/// A small gen3 specification: `Post` (implements `Document`), `Seo`, the
/// union `PostOrSeo`, the enum `SortOrder`, the input `PostFilter` and the
/// query `allPost(where, limit)`.
pub(super) fn base() -> Value {
    json!({
        "generation": "gen3",
        "interfaces": [{"kind": "Interface", "name": "Document",
                        "fields": [{"fieldName": "_id", "type": "ID"}]}],
        "queries": [{"fieldName": "allPost", "filter": "_type == \"post\"",
                     "type": {"kind": "List", "children": {"type": "Post"}},
                     "args": [{"name": "where", "type": "PostFilter"},
                              {"name": "limit", "type": "Int"}]}],
        "types": [
            {"kind": "Type", "name": "Post", "interfaces": ["Document"], "fields": [
                {"fieldName": "_id", "type": "ID"},
                {"fieldName": "title", "type": "String"},
                {"fieldName": "rating", "type": "Float"}]},
            {"kind": "Type", "name": "Seo", "fields": [{"fieldName": "title", "type": "String"}]},
            {"kind": "Union", "name": "PostOrSeo", "types": ["Post"]},
            {"kind": "Enum", "name": "SortOrder", "values": [{"name": "ASC", "value": 1}]},
            {"kind": "InputObject", "name": "PostFilter",
             "fields": [{"fieldName": "title", "type": "String"},
                        {"fieldName": "_id", "type": "ID"}]}
        ]
    })
}

pub(super) fn schema(spec: &Value) -> ExecutableSchema {
    let spec = parse(&spec.to_string()).expect("the test specification parses");
    ExecutableSchema::build(&spec).expect("the test specification builds")
}

/// The changes from `base()` to `base()` edited by `edit`.
pub(super) fn changes(edit: impl FnOnce(&mut Value)) -> SchemaChanges {
    let mut new = base();
    edit(&mut new);
    diff(&schema(&base()), &schema(&new))
}

/// The changes from `base()` edited by `edit` back to `base()`.
pub(super) fn changes_back(edit: impl FnOnce(&mut Value)) -> SchemaChanges {
    let mut old = base();
    edit(&mut old);
    diff(&schema(&old), &schema(&base()))
}

pub(super) fn breaking(changes: &SchemaChanges) -> Vec<(&'static str, &str)> {
    changes
        .breaking
        .iter()
        .map(|c| (c.kind.name(), c.description.as_str()))
        .collect()
}

pub(super) fn dangerous(changes: &SchemaChanges) -> Vec<(&'static str, &str)> {
    changes
        .dangerous
        .iter()
        .map(|c| (c.kind.name(), c.description.as_str()))
        .collect()
}

pub(super) fn at<'v>(spec: &'v mut Value, pointer: &str) -> &'v mut Value {
    spec.pointer_mut(pointer)
        .unwrap_or_else(|| panic!("`{pointer}` is in the base specification"))
}

pub(super) fn push(spec: &mut Value, pointer: &str, item: Value) {
    at(spec, pointer)
        .as_array_mut()
        .expect("an array")
        .push(item);
}

pub(super) fn remove(spec: &mut Value, pointer: &str, index: usize) {
    at(spec, pointer)
        .as_array_mut()
        .expect("an array")
        .remove(index);
}

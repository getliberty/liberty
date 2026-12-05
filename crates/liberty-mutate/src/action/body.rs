//! Document bodies moved between ids or changed by an action: a copy under
//! another `_id`, the `_system.delete` mark, and references strengthened
//! on publish.
//!
//! Strengthening: Studio saves a reference to a document that is not
//! published yet as weak, marked `_strengthenOnPublish`; publishing turns
//! it into a strong reference (drops the marker, and `_weak` unless the
//! marker asks to keep it weak). The rule is Studio's own publish
//! operation (`strengthenOnPublish` in
//! `sanity/src/core/store/document/document-pair/operations/publish.ts`),
//! which the publish action replaced on the server; unverified until
//! reference-oracle case `action-publish-strengthen` is recorded.
//! One read-only walk of the body, O(nodes); only the objects and arrays
//! on the path to a marked reference are rebuilt, every other subtree
//! stays shared.

use liberty_core::{DocumentId, Rev};
use liberty_value::{Array, Object, Value};

use crate::action::error::{ActionError, ActionErrorKind, StoredFault, at};
use crate::transaction::{StripSet, copy_without_fields};

const MARKER: &str = "_strengthenOnPublish";

/// `body`, the document `from`, as the body of a new write of `to` for
/// action `index`: `_id` replaced in place (appended to a body without
/// one); `_updatedAt` and `_rev`
/// dropped, so the transaction stamps the copy (Studio's operations
/// `omit` `_updatedAt` the same way); server-managed `_system` dropped;
/// every other key kept in order. One pass over the top-level keys;
/// nested values are shared.
pub(crate) fn copy_to<E>(
    index: usize,
    from: &DocumentId,
    body: &Value,
    to: &DocumentId,
) -> Result<Value, ActionError<E>> {
    let object = body
        .as_object()
        .ok_or_else(|| at(index)(StoredFault::NotAnObject.of(from)))?;
    let mut built = copy_without_fields(object, StripSet::ActionCopy);
    // Replaces a copied `_id` in place, or appends one.
    built.insert("_id", Value::from(to.to_string()));
    Ok(Value::Object(built.build()))
}

/// `copy`, a version made from document `base` at revision `rev`, with
/// `_system.base` naming them, as the hosted API stores it (oracle
/// `version-create-existing`; Studio's version diff reads it). `copy` is
/// [`copy_to`]'s, so it has no `_system` of its own.
pub(crate) fn with_base(mut copy: Value, base: &DocumentId, rev: &Rev) -> Value {
    if let Some(object) = copy.as_object_mut() {
        let mut origin = Object::new();
        origin.insert("id", Value::from(base.to_string()));
        origin.insert("rev", Value::from(rev.to_string()));
        let mut system = Object::new();
        system.insert("base", Value::Object(origin));
        object.insert("_system", Value::Object(system));
    }
    copy
}

/// `body`, the version `id`, with `_system.delete: true`, keeping the
/// other `_system` fields. A body that is not an object is a broken store
/// invariant; a `_system` that is not one is a client's write
/// (`SystemNotAnObject`), refused instead of overwritten.
pub(crate) fn mark_for_unpublish(
    id: &DocumentId,
    mut body: Value,
) -> Result<Value, ActionErrorKind> {
    let object = body
        .as_object_mut()
        .ok_or_else(|| StoredFault::NotAnObject.of(id))?;
    let mut system = match object.get("_system") {
        Some(Value::Object(system)) => system.clone(),
        None => Object::new(),
        Some(_) => return Err(ActionErrorKind::SystemNotAnObject { id: id.clone() }),
    };
    system.insert("delete", Value::Bool(true));
    object.insert("_system", Value::Object(system));
    Ok(body)
}

/// `body` with every marked reference strengthened, or `None` when it has
/// none (the common case: nothing is copied).
pub(crate) fn strengthen(body: &Value) -> Option<Value> {
    match body {
        Value::Object(object) if is_reference(object) => strengthen_reference(object),
        Value::Object(object) => {
            let changes = changed_children(object.iter().map(|(_, child)| child));
            (!changes.is_empty()).then(|| {
                let mut built = Object::builder();
                let values = merge(object.iter().map(|(_, child)| child), changes);
                for ((key, _), value) in object.iter().zip(values) {
                    built.insert(key.clone(), value);
                }
                Value::Object(built.build())
            })
        }
        Value::Array(array) => {
            let changes = changed_children(array.iter());
            (!changes.is_empty()).then(|| {
                let mut built = Array::builder();
                for value in merge(array.iter(), changes) {
                    built.push(value);
                }
                Value::Array(built.build())
            })
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
    }
}

/// `isReference` of `@sanity/types`: an object with a string `_ref`.
fn is_reference(object: &Object) -> bool {
    matches!(object.get("_ref"), Some(Value::String(_)))
}

/// A reference is not walked into; only its own marker counts.
fn strengthen_reference(reference: &Object) -> Option<Value> {
    let marker = reference.get(MARKER).filter(|marker| truthy(marker))?;
    let keep_weak = marker.get("weak").is_some_and(truthy);
    let mut built = Object::builder();
    for (key, value) in reference.iter() {
        if key.as_str() != MARKER && (keep_weak || key.as_str() != "_weak") {
            built.insert(key.clone(), value.clone());
        }
    }
    Some(Value::Object(built.build()))
}

/// The strengthened children, by position, in order.
fn changed_children<'a>(children: impl Iterator<Item = &'a Value>) -> Vec<(usize, Value)> {
    children
        .enumerate()
        .filter_map(|(at, child)| strengthen(child).map(|changed| (at, changed)))
        .collect()
}

/// `children` with the `changes` substituted: O(1) clones of the others.
fn merge<'a>(
    children: impl Iterator<Item = &'a Value>,
    changes: Vec<(usize, Value)>,
) -> impl Iterator<Item = Value> {
    let mut changes = changes.into_iter().peekable();
    children.enumerate().map(move |(at, child)| {
        match changes.next_if(|(changed_at, _)| *changed_at == at) {
            Some((_, changed)) => changed,
            None => child.clone(),
        }
    })
}

/// JavaScript truthiness, as the `if` tests of the original.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::String(text) => !text.as_str().is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The copy is named `to` whether or not the body named its document,
    /// keeps the other keys in order and drops what the server stamps.
    #[test]
    fn a_copy_is_named_by_its_new_id() {
        let (from, to): (DocumentId, DocumentId) =
            ("drafts.a".parse().unwrap(), "a".parse().unwrap());
        for (body, expected) in [
            (
                r#"{"_type":"t","_id":"drafts.a","n":1,"_rev":"r","_updatedAt":"x","_system":{}}"#,
                r#"{"_type":"t","_id":"a","n":1}"#,
            ),
            (r#"{"_type":"t","n":1}"#, r#"{"_type":"t","n":1,"_id":"a"}"#),
        ] {
            let copy = copy_to::<()>(0, &from, &body.parse().unwrap(), &to).unwrap();
            assert_eq!(copy.to_json_string(), expected, "{body}");
        }
    }

    /// JavaScript's falsy JSON values are `null`, `false`, `0`, `-0` and
    /// `""`; every other one is truthy, `"0"`, `"false"`, `[]` and `{}`
    /// included.
    #[test]
    fn truthy_is_javascripts() {
        let falsy = ["null", "false", "0", "-0", r#""""#];
        let truthy_ones = ["true", "1", "-1", "0.5", r#""0""#, r#""false""#, "[]", "{}"];
        for text in falsy {
            assert!(!truthy(&text.parse().unwrap()), "{text}");
        }
        for text in truthy_ones {
            assert!(truthy(&text.parse().unwrap()), "{text}");
        }
    }
}

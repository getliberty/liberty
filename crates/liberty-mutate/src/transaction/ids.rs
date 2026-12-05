//! Generated identifiers: ids for `create` without a full `_id`, and
//! `_key`s for keyless array items (`autoGenerateArrayKeys`). The crate
//! draws no randomness itself; the caller's [`IdGenerator`] does.

use liberty_core::DocumentId;
use liberty_value::{Str, Value};

use crate::transaction::document::InvalidDocument;

/// Where generated identifiers come from (the server draws random ones;
/// tests a sequence).
pub trait IdGenerator {
    /// A fresh document id, or the part after an id prefix such as
    /// `drafts.`: ASCII letters, digits and `-` only (Sanity generates a
    /// UUID).
    fn document_id(&mut self) -> Str;

    /// A fresh `_key` for an array item, unique within its array.
    fn array_key(&mut self) -> Str;
}

/// `autoGenerateArrayKeys`: whether keyless objects in arrays get a
/// generated `_key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrayKeys {
    /// Arrays are written as sent (the default).
    #[default]
    AsSent,
    /// Every object in an array without a `_key` gets a generated one,
    /// appended to its fields.
    Generate,
}

/// `prefix` (empty, or an id prefix such as `drafts.`) plus a generated
/// id. One allocation (the id's text).
pub(crate) fn generated_id(
    ids: &mut dyn IdGenerator,
    prefix: &str,
) -> Result<DocumentId, InvalidDocument> {
    let generated = ids.document_id();
    let mut text = String::with_capacity(prefix.len() + generated.len());
    text.push_str(prefix);
    text.push_str(&generated);
    Ok(text.parse()?)
}

/// Gives every keyless object inside an array of `value` a generated
/// `_key`. Copies only the containers on the way to an object that gets
/// one. A read-only pass decides each descent, so the cost is O(n · d) for
/// n values nested d deep (d ≤ [`liberty_value::MAX_DEPTH`]); a value
/// that needs nothing costs one O(n) pass.
pub(crate) fn add_missing_keys(value: &mut Value, ids: &mut dyn IdGenerator) {
    match value {
        Value::Array(items) => {
            for position in 0..items.len() {
                let Some(item) = items.get(position) else {
                    continue;
                };
                let keyless = is_keyless_object(item);
                if !keyless && !needs_keys(item) {
                    continue;
                }
                let Some(item) = items.get_mut(position) else {
                    continue;
                };
                if let (true, Value::Object(object)) = (keyless, &mut *item) {
                    object.insert("_key", Value::String(ids.array_key()));
                }
                add_missing_keys(item, ids);
            }
        }
        Value::Object(object) => {
            for position in 0..object.len() {
                let needs = object
                    .get_index(position)
                    .is_some_and(|(_, child)| needs_keys(child));
                if let (true, Some(child)) = (needs, object.get_index_mut(position)) {
                    add_missing_keys(child, ids);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// Whether some array inside `value` holds a keyless object. O(n).
pub(crate) fn needs_keys(value: &Value) -> bool {
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| is_keyless_object(item) || needs_keys(item)),
        Value::Object(object) => object.iter().any(|(_, child)| needs_keys(child)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

fn is_keyless_object(value: &Value) -> bool {
    value.as_object().is_some_and(|o| o.get("_key").is_none())
}

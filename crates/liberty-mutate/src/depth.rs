//! How deeply a document nests, against [`liberty_value::MAX_DEPTH`] (the
//! one home of the document depth limit).

use liberty_value::{MAX_DEPTH, Value};

use crate::error::{Error, LimitKind};

/// Refuses a document that nests deeper than [`MAX_DEPTH`] (a document
/// object is 1, an object in one of its fields 2, and so on). Parsing a
/// document already enforces the limit; this is for documents built in
/// code before they enter the store. [`crate::apply`] assumes it holds.
/// Iterative, so any depth is safe to check. Sanity's own limit is
/// unverified: settle with reference-oracle case `document-depth-limit`.
pub fn check_document_depth(doc: &Value) -> Result<(), Error> {
    if exceeds(doc, MAX_DEPTH) {
        return Err(Error::Limit {
            op: None,
            path: None,
            kind: LimitKind::DocumentDepth,
        });
    }
    Ok(())
}

/// How deeply `value` nests (0 for a scalar); iterative.
pub(crate) fn of(value: &Value) -> usize {
    if !is_container(value) {
        return 0;
    }
    let mut deepest = 0;
    let mut stack: Vec<(&Value, usize)> = vec![(value, 1)];
    while let Some((value, depth)) = stack.pop() {
        if !push_children(value, depth, &mut stack) {
            continue;
        }
        deepest = deepest.max(depth);
    }
    deepest
}

/// Whether `value` nests deeper than `max`; iterative, so any depth is
/// safe to check.
pub(crate) fn exceeds(value: &Value, max: usize) -> bool {
    if !is_container(value) {
        return false;
    }
    let mut stack: Vec<(&Value, usize)> = vec![(value, 1)];
    while let Some((value, depth)) = stack.pop() {
        if depth > max && is_container(value) {
            return true;
        }
        push_children(value, depth, &mut stack);
    }
    false
}

/// Pushes the container children of `value` (at `depth`) one level down;
/// whether `value` is a container.
fn push_children<'v>(value: &'v Value, depth: usize, stack: &mut Vec<(&'v Value, usize)>) -> bool {
    let below = |v: &&Value| is_container(v);
    match value {
        Value::Array(items) => {
            stack.extend(items.iter().filter(below).map(|v| (v, depth + 1)));
        }
        Value::Object(map) => {
            stack.extend(
                map.iter()
                    .map(|(_, v)| v)
                    .filter(below)
                    .map(|v| (v, depth + 1)),
            );
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => return false,
    }
    true
}

fn is_container(value: &Value) -> bool {
    matches!(value, Value::Array(_) | Value::Object(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Value {
        text.parse()
            .unwrap_or_else(|e| panic!("test JSON {text}: {e}"))
    }

    #[test]
    fn counts_containers() {
        assert!(!exceeds(&json("1"), 0));
        assert!(!exceeds(&json(r#"{"a": {"b": 1}}"#), 2));
        assert!(exceeds(&json(r#"{"a": {"b": {}}}"#), 2));
        assert!(exceeds(&json("[[[]]]"), 2));
        assert_eq!(of(&json("1")), 0);
        assert_eq!(of(&json(r#"{"a": [1, {"b": []}], "c": {}}"#)), 4);
    }
}

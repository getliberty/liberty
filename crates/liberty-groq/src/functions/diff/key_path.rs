//! Key paths into a value (groq-js `evaluator/keyPath.ts`), used only by
//! `diff::`/`delta::`.
//!
//! groq-js reads paths with JavaScript property access. The parts that
//! matter for JSON values are ported; `unverified:` JavaScript-only quirks
//! (`array.length`, `array["0"]`, `object[0]`, prototype keys) are not, since
//! selectors build index segments only for arrays and key segments only from
//! attribute names.

use crate::value::{Key, Value};

/// One step of a [`KeyPath`]: an attribute or an array index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Segment {
    Key(Key),
    Index(usize),
}

/// A path from a document to one of its values.
pub(super) type KeyPath = Vec<Segment>;

/// The value at `path` in `root`; `None` is JavaScript `undefined` (missing),
/// which groq-js `deepEqual` tells apart from `null`.
///
/// groq-js `valueAtPath` (`keyPath.ts:5-19`) stops at the first falsy value
/// (`if (!current) break`) and returns it, so `{"a": 0}` at `a.b` is `0`,
/// not missing. O(|path|).
pub(super) fn value_at<'v>(root: &'v Value, path: &[Segment]) -> Option<&'v Value> {
    let mut current = Some(root);
    for segment in path {
        current = match (current, segment) {
            (Some(Value::Object(object)), Segment::Key(key)) => object.get(key),
            (Some(Value::Array(items)), Segment::Index(index)) => items.get(*index),
            _ => None,
        };
        if !truthy(current) {
            break;
        }
    }
    current
}

/// JavaScript truthiness of a value read from JSON.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => *n != 0.0,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_) | Value::DateTime(_) | Value::Path(_)) => true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Segment, value_at};
    use crate::value::{Key, Value};

    fn key(name: &str) -> Segment {
        Segment::Key(Key::from(name))
    }

    #[test]
    fn value_at_stops_at_falsy_values() {
        let doc = Value::from(json!({"a": {"b": [1, 2]}, "z": 0, "n": null}));
        assert_eq!(
            value_at(&doc, &[key("a"), key("b"), Segment::Index(1)]),
            Some(&Value::from(2.0))
        );
        assert_eq!(
            value_at(&doc, &[key("z"), key("q")]),
            Some(&Value::from(0.0))
        );
        assert_eq!(value_at(&doc, &[key("n"), key("q")]), Some(&Value::Null));
        assert_eq!(value_at(&doc, &[key("missing"), key("q")]), None);
        assert_eq!(value_at(&doc, &[]), Some(&doc));
    }
}

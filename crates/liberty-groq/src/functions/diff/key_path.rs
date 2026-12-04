//! Key paths into a value and the paths where two values differ (groq-js
//! `evaluator/keyPath.ts`), used only by `diff::`/`delta::`.
//!
//! groq-js reads paths with JavaScript property access. The parts that
//! matter for JSON values are ported; `unverified:` JavaScript-only quirks
//! (`array.length`, `array["0"]`, `object[0]`, prototype keys) are not, since
//! selectors build index segments only for arrays and key segments only from
//! attribute names.

use std::ops::ControlFlow;

use super::changed::deep_equal;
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

/// Whether `path` begins with `prefix` (groq-js `startsWith`, `keyPath.ts:21-23`).
pub(super) fn starts_with(path: &[Segment], prefix: &[Segment]) -> bool {
    path.get(..prefix.len()) == Some(prefix)
}

/// Calls `visit` with every path where `before` and `after` differ, until it
/// breaks (groq-js `diffKeyPaths`, `keyPath.ts:25-73`). Missing values are
/// `null` there (`fromJS(undefined)`). A path is reported when the types
/// differ, scalars differ, or arrays differ in length; objects and
/// same-length arrays that are not deep-equal are descended into.
///
/// groq-js walks breadth-first; the only caller asks whether *any* reported
/// path is outside a selection, which does not depend on the order, so this
/// walks depth-first with one reused path buffer. O(n·d) for n values of
/// depth d: like groq-js it checks deep equality before descending.
pub(super) fn diff_paths(
    before: &Value,
    after: &Value,
    visit: &mut dyn FnMut(&[Segment]) -> ControlFlow<()>,
) -> ControlFlow<()> {
    walk(before, after, &mut Vec::new(), visit)
}

fn walk(
    before: &Value,
    after: &Value,
    path: &mut KeyPath,
    visit: &mut dyn FnMut(&[Segment]) -> ControlFlow<()>,
) -> ControlFlow<()> {
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            if deep_equal(Some(before), Some(after)) {
                return ControlFlow::Continue(());
            }
            // groq-js: `new Set(Object.keys(after).concat(Object.keys(before)))`.
            let keys = a.keys().chain(b.keys().filter(|key| !a.contains_key(*key)));
            for key in keys {
                path.push(Segment::Key(key.clone()));
                let child_before = b.get(key).unwrap_or(&Value::Null);
                let child_after = a.get(key).unwrap_or(&Value::Null);
                let flow = walk(child_before, child_after, path, visit);
                path.pop();
                flow?;
            }
            ControlFlow::Continue(())
        }
        (Value::Array(b), Value::Array(a)) => {
            if a.len() != b.len() {
                return visit(path);
            }
            if deep_equal(Some(before), Some(after)) {
                return ControlFlow::Continue(());
            }
            for (index, (child_before, child_after)) in b.iter().zip(a.iter()).enumerate() {
                path.push(Segment::Index(index));
                let flow = walk(child_before, child_after, path, visit);
                path.pop();
                flow?;
            }
            ControlFlow::Continue(())
        }
        // Scalars: different types or different values. `unverified:`
        // datetimes and paths compare by value (groq-js `DateTime.equals`;
        // paths cannot come from JSON).
        _ if before == after => ControlFlow::Continue(()),
        _ => visit(path),
    }
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    use serde_json::json;

    use super::{Segment, diff_paths, starts_with, value_at};
    use crate::value::{Key, Value};

    fn key(name: &str) -> Segment {
        Segment::Key(Key::from(name))
    }

    fn none() -> Vec<Vec<Segment>> {
        Vec::new()
    }

    fn diffs(before: serde_json::Value, after: serde_json::Value) -> Vec<Vec<Segment>> {
        let mut out = Vec::new();
        let flow = diff_paths(&Value::from(before), &Value::from(after), &mut |path| {
            out.push(path.to_vec());
            ControlFlow::Continue(())
        });
        assert_eq!(flow, ControlFlow::Continue(()));
        out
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

    #[test]
    fn starts_with_compares_segments_strictly() {
        assert!(starts_with(&[key("a"), key("b")], &[key("a")]));
        assert!(starts_with(&[key("a")], &[]));
        assert!(!starts_with(&[key("a")], &[key("a"), key("b")]));
        assert!(!starts_with(&[key("0")], &[Segment::Index(0)]));
    }

    #[test]
    fn diff_paths_reports_leaves_and_length_changes() {
        assert_eq!(diffs(json!({"a": 1}), json!({"a": 1})), none());
        assert_eq!(
            diffs(json!({"a": 1}), json!({"a": 2})),
            vec![vec![key("a")]]
        );
        assert_eq!(diffs(json!({"a": 1}), json!({})), vec![vec![key("a")]]);
        assert_eq!(
            diffs(json!({"a": [1]}), json!({"a": [1, 2]})),
            vec![vec![key("a")]]
        );
        assert_eq!(
            diffs(json!({"a": [1, 2]}), json!({"a": [1, 3]})),
            vec![vec![key("a"), Segment::Index(1)]]
        );
        assert_eq!(diffs(json!(1), json!("1")), vec![Vec::<Segment>::new()]);
        // Missing and null are both `null` here.
        assert_eq!(diffs(json!({"a": null}), json!({})), none());
    }

    #[test]
    fn diff_paths_stops_when_asked() {
        let mut seen = 0;
        let flow = diff_paths(
            &Value::from(json!({"a": 1, "b": 1})),
            &Value::from(json!({"a": 2, "b": 2})),
            &mut |_| {
                seen += 1;
                ControlFlow::Break(())
            },
        );
        assert_eq!((flow, seen), (ControlFlow::Break(()), 1));
    }
}

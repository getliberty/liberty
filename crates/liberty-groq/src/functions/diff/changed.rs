//! `changedAny` / `changedOnly`, shared by `diff::` and `delta::` (groq-js
//! `evaluator/functions/diff.ts`), and the deep equality they use.

use std::ops::ControlFlow;

use super::key_path::{KeyPath, Segment, diff_paths, starts_with, value_at};
use super::selector::paths;
use crate::Error;
use crate::eval::{Evaluator, Scope, Shape};
use crate::ir::Selector;
use crate::source::DocumentSource;
use crate::value::{Value, scalar_values};

/// Whether any value the selector picks differs between `before` and
/// `after` (groq-js `changedAny`, `diff.ts:11-55`): the selector is
/// evaluated on both; a different number of paths is a change; a path
/// through an array index is a change unless both sides have arrays of the
/// same length there; otherwise the values at each `before` path are
/// compared with [`deep_equal`]. O(p·(l + v)) for p paths of length l over
/// values of size v.
pub(crate) fn changed_any<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    before: &Value,
    after: &Value,
    selector: &Selector,
    scope: &Scope<'_>,
) -> Result<bool, Error> {
    let mut before_paths = Vec::new();
    paths(ev, selector, before, scope, &mut before_paths)?;
    let mut after_paths = Vec::new();
    paths(ev, selector, after, scope, &mut after_paths)?;
    if before_paths.len() != after_paths.len() {
        return Ok(true);
    }
    // Each path compares at most both values whole (SEC-15): their nodes,
    // and the text of their strings and keys (C2).
    let (b, a) = (Shape::of(before), Shape::of(after));
    let paths = before_paths.len();
    ev.visit(paths.saturating_mul(b.nodes.saturating_add(a.nodes)))?;
    ev.work(paths.saturating_mul(b.bytes.saturating_add(a.bytes)))?;
    Ok(before_paths
        .iter()
        .any(|path| path_changed(before, after, path)))
}

fn path_changed(before: &Value, after: &Value, path: &KeyPath) -> bool {
    let arrays_differ = path.iter().enumerate().any(|(i, segment)| {
        matches!(segment, Segment::Index(_)) && {
            let prefix = &path[..i];
            match (value_at(before, prefix), value_at(after, prefix)) {
                (Some(Value::Array(b)), Some(Value::Array(a))) => b.len() != a.len(),
                _ => true,
            }
        }
    });
    arrays_differ || !deep_equal(value_at(before, path), value_at(after, path))
}

/// Whether every difference between `before` and `after` lies under a path
/// the selector picks in `before` (groq-js `changedOnly`, `diff.ts:57-83`);
/// stops at the first difference outside the selection. O(d·p·l) for d
/// differing paths.
pub(crate) fn changed_only<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    before: &Value,
    after: &Value,
    selector: &Selector,
    scope: &Scope<'_>,
) -> Result<bool, Error> {
    let mut selected = Vec::new();
    paths(ev, selector, before, scope, &mut selected)?;
    // The walk checks deep equality at every level it descends (SEC-15).
    let (b, a) = (Shape::of(before), Shape::of(after));
    let depth = b.depth.max(a.depth);
    ev.visit(b.nodes.saturating_add(a.nodes).saturating_mul(depth))?;
    ev.work(b.bytes.saturating_add(a.bytes).saturating_mul(depth))?;
    let flow = diff_paths(before, after, &mut |diff_path| {
        if selected
            .iter()
            .any(|selected| starts_with(diff_path, selected))
        {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    });
    Ok(flow.is_continue())
}

/// groq-js `deepEqual` (`equality.ts:20-36`) on JSON-shaped values, with
/// `None` for JavaScript `undefined`. Used by `diff::`/`delta::` only: it is
/// **not** GROQ `==` ([`crate::equal`]), which is false for arrays and
/// objects. Here `null` and missing differ; arrays and objects compare by
/// their keys, so (as in JavaScript) `[]` equals `{}` and `["x"]` equals
/// `{"0": "x"}`; scalars compare with `===`. `unverified:` datetimes and
/// paths compare by value. O(size of the smaller value).
pub(super) fn deep_equal(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (None, Some(_)) | (Some(_), None) => false,
        (Some(a), Some(b)) => match (Keyed::of(a), Keyed::of(b)) {
            (Some(a), Some(b)) => a.len() == b.len() && a.all_equal(&b),
            (None, None) => a == b,
            (Some(_), None) | (None, Some(_)) => false,
        },
    }
}

/// An array or object seen as JavaScript's `Object.keys` sees it.
enum Keyed<'v> {
    Array(&'v [Value]),
    Object(&'v crate::value::Object),
}

impl<'v> Keyed<'v> {
    fn of(value: &'v Value) -> Option<Self> {
        match value {
            Value::Array(items) => Some(Self::Array(items)),
            Value::Object(object) => Some(Self::Object(object)),
            scalar_values!() => None,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Array(items) => items.len(),
            Self::Object(object) => object.len(),
        }
    }

    /// Every key of `self` holds a deep-equal value in `other` (lengths are
    /// already equal).
    fn all_equal(&self, other: &Keyed<'_>) -> bool {
        match (self, other) {
            (Self::Array(a), Keyed::Array(b)) => a
                .iter()
                .zip(b.iter())
                .all(|(a, b)| deep_equal(Some(a), Some(b))),
            (Self::Object(a), Keyed::Object(b)) => a
                .iter()
                .all(|(key, value)| deep_equal(Some(value), b.get(key))),
            (Self::Array(a), Keyed::Object(b)) => a
                .iter()
                .enumerate()
                .all(|(i, value)| deep_equal(Some(value), b.get(i.to_string().as_str()))),
            (Self::Object(a), Keyed::Array(b)) => a.iter().all(|(key, value)| {
                deep_equal(
                    Some(value),
                    array_index(key.as_str()).and_then(|i| b.get(i)),
                )
            }),
        }
    }
}

/// The array index a JavaScript property name denotes (`"0"`, `"12"`; not
/// `"01"` or `"-1"`).
fn array_index(name: &str) -> Option<usize> {
    let canonical = name == "0" || (!name.starts_with('0') && !name.is_empty());
    if canonical && name.bytes().all(|b| b.is_ascii_digit()) {
        name.parse().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::deep_equal;
    use crate::value::Value;

    fn eq(a: serde_json::Value, b: serde_json::Value) -> bool {
        deep_equal(Some(&Value::from(a)), Some(&Value::from(b)))
    }

    #[test]
    fn deep_equal_follows_groq_js() {
        assert!(eq(
            json!({"a": [1, {"b": null}]}),
            json!({"a": [1, {"b": null}]})
        ));
        assert!(!eq(json!({"a": 1}), json!({"a": 1, "b": 1})));
        assert!(!eq(json!({"a": 1}), json!({"b": 1})));
        assert!(!eq(json!(1), json!("1")));
        assert!(eq(json!([]), json!({})));
        assert!(eq(json!(["x"]), json!({"0": "x"})));
        assert!(!eq(json!(["x"]), json!({"00": "x"})));
        assert!(!eq(json!([]), json!(null)));
        assert!(deep_equal(None, None));
        assert!(!deep_equal(None, Some(&Value::Null)));
    }
}

//! [`Selection`]: the paths a selector picked, as the tree `changedOnly`
//! walks beside the two values.

use std::collections::HashMap;

use super::changed::deep_equal;
use super::key_path::{KeyPath, Segment};
use crate::value::{Key, Value};

/// A set of key paths by their segments: from the root, what is selected
/// below each attribute and index.
#[derive(Debug, Default)]
pub(super) struct Selection {
    /// A path ends here: this value is selected, with all it holds.
    whole: bool,
    keys: HashMap<Key, Selection>,
    indices: HashMap<usize, Selection>,
}

impl Selection {
    /// The most bytes [`of`](Self::of)`(paths)` holds: a node per segment,
    /// beside its key or index. O(paths).
    pub(super) fn bytes(paths: &[KeyPath]) -> usize {
        let segments = paths.iter().map(Vec::len).sum::<usize>();
        segments.saturating_mul(size_of::<(Key, Self)>())
    }

    /// The selection of `paths`. O(their segments).
    pub(super) fn of(paths: Vec<KeyPath>) -> Self {
        let mut root = Self::default();
        for path in paths {
            let end = path
                .into_iter()
                .fold(&mut root, |at, segment| match segment {
                    Segment::Key(key) => at.keys.entry(key).or_default(),
                    Segment::Index(index) => at.indices.entry(index).or_default(),
                });
            end.whole = true;
        }
        root
    }
}

/// Whether every path where `before` and `after` differ lies under a
/// selected one, `at` being the selection at these values (`None` once no
/// selected path leads here); stops at the first that does not.
///
/// The paths are groq-js `diffKeyPaths` (`keyPath.ts:25-73`): missing
/// values are `null` (`fromJS(undefined)`); a path is reported when the
/// types differ, scalars differ, or arrays differ in length; objects and
/// same-length arrays that are not deep-equal are descended into. groq-js
/// walks breadth-first and tests each path against every selected one;
/// whether *any* lies outside depends on neither, so this walks depth-first
/// and steps through the selection as it goes: O(n·d) for n values of depth
/// d (deep equality is checked before descending, as there), however many
/// paths are selected.
pub(super) fn differs_only_in(at: Option<&Selection>, before: &Value, after: &Value) -> bool {
    if at.is_some_and(|at| at.whole) {
        return true;
    }
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            // groq-js: `new Set(Object.keys(after).concat(Object.keys(before)))`.
            let mut keys = a.keys().chain(b.keys().filter(|key| !a.contains_key(*key)));
            deep_equal(Some(before), Some(after))
                || keys.all(|key| {
                    let below = at.and_then(|at| at.keys.get(key));
                    let child_before = b.get(key).unwrap_or(&Value::Null);
                    let child_after = a.get(key).unwrap_or(&Value::Null);
                    differs_only_in(below, child_before, child_after)
                })
        }
        (Value::Array(b), Value::Array(a)) if a.len() == b.len() => {
            deep_equal(Some(before), Some(after))
                || b.iter().zip(a.iter()).enumerate().all(|(index, (b, a))| {
                    let below = at.and_then(|at| at.indices.get(&index));
                    differs_only_in(below, b, a)
                })
        }
        (Value::Array(_), Value::Array(_)) => false,
        // Scalars: different types or different values. `unverified:`
        // datetimes and paths compare by value (groq-js `DateTime.equals`;
        // paths cannot come from JSON).
        _ => before == after,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value as Json, json};

    use super::{Selection, deep_equal, differs_only_in};
    use crate::functions::diff::key_path::{KeyPath, Segment};
    use crate::value::{Key, Value};

    fn key(name: &str) -> Segment {
        Segment::Key(Key::from(name))
    }

    /// groq-js as written: every path where the values differ, in a list.
    fn diffs(before: &Value, after: &Value, path: &mut KeyPath, out: &mut Vec<KeyPath>) {
        let mut child = |segment: Segment, b: &Value, a: &Value| {
            path.push(segment);
            diffs(b, a, path, out);
            path.pop();
        };
        match (before, after) {
            _ if deep_equal(Some(before), Some(after)) && !scalar_pair(before, after) => {}
            (Value::Object(b), Value::Object(a)) => {
                for name in a
                    .keys()
                    .chain(b.keys().filter(|name| !a.contains_key(*name)))
                {
                    let side = |object: &crate::value::Object| {
                        object.get(name).cloned().unwrap_or(Value::Null)
                    };
                    child(Segment::Key(name.clone()), &side(b), &side(a));
                }
            }
            (Value::Array(b), Value::Array(a)) if a.len() == b.len() => {
                for (index, (b, a)) in b.iter().zip(a.iter()).enumerate() {
                    child(Segment::Index(index), b, a);
                }
            }
            _ if before == after => {}
            _ => out.push(path.clone()),
        }
    }

    /// An array beside an object: `deep_equal` compares them by their keys
    /// (`[]` equals `{}`), the difference of their types does not.
    fn scalar_pair(before: &Value, after: &Value) -> bool {
        matches!(
            (before, after),
            (Value::Array(_), Value::Object(_)) | (Value::Object(_), Value::Array(_))
        )
    }

    fn listed(before: Json, after: Json) -> Vec<KeyPath> {
        let mut out = Vec::new();
        let (before, after) = (Value::from(before), Value::from(after));
        diffs(&before, &after, &mut Vec::new(), &mut out);
        out
    }

    fn only_in(paths: &[KeyPath], before: Json, after: Json) -> bool {
        let selection = Selection::of(paths.to_vec());
        differs_only_in(Some(&selection), &Value::from(before), &Value::from(after))
    }

    #[test]
    fn differences_are_leaves_and_length_changes() {
        assert_eq!(listed(json!({"a": 1}), json!({"a": 1})), [[]; 0]);
        assert_eq!(listed(json!({"a": 1}), json!({"a": 2})), [[key("a")]]);
        assert_eq!(listed(json!({"a": 1}), json!({})), [[key("a")]]);
        assert_eq!(
            listed(json!({"a": [1]}), json!({"a": [1, 2]})),
            [[key("a")]]
        );
        assert_eq!(
            listed(json!({"a": [1, 2]}), json!({"a": [1, 3]})),
            [[key("a"), Segment::Index(1)]]
        );
        assert_eq!(listed(json!(1), json!("1")), [[]]);
        // Missing and null are both `null` here.
        assert_eq!(listed(json!({"a": null}), json!({})), [[]; 0]);
    }

    #[test]
    fn a_selected_path_covers_what_is_below_it_and_nothing_beside() {
        let (before, after) = (
            json!({"a": {"b": 1, "c": 1}}),
            json!({"a": {"b": 2, "c": 1}}),
        );
        let only = |path: Vec<Segment>| only_in(&[path], before.clone(), after.clone());
        assert!(only(vec![key("a")]));
        assert!(only(vec![key("a"), key("b")]));
        assert!(only(Vec::new()), "the root covers everything");
        assert!(!only(vec![key("a"), key("c")]));
        assert!(!only(vec![key("a"), key("b"), key("x")]));
        assert!(!only_in(&[vec![key("0")]], json!([1]), json!([2])));
        assert!(!only_in(&[], json!([1]), json!([2])));
        assert!(only_in(&[], json!([1]), json!([1])));
    }

    fn value() -> impl Strategy<Value = Json> {
        let leaf = prop_oneof![
            Just(json!(null)),
            (0..3).prop_map(|n| json!(n)),
            Just(json!("x"))
        ];
        leaf.prop_recursive(3, 24, 3, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..3).prop_map(Json::from),
                prop::collection::btree_map("[ab]", inner, 0..3)
                    .prop_map(|map| Json::Object(map.into_iter().collect())),
            ]
        })
    }

    fn path() -> impl Strategy<Value = KeyPath> {
        let segment = prop_oneof![
            Just(key("a")),
            Just(key("b")),
            (0_usize..3).prop_map(Segment::Index)
        ];
        prop::collection::vec(segment, 0..4)
    }

    proptest! {
        /// The walk decides what testing every difference against every
        /// selected path (groq-js `startsWith`) does.
        #[test]
        fn agrees_with_testing_every_difference_against_every_path(
            before in value(), after in value(), paths in prop::collection::vec(path(), 0..4),
        ) {
            let expected = listed(before.clone(), after.clone())
                .iter()
                .all(|diff| paths.iter().any(|selected| diff.starts_with(selected)));
            prop_assert_eq!(only_in(&paths, before, after), expected);
        }
    }
}

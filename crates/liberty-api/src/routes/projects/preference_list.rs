//! The `PATCH …/preferences` list change, as `@sanity/sdk` applies it
//! optimistically (`changeUserPreferenceList`): remove items by `ref`;
//! update items already in the list in place; put new items at the start
//! or the end. O(n + a + r) with hash sets of refs.

use std::collections::{HashMap, HashSet};

use liberty_wire::control::preference::{ListChange, ListEnd, ListItem};

/// Why a change cannot be applied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(super) enum ListChangeError {
    /// `add` without `at`.
    #[error("\"{0}\": `add` needs `at` (\"start\" or \"end\")")]
    MissingAt(String),
    /// Two added items share a `ref`.
    #[error("\"{key}\": the item \"{item_ref}\" is added more than once")]
    RepeatedRef {
        /// The key.
        key: String,
        /// The repeated ref.
        item_ref: String,
    },
}

/// `items` after `change`.
pub(super) fn apply(
    items: Vec<ListItem>,
    change: &ListChange,
) -> Result<Vec<ListItem>, ListChangeError> {
    let at = match (change.add.is_empty(), change.at) {
        (true, _) => ListEnd::End,
        (false, Some(at)) => at,
        (false, None) => return Err(ListChangeError::MissingAt(change.key.clone())),
    };
    let mut adds: HashMap<&str, &ListItem> = HashMap::with_capacity(change.add.len());
    for item in &change.add {
        if adds.insert(&item.item_ref, item).is_some() {
            return Err(ListChangeError::RepeatedRef {
                key: change.key.clone(),
                item_ref: item.item_ref.clone(),
            });
        }
    }
    let removed: HashSet<&str> = change.remove.iter().map(String::as_str).collect();
    let kept: Vec<ListItem> = items
        .into_iter()
        .filter(|item| !removed.contains(item.item_ref.as_str()))
        .map(|item| match adds.remove(item.item_ref.as_str()) {
            Some(updated) => updated.clone(),
            None => item,
        })
        .collect();
    // What is left in `adds` is new; keep the request's order.
    let added = change
        .add
        .iter()
        .filter(|item| adds.contains_key(item.item_ref.as_str()))
        .cloned();
    Ok(match at {
        ListEnd::Start => added.chain(kept).collect(),
        ListEnd::End => kept.into_iter().chain(added).collect(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(item_ref: &str, data: i64) -> ListItem {
        ListItem {
            item_ref: item_ref.into(),
            data: Some(json!(data)),
        }
    }

    fn change(add: Vec<ListItem>, at: Option<ListEnd>, remove: &[&str]) -> ListChange {
        ListChange {
            key: "k".into(),
            add,
            at,
            remove: remove.iter().map(|r| (*r).to_owned()).collect(),
        }
    }

    #[test]
    fn removes_updates_in_place_and_adds_at_either_end() {
        let items = vec![item("a", 1), item("b", 1), item("c", 1)];
        let start = change(
            vec![item("b", 2), item("x", 1)],
            Some(ListEnd::Start),
            &["a"],
        );
        assert_eq!(
            apply(items.clone(), &start).unwrap(),
            [item("x", 1), item("b", 2), item("c", 1)]
        );
        let end = change(vec![item("y", 1)], Some(ListEnd::End), &[]);
        assert_eq!(
            apply(items, &end).unwrap(),
            [item("a", 1), item("b", 1), item("c", 1), item("y", 1)]
        );
    }

    #[test]
    fn add_needs_at_and_distinct_refs() {
        assert_eq!(
            apply(Vec::new(), &change(vec![item("a", 1)], None, &[])),
            Err(ListChangeError::MissingAt("k".into()))
        );
        assert!(matches!(
            apply(
                Vec::new(),
                &change(vec![item("a", 1), item("a", 2)], Some(ListEnd::End), &[])
            ),
            Err(ListChangeError::RepeatedRef { .. })
        ));
        // A remove-only change needs no `at`.
        assert_eq!(
            apply(vec![item("a", 1)], &change(Vec::new(), None, &["a"])).unwrap(),
            []
        );
    }
}

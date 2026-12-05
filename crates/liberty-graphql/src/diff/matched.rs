//! graphql-js's `diff` helper: two lists of named items matched by name.
//! Cost: O(old + new) with hashed lookups.

use foldhash::HashMap;

/// The items only the new list has, those only the old list has, and the
/// pairs both have, each part in the order of its own list.
pub(super) struct Matched<'a, T: ?Sized> {
    pub added: Vec<&'a T>,
    pub removed: Vec<&'a T>,
    pub persisted: Vec<(&'a T, &'a T)>,
}

pub(super) fn matched<'a, T: ?Sized + 'a>(
    old: impl Iterator<Item = &'a T> + Clone,
    new: impl Iterator<Item = &'a T> + Clone,
    name: impl Fn(&'a T) -> &'a str,
) -> Matched<'a, T> {
    let old_names: HashMap<&str, &T> = old.clone().map(|item| (name(item), item)).collect();
    let new_names: HashMap<&str, &T> = new.clone().map(|item| (name(item), item)).collect();
    let mut matched = Matched {
        added: Vec::new(),
        removed: Vec::new(),
        persisted: Vec::new(),
    };
    for old_item in old {
        match new_names.get(name(old_item)) {
            Some(new_item) => matched.persisted.push((old_item, *new_item)),
            None => matched.removed.push(old_item),
        }
    }
    matched.added = new
        .filter(|item| !old_names.contains_key(name(item)))
        .collect();
    matched
}

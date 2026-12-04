//! [`Object`]: the attributes of a GROQ object, in insertion order.
//!
//! Hybrid map (the technique of `halfbrown`, simd-lite/halfbrown
//! `src/lib.rs`): most document objects hold a handful of attributes, so up
//! to [`SMALL`] entries an object is one vector searched linearly (no hash
//! index, one allocation); past that it becomes an `IndexMap` with std's
//! `SipHash` (decision 2026-12-03, "No new hasher": attribute names come from
//! users). Both keep insertion order, replace a duplicate key's value in
//! place, and compare as maps (order-insensitive), as `IndexMap` does.
//! Lookups are `O(n)` with `n ≤ SMALL`, else `O(1)` expected.

use std::borrow::Borrow;
use std::hash::Hash;

use indexmap::IndexMap;

use super::{Key, Value};

/// The most entries an object holds without a hash index.
const SMALL: usize = 8;

/// The attributes of an object, in insertion order (projections and splats
/// preserve it).
#[derive(Clone, Debug)]
pub struct Object(Repr);

#[derive(Clone, Debug)]
enum Repr {
    Small(Vec<(Key, Value)>),
    Large(IndexMap<Key, Value>),
}

impl Default for Object {
    fn default() -> Self {
        Self::new()
    }
}

impl Object {
    /// An empty object (no allocation).
    pub fn new() -> Self {
        Self(Repr::Small(Vec::new()))
    }

    /// An empty object with room for `capacity` attributes.
    pub fn with_capacity(capacity: usize) -> Self {
        if capacity > SMALL {
            Self(Repr::Large(IndexMap::with_capacity(capacity)))
        } else {
            Self(Repr::Small(Vec::with_capacity(capacity)))
        }
    }

    /// How many attributes there are.
    pub fn len(&self) -> usize {
        match &self.0 {
            Repr::Small(entries) => entries.len(),
            Repr::Large(map) => map.len(),
        }
    }

    /// Whether there is no attribute.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Sets `key` to `value`: a new key goes last, an existing one keeps its
    /// place. Returns the value it replaced.
    pub fn insert(&mut self, key: Key, value: Value) -> Option<Value> {
        match &mut self.0 {
            Repr::Small(entries) => {
                if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| *k == key) {
                    return Some(std::mem::replace(slot, value));
                }
                if entries.len() < SMALL {
                    entries.push((key, value));
                    return None;
                }
                let mut map = IndexMap::with_capacity(entries.len() * 2);
                map.extend(entries.drain(..));
                map.insert(key, value);
                self.0 = Repr::Large(map);
                None
            }
            Repr::Large(map) => map.insert(key, value),
        }
    }

    /// The value of `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match &self.0 {
            Repr::Small(entries) => entries
                .iter()
                .find(|(k, _)| k.borrow() == key)
                .map(|(_, v)| v),
            Repr::Large(map) => map.get(key),
        }
    }

    /// The position, name and value of `key`.
    pub fn get_full<Q>(&self, key: &Q) -> Option<(usize, &Key, &Value)>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match &self.0 {
            Repr::Small(entries) => entries
                .iter()
                .enumerate()
                .find(|(_, (k, _))| k.borrow() == key)
                .map(|(at, (k, v))| (at, k, v)),
            Repr::Large(map) => map.get_full(key),
        }
    }

    /// The attribute at position `at`.
    pub fn get_index(&self, at: usize) -> Option<(&Key, &Value)> {
        match &self.0 {
            Repr::Small(entries) => entries.get(at).map(|(k, v)| (k, v)),
            Repr::Large(map) => map.get_index(at),
        }
    }

    /// Whether `key` is set.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.get(key).is_some()
    }

    /// The attributes in order.
    pub fn iter(&self) -> Iter<'_> {
        match &self.0 {
            Repr::Small(entries) => Entries(Either::Small(Pairs(entries.iter()))),
            Repr::Large(map) => Entries(Either::Large(map.iter())),
        }
    }

    /// The names in order.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &Key> {
        self.iter().map(|(k, _)| k)
    }

    /// The values in order.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Value> {
        self.iter().map(|(_, v)| v)
    }
}

/// The attributes of an [`Object`] in order.
pub(crate) type Iter<'a> = Entries<Pairs<'a>, indexmap::map::Iter<'a, Key, Value>>;

/// The attributes of an [`Object`] in order, by value.
pub(crate) type IntoIter =
    Entries<std::vec::IntoIter<(Key, Value)>, indexmap::map::IntoIter<Key, Value>>;

/// The attributes of an [`Object`] in order, from whichever representation
/// it has: the small one's iterator `S` or the large one's `L`.
pub struct Entries<S, L>(Either<S, L>);

enum Either<S, L> {
    Small(S),
    Large(L),
}

impl<T, S: Iterator<Item = T>, L: Iterator<Item = T>> Iterator for Entries<S, L> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        match &mut self.0 {
            Either::Small(entries) => entries.next(),
            Either::Large(entries) => entries.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            Either::Small(entries) => entries.size_hint(),
            Either::Large(entries) => entries.size_hint(),
        }
    }
}

impl<T, S: ExactSizeIterator<Item = T>, L: ExactSizeIterator<Item = T>> ExactSizeIterator
    for Entries<S, L>
{
}

/// A small object's attributes as pairs of references.
pub struct Pairs<'a>(std::slice::Iter<'a, (Key, Value)>);

impl<'a> Iterator for Pairs<'a> {
    type Item = (&'a Key, &'a Value);

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(k, v)| (k, v))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl ExactSizeIterator for Pairs<'_> {}

impl<'a> IntoIterator for &'a Object {
    type Item = (&'a Key, &'a Value);
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

impl IntoIterator for Object {
    type Item = (Key, Value);
    type IntoIter = IntoIter;

    fn into_iter(self) -> IntoIter {
        match self.0 {
            Repr::Small(entries) => Entries(Either::Small(entries.into_iter())),
            Repr::Large(map) => Entries(Either::Large(map.into_iter())),
        }
    }
}

impl Extend<(Key, Value)> for Object {
    fn extend<I: IntoIterator<Item = (Key, Value)>>(&mut self, entries: I) {
        for (key, value) in entries {
            self.insert(key, value);
        }
    }
}

impl FromIterator<(Key, Value)> for Object {
    fn from_iter<I: IntoIterator<Item = (Key, Value)>>(entries: I) -> Self {
        let entries = entries.into_iter();
        let mut object = Self::with_capacity(entries.size_hint().0);
        object.extend(entries);
        object
    }
}

/// Map equality, as `IndexMap`'s: the same keys with equal values, in any
/// order.
impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(k, v)| other.get(k) == Some(v))
    }
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use proptest::prelude::*;

    use super::{Object, SMALL};
    use crate::value::{Key, Value};

    /// Inserts over few names (duplicates) and many (crossing [`SMALL`]).
    fn inserts() -> impl Strategy<Value = Vec<(u8, u8)>> {
        proptest::collection::vec((0u8..24, any::<u8>()), 0..40)
    }

    fn entry((name, value): (u8, u8)) -> (Key, Value) {
        (Key::from(format!("k{name}")), Value::from(f64::from(value)))
    }

    proptest! {
        /// Order, duplicate keys, lookups, positions and the replaced value
        /// match `IndexMap`'s, on both sides of the threshold.
        #[test]
        fn behaves_like_indexmap(ops in inserts(), capacity in 0usize..2 * SMALL) {
            let mut object = Object::with_capacity(capacity);
            let mut reference = IndexMap::new();
            for op in ops {
                let (key, value) = entry(op);
                prop_assert_eq!(object.insert(key.clone(), value.clone()), reference.insert(key, value));
            }
            prop_assert_eq!(object.len(), reference.len());
            prop_assert!(object.iter().eq(reference.iter()));
            for name in 0u8..26 {
                let key = format!("k{name}");
                prop_assert_eq!(object.get_full(key.as_str()), reference.get_full(key.as_str()));
                prop_assert_eq!(object.get(key.as_str()), reference.get(key.as_str()));
            }
            for at in 0..=reference.len() {
                prop_assert_eq!(object.get_index(at), reference.get_index(at));
            }
            let owned: Vec<_> = object.clone().into_iter().collect();
            prop_assert_eq!(owned, reference.into_iter().collect::<Vec<_>>());
            let collected: Object = object.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            prop_assert_eq!(collected, object);
        }
    }

    /// Equality is map equality: insertion order does not matter.
    #[test]
    fn equality_ignores_order() {
        let forward: Object = (0..3).map(|n| entry((n, n))).collect();
        let backward: Object = (0..3).rev().map(|n| entry((n, n))).collect();
        assert_eq!(forward, backward);
        let fewer: Object = (0..2).map(|n| entry((n, n))).collect();
        assert_ne!(forward, fewer);
    }
}

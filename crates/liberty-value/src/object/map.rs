//! The object type: insertion-ordered entries in one shared allocation.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use super::dedupe::LINEAR_KEYS;
use super::{KeysUtf16Order, ObjectBuilder};
use crate::{Str, Value};

/// An insertion-ordered JSON object without duplicate keys. Clone is O(1);
/// edits copy this level once if another clone shares it.
///
/// Up to 32 keys the entries are one `Arc<[(Str, Value)]>` and lookups scan
/// them (faster than hashing at that size). Larger objects keep a hash index
/// next to the entries, built on the first lookup and shared by every clone.
#[derive(Clone)]
pub struct Object(Repr);

#[derive(Clone)]
enum Repr {
    Small(Arc<[(Str, Value)]>),
    Large(Arc<Large>),
}

#[derive(Clone)]
struct Large {
    entries: Vec<(Str, Value)>,
    /// Key → position; empty until the first lookup, cleared by removals.
    index: OnceLock<HashMap<Str, usize>>,
}

impl Large {
    fn index(&self) -> &HashMap<Str, usize> {
        self.index.get_or_init(|| {
            let positions = self.entries.iter().enumerate();
            positions.map(|(i, (k, _))| (k.clone(), i)).collect()
        })
    }
}

impl Default for Object {
    fn default() -> Self {
        Self(Repr::Small(Arc::new([])))
    }
}

impl Object {
    /// An empty object.
    pub fn new() -> Self {
        Self::default()
    }

    /// A builder that collects entries and allocates the object once.
    pub fn builder() -> ObjectBuilder {
        ObjectBuilder::default()
    }

    /// An object of `entries`, which hold no key twice; `index` is their
    /// key → position map if the caller already built one.
    pub(crate) fn from_unique<I>(entries: I, index: Option<HashMap<Str, usize>>) -> Self
    where
        I: ExactSizeIterator<Item = (Str, Value)>,
    {
        Self::from_unique_len(entries.len(), entries, index)
    }

    /// [`Object::from_unique`] of `len` entries. One allocation for the
    /// entries when `entries` knows its exact length (`TrustedLen`, e.g. a
    /// chain of slice iterators).
    fn from_unique_len<I>(len: usize, entries: I, index: Option<HashMap<Str, usize>>) -> Self
    where
        I: Iterator<Item = (Str, Value)>,
    {
        if len <= LINEAR_KEYS {
            return Self(Repr::Small(entries.collect()));
        }
        let large = Large {
            entries: entries.collect(),
            index: match index {
                Some(index) => OnceLock::from(index),
                None => OnceLock::new(),
            },
        };
        Self(Repr::Large(Arc::new(large)))
    }

    fn entries(&self) -> &[(Str, Value)] {
        match &self.0 {
            Repr::Small(entries) => entries,
            Repr::Large(large) => &large.entries,
        }
    }

    /// The number of keys.
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    /// Whether the object has no keys.
    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    /// The position of `key` in insertion order. O(1) above 32 keys (the
    /// first call builds the index in O(n)), at most 32 comparisons below.
    pub fn position(&self, key: &str) -> Option<usize> {
        match &self.0 {
            Repr::Small(entries) => entries.iter().position(|(k, _)| k.as_str() == key),
            Repr::Large(large) => large.index().get(key).copied(),
        }
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.get_index(self.position(key)?).map(|(_, v)| v)
    }

    /// The entry at `position` in insertion order.
    pub fn get_index(&self, position: usize) -> Option<(&Str, &Value)> {
        self.entries().get(position).map(|(k, v)| (k, v))
    }

    /// The value of `key` for editing; copies this level first if another
    /// clone shares it (O(n) reference-count bumps, once per edit session).
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        let at = self.position(key)?;
        self.get_index_mut(at)
    }

    /// The value at `position` for editing; copies like [`Object::get_mut`].
    pub fn get_index_mut(&mut self, position: usize) -> Option<&mut Value> {
        let slot = match &mut self.0 {
            Repr::Small(entries) => Arc::make_mut(entries).get_mut(position),
            // Keys stay the same, so the index stays valid.
            Repr::Large(large) => Arc::make_mut(large).entries.get_mut(position),
        };
        slot.map(|(_, v)| v)
    }

    /// Sets `key` to `value`: in place if the key exists (returning the old
    /// value), else appended. O(n) when the object is shared or small (it is
    /// rebuilt), amortised O(1) for a large object owned alone.
    pub fn insert(&mut self, key: impl Into<Str>, value: Value) -> Option<Value> {
        let key = key.into();
        if let Some(slot) = self.get_mut(&key) {
            return Some(std::mem::replace(slot, value));
        }
        match &mut self.0 {
            Repr::Small(entries) => {
                let mut grown = Vec::with_capacity(entries.len() + 1);
                grown.extend(entries.iter().cloned());
                grown.push((key, value));
                *self = Self::from_unique(grown.into_iter(), None);
            }
            Repr::Large(large) => {
                let large = Arc::make_mut(large);
                if let Some(index) = large.index.get_mut() {
                    index.insert(key.clone(), large.entries.len());
                }
                large.entries.push((key, value));
            }
        }
        None
    }

    /// Removes `key`, keeping the order of the others, and returns its
    /// value. O(n).
    pub fn shift_remove(&mut self, key: &str) -> Option<Value> {
        let at = self.position(key)?;
        match &mut self.0 {
            Repr::Small(entries) => {
                let removed = entries.get(at).map(|(_, v)| v.clone());
                let rest = entries.iter().enumerate().filter(|(i, _)| *i != at);
                let rest: Vec<_> = rest.map(|(_, entry)| entry.clone()).collect();
                *entries = rest.into();
                removed
            }
            Repr::Large(large) => {
                let large = Arc::make_mut(large);
                // Positions after `at` shift: the index is rebuilt on demand.
                large.index.take();
                Some(large.entries.remove(at).1)
            }
        }
    }

    /// A copy without `key`, the others in their order; this object itself
    /// (an O(1) clone) when it has no such key. O(n): one allocation of
    /// n - 1 shared handles (a reference-count bump each); a large object's
    /// index is not copied (rebuilt on the copy's first lookup).
    #[must_use]
    pub fn without(&self, key: &str) -> Self {
        let Some(at) = self.position(key) else {
            return self.clone();
        };
        let entries = self.entries();
        let (before, after) = entries.split_at(at);
        let rest = before.iter().chain(after.iter().skip(1)).cloned();
        Self::from_unique_len(entries.len() - 1, rest, None)
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&Str, &Value)> {
        self.entries().iter().map(|(k, v)| (k, v))
    }

    /// The keys in insertion order.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &Str> {
        self.entries().iter().map(|(k, _)| k)
    }

    /// Positions of the entries with keys in UTF-16 code-unit order (the
    /// order mendoza indexes fields in). Computed on each call, never stored.
    pub fn keys_utf16_order(&self) -> KeysUtf16Order {
        KeysUtf16Order::of(self.entries())
    }

    /// Whether both share storage (then they are equal).
    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Repr::Small(a), Repr::Small(b)) => Arc::ptr_eq(a, b),
            (Repr::Large(a), Repr::Large(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl fmt::Debug for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl FromIterator<(Str, Value)> for Object {
    /// Collects entries; a repeated key keeps its first position and the
    /// last value.
    fn from_iter<I: IntoIterator<Item = (Str, Value)>>(entries: I) -> Self {
        let mut builder = ObjectBuilder::default();
        for (key, value) in entries {
            builder.insert(key, value);
        }
        builder.build()
    }
}

#[cfg(test)]
mod tests {
    use super::{Object, Repr};
    use crate::{Str, Value};

    impl Object {
        fn has_index(&self) -> bool {
            matches!(&self.0, Repr::Large(large) if large.index.get().is_some())
        }
    }

    fn object(n: usize) -> Object {
        (0..n)
            .map(|i| (Str::from(format!("k{i}")), Value::from(1)))
            .collect()
    }

    #[test]
    fn builds_the_index_of_a_large_object_on_first_lookup() {
        let entries = (0..40).map(|i| (Str::from(format!("k{i}")), Value::Null));
        let large = Object::from_unique(entries.collect::<Vec<_>>().into_iter(), None);
        assert!(!large.has_index());
        assert_eq!(large.position("k39"), Some(39));
        assert!(large.has_index());
        assert!(!object(32).has_index());
    }

    #[test]
    fn keeps_the_index_right_after_inserts_and_removals() {
        let mut large = object(40);
        assert_eq!(large.position("k0"), Some(0));
        large.insert("new", Value::Null);
        assert_eq!(large.position("new"), Some(40));
        assert!(large.shift_remove("k0").is_some());
        assert_eq!(large.position("new"), Some(39));
        assert_eq!(large.position("k0"), None);
    }

    #[test]
    fn grows_from_small_to_large() {
        let mut grown = object(32);
        grown.insert("k32", Value::Null);
        assert_eq!(grown.len(), 33);
        assert_eq!(grown.position("k32"), Some(32));
        assert!(grown.has_index());
    }

    #[test]
    fn without_drops_one_key_keeping_the_order_and_the_original() {
        for (n, small) in [(5, true), (33, true), (40, false)] {
            let original = object(n);
            let fewer = original.without("k2");
            assert_eq!(fewer.len(), n - 1);
            let keys: Vec<&str> = fewer.keys().take(3).map(Str::as_str).collect();
            assert_eq!(keys, ["k0", "k1", "k3"]);
            assert_eq!(fewer.position(&format!("k{}", n - 1)), Some(n - 2));
            assert_eq!(original.len(), n, "the original keeps its key");
            assert_eq!(matches!(fewer.0, Repr::Small(_)), small);
        }
        let small = object(3);
        assert!(small.without("absent").ptr_eq(&small));
    }

    #[test]
    fn leaves_other_clones_untouched_when_edited() {
        let original = object(3);
        let mut edited = original.clone();
        if let Some(slot) = edited.get_mut("k1") {
            *slot = Value::from("changed");
        }
        assert_eq!(original.get("k1").and_then(Value::as_f64), Some(1.0));
        assert_eq!(edited.get("k1").and_then(Value::as_str), Some("changed"));
    }
}

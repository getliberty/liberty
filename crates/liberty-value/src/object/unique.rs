//! Key-value entries with unique keys, for any value type: the one
//! duplicate-key rule ([`super::Dedupe`]) for objects ([`super::ObjectBuilder`])
//! and for other keyed wire objects (mutate's patch path maps).

use super::{Dedupe, Object};
use crate::{Report, Str, Value};

/// Collects `(key, value)` entries in order. A repeated key keeps its first
/// position and takes the last value (as `JSON.parse` does), so the result
/// never holds a key twice. O(1) amortised per entry: a linear scan up to
/// 32 keys, a hash index above.
pub struct UniqueEntries<V> {
    entries: Vec<(Str, V)>,
    dedupe: Dedupe,
    work: usize,
}

impl<V> Default for UniqueEntries<V> {
    fn default() -> Self {
        Self::with_capacity(0)
    }
}

impl<V> UniqueEntries<V> {
    /// Entries with room for `capacity` keys.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            dedupe: Dedupe::default(),
            work: 0,
        }
    }

    /// Adds `key` with `value`, or replaces the value of an earlier equal key
    /// in place.
    pub fn insert(&mut self, key: impl Into<Str>, value: V) {
        self.dedupe
            .insert(&mut self.entries, 0, key.into(), value, &mut self.work);
    }

    /// The number of distinct keys so far.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no entry was added yet.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries in order.
    pub fn into_vec(self) -> Vec<(Str, V)> {
        self.entries
    }

    /// The entries in order, and the work spent finding repeated keys.
    pub fn into_vec_with_report(self) -> (Vec<(Str, V)>, Report) {
        let report = Report { work: self.work };
        (self.entries, report)
    }
}

impl UniqueEntries<Value> {
    /// The object, handed the hash index if one was built so its first
    /// lookup does not rebuild it, and the work.
    pub(crate) fn into_object_with_report(self) -> (Object, Report) {
        let report = Report { work: self.work };
        let object = Object::from_unique(self.entries.into_iter(), self.dedupe.into_index());
        (object, report)
    }
}

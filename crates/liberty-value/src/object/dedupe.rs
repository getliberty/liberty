//! Collecting entries without duplicate keys, shared by the parser and
//! [`super::UniqueEntries`] (behind [`super::ObjectBuilder`]): a repeated
//! key keeps its first position and takes the last value, as `JSON.parse`
//! does.

use std::collections::HashMap;

use crate::Str;

/// Objects up to this many keys find duplicates by a linear scan (no
/// allocation); larger ones through a hash index built when they cross it.
pub(crate) const LINEAR_KEYS: usize = 32;

/// Duplicate detection for the object being collected in
/// `entries[start..]` of some entry buffer.
#[derive(Default)]
pub(crate) struct Dedupe {
    /// Key → position relative to `start`, once the object is large.
    index: Option<HashMap<Str, usize>>,
}

impl Dedupe {
    /// Adds `(key, value)` to the object in `entries[start..]`, or replaces
    /// the value of an equal key in place.
    ///
    /// O(1) amortised per key above [`LINEAR_KEYS`] keys, at most
    /// [`LINEAR_KEYS`] comparisons below. Adds the comparisons and hash
    /// operations done to `work`.
    pub(crate) fn insert<V>(
        &mut self,
        entries: &mut Vec<(Str, V)>,
        start: usize,
        key: Str,
        value: V,
        work: &mut usize,
    ) {
        // `start` is where this object's entries begin: never past the end.
        let own = &mut entries[start..];
        let len = own.len();
        if self.index.is_none() && len >= LINEAR_KEYS {
            *work += len;
            let positions = own.iter().enumerate().map(|(i, (k, _))| (k.clone(), i));
            self.index = Some(positions.collect());
        }
        let found = if let Some(index) = &self.index {
            *work += 1;
            index.get(key.as_str()).copied()
        } else {
            let at = own.iter().position(|(k, _)| *k == key);
            *work += at.map_or(len, |at| at + 1);
            at
        };
        if let Some(slot) = found.and_then(|at| own.get_mut(at)) {
            slot.1 = value;
            return;
        }
        if let Some(index) = &mut self.index {
            index.insert(key.clone(), len);
        }
        entries.push((key, value));
    }

    /// The hash index, if the object grew large enough to need one: hand it
    /// to the finished object so its first lookup does not rebuild it.
    pub(crate) fn into_index(self) -> Option<HashMap<Str, usize>> {
        self.index
    }
}

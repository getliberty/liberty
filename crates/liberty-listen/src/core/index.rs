//! The subscription index: which filter groups a changed document may
//! concern, by its id, by its type before and after, or always (the
//! wildcard groups). A group is indexed under one conjunct of its filter,
//! which is sound because a document matches only if every conjunct holds.
//! Lookups are O(1) per id and type; the wildcard list is scanned.

use std::collections::HashMap;
use std::sync::Arc;

use crate::core::slots::Key;
use crate::filter::{FilterClass, ListenFilter};

#[derive(Debug, Default)]
pub(crate) struct Index {
    by_id: HashMap<Arc<str>, Vec<Key>>,
    by_type: HashMap<Arc<str>, Vec<Key>>,
    wildcard: Vec<Key>,
}

impl Index {
    pub(crate) fn insert(&mut self, filter: &ListenFilter, group: Key) {
        match filter.class() {
            FilterClass::Ids { ids, .. } => {
                for id in ids {
                    self.by_id.entry(Arc::clone(id)).or_default().push(group);
                }
            }
            FilterClass::Types(types) => {
                for name in types {
                    self.by_type
                        .entry(Arc::clone(name))
                        .or_default()
                        .push(group);
                }
            }
            FilterClass::Everything | FilterClass::Unindexed => self.wildcard.push(group),
        }
    }

    pub(crate) fn remove(&mut self, filter: &ListenFilter, group: Key) {
        let drop_from = |map: &mut HashMap<Arc<str>, Vec<Key>>, names: &[Arc<str>]| {
            for name in names {
                if let Some(groups) = map.get_mut(name) {
                    groups.retain(|key| *key != group);
                    if groups.is_empty() {
                        map.remove(name);
                    }
                }
            }
        };
        match filter.class() {
            FilterClass::Ids { ids, .. } => drop_from(&mut self.by_id, ids),
            FilterClass::Types(types) => drop_from(&mut self.by_type, types),
            FilterClass::Everything | FilterClass::Unindexed => {
                self.wildcard.retain(|key| *key != group);
            }
        }
    }

    /// The wildcard groups.
    pub(crate) fn wildcard(&self) -> &[Key] {
        &self.wildcard
    }

    /// The groups indexed by id `id`.
    pub(crate) fn by_id(&self, id: &str) -> &[Key] {
        self.by_id.get(id).map_or(&[], Vec::as_slice)
    }

    /// Whether any group is indexed by type (testing it needs bodies).
    pub(crate) fn has_types(&self) -> bool {
        !self.by_type.is_empty()
    }

    /// The groups a document with `id` and types `types` (before, after)
    /// may concern; a group may repeat (the caller dedupes).
    pub(crate) fn candidates<'a>(
        &'a self,
        id: &str,
        types: [Option<&'a str>; 2],
    ) -> impl Iterator<Item = Key> + 'a {
        let by_type = types
            .into_iter()
            .flatten()
            .filter_map(|name| self.by_type.get(name))
            .flatten();
        self.by_id
            .get(id)
            .into_iter()
            .flatten()
            .chain(by_type)
            .chain(&self.wildcard)
            .copied()
    }
}

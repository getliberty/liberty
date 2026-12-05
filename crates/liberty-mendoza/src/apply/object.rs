//! A writable object on the output stack.
//!
//! Mendoza does not define field order. This keeps the left document's
//! order, as mendoza-js does: an overwritten field stays where it was, a new
//! field (or one deleted and set again) is appended.
//!
//! While only existing keys are overwritten, the source object is edited
//! by path copying: it is copied once, on the first overwrite, and shares
//! every untouched field. Adding or deleting a key moves its fields onto the
//! scratch stack, where they are collected into a new object at the end.

use std::collections::HashMap;

use liberty_value::{Object, Str, Value};

/// Fields on the scratch stack up to this many are searched by a scan;
/// larger runs get a key index (no quadratic scans on large objects).
const LINEAR_FIELDS: usize = 32;

pub(super) type Fields = Vec<(Str, Option<Value>)>;

/// Live keys → offset from the object's first field on the scratch stack.
type KeyIndex = HashMap<Str, usize>;

pub(super) enum ObjectOut {
    /// The source object, copied on its first overwrite.
    Edit(Object),
    /// Fields in the scratch stack from `start`; `None` marks a deleted
    /// one. `index` maps live keys to their offset once there are more than
    /// [`LINEAR_FIELDS`].
    Fields {
        start: usize,
        index: Option<KeyIndex>,
    },
}

impl ObjectOut {
    /// An empty object whose fields start at the end of `fields`.
    pub(super) fn empty(fields: &Fields) -> Self {
        Self::Fields {
            start: fields.len(),
            index: None,
        }
    }

    /// Sets `key` to `value`: in place if the key is live, else appended.
    /// O(1) for an existing key of a large object, O(F) otherwise (a scan,
    /// or the one-time copy of F fields).
    /// `position`: where `key` may sit in an edited object; checked, so
    /// a wrong hint only costs the search.
    pub(super) fn set(
        &mut self,
        key: Str,
        position: Option<usize>,
        value: Value,
        fields: &mut Fields,
    ) {
        if let Self::Edit(object) = self {
            let at = position
                .filter(|&at| object.get_index(at).is_some_and(|(k, _)| *k == key))
                .or_else(|| object.position(&key));
            if let Some(slot) = at.and_then(|at| object.get_index_mut(at)) {
                *slot = value;
                return;
            }
        }
        let Some((start, index)) = self.spilled(fields) else {
            return;
        };
        if let Some(at) = live(fields, start, index.as_ref(), &key) {
            fields[at].1 = Some(value);
            return;
        }
        if let Some(index) = index {
            index.insert(key.clone(), fields.len() - start);
        }
        fields.push((key, Some(value)));
        if index.is_none() && fields.len() - start > LINEAR_FIELDS {
            *index = Some(build_index(&fields[start..]));
        }
    }

    /// Deletes `key` if it is live. O(F) the first time (the fields move to
    /// the scratch stack), then O(1) for large objects and O(F) for small.
    pub(super) fn delete(&mut self, key: &str, fields: &mut Fields) {
        let Some((start, index)) = self.spilled(fields) else {
            return;
        };
        if let Some(at) = live(fields, start, index.as_ref(), key) {
            fields[at].1 = None;
            if let Some(index) = index {
                index.remove(key);
            }
        }
    }

    /// The object; for fields on the scratch stack, allocated once.
    pub(super) fn finish(self, fields: &mut Fields) -> Object {
        match self {
            Self::Edit(object) => object,
            Self::Fields { start, .. } => {
                let live = fields.drain(start..).filter_map(|(k, v)| Some((k, v?)));
                // Keys are unique: the builder's duplicate check finds none.
                live.collect()
            }
        }
    }

    /// The object's fields on the scratch stack: where they start and their
    /// key index. An edited object's fields move there first (O(F), once);
    /// `None` never happens after that move.
    fn spilled(&mut self, fields: &mut Fields) -> Option<(usize, &mut Option<KeyIndex>)> {
        if let Self::Edit(object) = self {
            let start = fields.len();
            fields.extend(object.iter().map(|(k, v)| (k.clone(), Some(v.clone()))));
            let index = (object.len() > LINEAR_FIELDS).then(|| build_index(&fields[start..]));
            *self = Self::Fields { start, index };
        }
        match self {
            Self::Fields { start, index } => Some((*start, index)),
            Self::Edit(_) => None,
        }
    }
}

/// The scratch position of the live field `key` of the object at `start`.
fn live(fields: &Fields, start: usize, index: Option<&KeyIndex>, key: &str) -> Option<usize> {
    match index {
        Some(index) => index.get(key).map(|offset| start + offset),
        None => fields[start..]
            .iter()
            .position(|(k, v)| v.is_some() && k.as_str() == key)
            .map(|offset| start + offset),
    }
}

/// The key index of an object's fields on the scratch stack. O(F).
fn build_index(own: &[(Str, Option<Value>)]) -> KeyIndex {
    own.iter()
        .enumerate()
        .filter(|(_, (_, v))| v.is_some())
        .map(|(offset, (k, _))| (k.clone(), offset))
        .collect()
}

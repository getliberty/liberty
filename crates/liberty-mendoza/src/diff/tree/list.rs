//! A document flattened in pre-order, one entry per value, each with the
//! digest of its subtree. Children of an entry are linked through `sibling`;
//! the first child of a non-empty object or array directly follows it.
//! A subtree shared with the other document is one opaque entry.

use liberty_value::{Array, MAX_DEPTH, Object, Value};
use smallvec::SmallVec;

use super::digest::{ArrayHasher, Digest, ObjectHasher};
use super::same_storage::Side;
use crate::Error;

/// The size taken for a shared subtree, which is not walked: large, so
/// that copying it always beats writing it out.
const SHARED_SIZE: usize = 1 << 24;

pub(crate) struct Entry<'a> {
    pub(crate) digest: Digest,
    /// XOR of the digests of an object's field values; zero otherwise.
    pub(crate) xor: Digest,
    pub(crate) value: &'a Value,
    /// Rough encoded size of the value, used to compare candidate patches.
    pub(crate) size: usize,
    pub(crate) parent: Option<usize>,
    sibling: Option<usize>,
    /// Position in the parent: sorted key index, or element index.
    pub(crate) index: usize,
    /// Key in the parent object.
    pub(crate) key: Option<&'a str>,
    /// Shared with the other document: an opaque leaf, never entered.
    shared: bool,
}

impl Entry<'_> {
    /// A non-empty object whose fields are entries (not a shared leaf).
    pub(crate) fn is_non_empty_object(&self) -> bool {
        !self.shared && matches!(self.value, Value::Object(map) if !map.is_empty())
    }

    /// A non-empty array whose elements are entries (not a shared leaf).
    pub(crate) fn is_non_empty_array(&self) -> bool {
        !self.shared && matches!(self.value, Value::Array(items) if !items.is_empty())
    }

    /// Number of fields or elements (0 for scalars).
    pub(crate) fn len(&self) -> usize {
        match self.value {
            Value::Object(map) => map.len(),
            Value::Array(items) => items.len(),
            _ => 0,
        }
    }
}

pub(crate) struct HashList<'a> {
    pub(crate) entries: Vec<Entry<'a>>,
}

impl<'a> HashList<'a> {
    /// Flattens `document`, treating the subtrees `shared` names as opaque
    /// leaves; [`Error::TooDeep`] if a container it enters nests deeper than
    /// [`MAX_DEPTH`] (checked before each level is entered, so the recursion
    /// here and in the differ stays within `MAX_DEPTH` frames).
    ///
    /// Complexity: O(n) hashing for the n values outside shared subtrees.
    pub(crate) fn new(document: &'a Value, shared: &Side<'a>) -> Result<Self, Error> {
        let mut list = Self {
            entries: Vec::new(),
        };
        list.add(None, 0, None, document, 0, shared)?;
        Ok(list)
    }

    pub(crate) fn entry(&self, idx: usize) -> &Entry<'a> {
        &self.entries[idx]
    }

    /// The next child of the same parent, if any.
    pub(crate) fn next_sibling(&self, idx: usize) -> Option<usize> {
        self.entry(idx).sibling
    }

    /// Indices of the children of entry `idx`, in key or element order.
    pub(crate) fn children(&self, idx: usize) -> Children<'_, 'a> {
        let entry = self.entry(idx);
        let has_children = entry.is_non_empty_object() || entry.is_non_empty_array();
        Children {
            list: self,
            next: has_children.then_some(idx + 1),
        }
    }

    fn add(
        &mut self,
        parent: Option<usize>,
        index: usize,
        key: Option<&'a str>,
        value: &'a Value,
        depth: usize,
        shared: &Side<'a>,
    ) -> Result<(Digest, usize), Error> {
        let nests = matches!(value, Value::Object(_) | Value::Array(_));
        if nests && depth >= MAX_DEPTH {
            return Err(Error::TooDeep { limit: MAX_DEPTH });
        }
        let current = self.entries.len();
        self.entries.push(Entry {
            digest: Digest::default(),
            xor: Digest::default(),
            value,
            size: 0,
            parent,
            sibling: None,
            index,
            key,
            shared: false,
        });
        if nests && let Some(digest) = shared.digest(value) {
            let entry = &mut self.entries[current];
            entry.digest = digest;
            entry.size = SHARED_SIZE;
            entry.shared = true;
            return Ok((digest, SHARED_SIZE));
        }

        let (digest, size, xor) = match value {
            Value::Null => (Digest::null(), 1, Digest::default()),
            Value::Bool(b) => (Digest::bool(*b), 1, Digest::default()),
            Value::Number(n) => (Digest::number(*n), 8, Digest::default()),
            Value::String(s) => (Digest::string(s), s.len() + 1, Digest::default()),
            Value::Object(map) => self.add_fields(current, map, depth, shared)?,
            Value::Array(items) => {
                let (digest, size) = self.add_elements(current, items, depth, shared)?;
                (digest, size, Digest::default())
            }
        };

        let entry = &mut self.entries[current];
        entry.digest = digest;
        entry.xor = xor;
        entry.size = size;
        Ok((digest, size))
    }

    /// Adds the fields of the object at entry `current`, in UTF-16 key
    /// order: its digest, size and the XOR of its field digests.
    fn add_fields(
        &mut self,
        current: usize,
        map: &'a Object,
        depth: usize,
        shared: &Side<'a>,
    ) -> Result<(Digest, usize, Digest), Error> {
        let mut hasher = ObjectHasher::new();
        let mut xor = Digest::default();
        let mut size: usize = 0;
        let mut previous = None;
        let fields: SmallVec<[_; 32]> = map.iter().collect();
        for (position, at) in map.keys_utf16_order().enumerate() {
            // `at` is a position of `map`, so within `fields`.
            let (field_key, field_value) = fields[at];
            let child = self.entries.len();
            let (field_digest, field_size) = self.add(
                Some(current),
                position,
                Some(field_key),
                field_value,
                depth + 1,
                shared,
            )?;
            size = size
                .saturating_add(field_key.len() + 1)
                .saturating_add(field_size);
            self.link(previous, child);
            previous = Some(child);
            hasher.field(field_key, field_digest);
            xor = xor.xor(field_digest);
        }
        Ok((hasher.finish(), size, xor))
    }

    /// Adds the elements of the array at entry `current`: its digest and size.
    fn add_elements(
        &mut self,
        current: usize,
        items: &'a Array,
        depth: usize,
        shared: &Side<'a>,
    ) -> Result<(Digest, usize), Error> {
        let mut hasher = ArrayHasher::new();
        let mut size: usize = 0;
        let mut previous = None;
        for (position, item) in items.iter().enumerate() {
            let child = self.entries.len();
            let (item_digest, item_size) =
                self.add(Some(current), position, None, item, depth + 1, shared)?;
            size = size.saturating_add(1).saturating_add(item_size);
            self.link(previous, child);
            previous = Some(child);
            hasher.element(item_digest);
        }
        Ok((hasher.finish(), size))
    }

    fn link(&mut self, previous: Option<usize>, next: usize) {
        if let Some(previous) = previous {
            self.entries[previous].sibling = Some(next);
        }
    }
}

pub(crate) struct Children<'l, 'a> {
    list: &'l HashList<'a>,
    next: Option<usize>,
}

impl Iterator for Children<'_, '_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let current = self.next?;
        self.next = self.list.entry(current).sibling;
        Some(current)
    }
}

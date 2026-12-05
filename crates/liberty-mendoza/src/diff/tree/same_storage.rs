//! Subtrees the two documents share, found without hashing them.
//!
//! After an edit by path copying, the new version shares every untouched
//! subtree with the old one: the same storage ([`Value::ptr_eq`]). Such a
//! pair is certainly equal, so neither side needs hashing or diffing: the
//! hash lists treat both as opaque leaves with one [`Digest::shared`], and
//! the differ copies the left one where the right one stands. (So a patch
//! between documents that share storage may differ from the patch between
//! the same documents parsed apart; both are valid.)
//!
//! The pairs are found by walking both documents together from the roots:
//! object fields by key, array elements by position, allowing for a few
//! inserted or removed elements (a window of [`WINDOW`] on each side). A
//! pair whose sides are not shared is entered to find shared pairs below
//! it. The walk stops at shared pairs, so after a small edit it costs
//! O(path length × width) instead of O(document); on unrelated documents it
//! visits the right document once, O(n · `WINDOW`) pointer comparisons.
//! Missing a pair only costs speed (the subtrees are hashed instead), never
//! correctness.
//!
//! Pairs are recorded per side by the address of the value's slot. An
//! address names the value only while its document is borrowed and
//! unmoved, so [`Shared`] and [`Side`] carry the documents' lifetime `'a`:
//! the borrow checker keeps both documents in place while the pairs exist.
//!
//! Depth: the walk enters at most [`MAX_DEPTH`] levels (recursion is
//! bounded), and the hash lists never enter a shared subtree, so nothing
//! here checks a shared subtree's depth. Values reaching the differ come
//! from the parser or from mutate, which both enforce `MAX_DEPTH`; a value
//! built deeper in code still gives a valid patch or a typed error, with
//! bounded recursion (`tests/it/depth.rs`).

use std::collections::HashMap;
use std::marker::PhantomData;

use liberty_value::{Array, MAX_DEPTH, Object, Value};

use super::digest::Digest;

/// Elements looked ahead on each side for a shared partner before a
/// mismatch is taken as a replaced element.
const WINDOW: usize = 8;

/// Shared pairs of one document borrowed for `'a`: slot address → pair
/// number.
pub(crate) struct Side<'a> {
    pairs: HashMap<usize, u64>,
    document: PhantomData<&'a Value>,
}

impl Default for Side<'_> {
    fn default() -> Self {
        Self {
            pairs: HashMap::new(),
            document: PhantomData,
        }
    }
}

impl<'a> Side<'a> {
    /// The digest of `value` if it is one side of a shared pair.
    pub(super) fn digest(&self, value: &'a Value) -> Option<Digest> {
        if self.pairs.is_empty() {
            return None;
        }
        self.pairs
            .get(&address(value))
            .map(|&pair| Digest::shared(pair))
    }

    fn mark(&mut self, value: &'a Value, pair: u64) {
        self.pairs.insert(address(value), pair);
    }
}

/// The shared pairs of two documents borrowed for `'a`.
#[derive(Default)]
pub(crate) struct Shared<'a> {
    pub(crate) left: Side<'a>,
    pub(crate) right: Side<'a>,
    /// The next pair number. A slot marked twice keeps its last pair, so
    /// numbers are never reused (that would give unequal values one
    /// digest).
    next: u64,
}

impl<'a> Shared<'a> {
    /// Pairs the shared subtrees of `left` and `right`.
    pub(crate) fn find(left: &'a Value, right: &'a Value) -> Self {
        let mut shared = Self::default();
        shared.pair(left, right, 0);
        shared
    }

    fn mark(&mut self, left: &'a Value, right: &'a Value) {
        let pair = self.next;
        self.next += 1;
        self.left.mark(left, pair);
        self.right.mark(right, pair);
    }

    /// Records `left`/`right` if shared, else looks for shared pairs below.
    /// `depth`: containers above both; deeper pairs than [`MAX_DEPTH`] are
    /// not looked for, which bounds the recursion.
    fn pair(&mut self, left: &'a Value, right: &'a Value, depth: usize) {
        if left.ptr_eq(right) {
            self.mark(left, right);
            return;
        }
        if depth >= MAX_DEPTH {
            return;
        }
        match (left, right) {
            (Value::Object(l), Value::Object(r)) => self.fields(l, r, depth + 1),
            (Value::Array(l), Value::Array(r)) => self.elements(l, r, depth + 1),
            _ => {}
        }
    }

    /// Fields of the same key; the same position is tried first. O(F) for
    /// objects keeping their key order.
    fn fields(&mut self, left: &'a Object, right: &'a Object, depth: usize) {
        for (position, (key, value)) in right.iter().enumerate() {
            let partner = match left.get_index(position) {
                Some((their_key, theirs)) if their_key == key => Some(theirs),
                _ => left.get(key),
            };
            if let Some(partner) = partner {
                self.pair(partner, value, depth);
            }
        }
    }

    /// Elements in order, skipping up to [`WINDOW`] removed or inserted
    /// ones at a time. O(n · WINDOW) comparisons.
    fn elements(&mut self, left: &'a Array, right: &'a Array, depth: usize) {
        let (mut i, mut j) = (0, 0);
        while let (Some(r), Some(l)) = (right.get(i), left.get(j)) {
            if l.ptr_eq(r) {
                self.mark(l, r);
            } else if let Some(skip) = ahead(left, j, r) {
                // Left elements j..j + skip were removed.
                j += skip;
                continue;
            } else if let Some(skip) = ahead(right, i, l) {
                // Right elements i..i + skip were inserted.
                i += skip;
                continue;
            } else {
                self.pair(l, r, depth);
            }
            i += 1;
            j += 1;
        }
    }
}

/// How far after `from` in `items` an element shares `value`'s storage,
/// within [`WINDOW`]. Scalars share nothing.
fn ahead(items: &Array, from: usize, value: &Value) -> Option<usize> {
    if !matches!(value, Value::Array(_) | Value::Object(_)) {
        return None;
    }
    (1..=WINDOW).find(|skip| {
        items
            .get(from + skip)
            .is_some_and(|item| item.ptr_eq(value))
    })
}

fn address(value: &Value) -> usize {
    std::ptr::from_ref(value).addr()
}

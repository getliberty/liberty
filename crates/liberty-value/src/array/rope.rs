//! The array type and its read operations.
//!
//! An array is `Flat` (one `Arc<[Value]>`: what parsing builds, and every
//! small array) or `Views`: a short list of windows `(chunk, start, len)`
//! into shared flat chunks, which is what appending slices of other arrays
//! builds (mendoza `ArrayAppendSlice`, inserting into or isolating one
//! element of a large shared array). [`super::ArrayBuilder`] decides which.

use std::fmt;
use std::sync::Arc;

use super::ArrayBuilder;
use crate::Value;

/// A JSON array. Clone is O(1). Index access is O(1) when flat and
/// O(log views) otherwise; there are at most 32 views.
#[derive(Clone)]
pub struct Array(pub(super) Rope);

#[derive(Clone)]
pub(super) enum Rope {
    Flat(Arc<[Value]>),
    /// Behind a thin pointer, so `Array` is 16 bytes and `Value` 24.
    Views(Arc<Vec<View>>),
}

/// A window into a shared chunk. Invariant: `start + len <= chunk.len()`,
/// `len > 0`, and `end` is the array length up to and including this view.
#[derive(Clone)]
pub(super) struct View {
    pub(super) chunk: Arc<[Value]>,
    pub(super) start: usize,
    pub(super) len: usize,
    pub(super) end: usize,
    /// The chunk was made by [`super::ArrayBuilder`] from pushed elements,
    /// not taken from a parsed or built flat array: it may be merged with
    /// its neighbour, where a shared source chunk is never copied.
    pub(super) fresh: bool,
}

impl View {
    pub(super) fn items(&self) -> &[Value] {
        &self.chunk[self.start..self.start + self.len]
    }

    /// The array index of this view's first element.
    pub(super) fn first(&self) -> usize {
        self.end - self.len
    }
}

/// The position of the view holding array index `index` (`views.len()` if
/// `index` is past the end). O(log views).
pub(super) fn locate(views: &[View], index: usize) -> usize {
    views.partition_point(|v| v.end <= index)
}

impl Default for Array {
    fn default() -> Self {
        Self(Rope::Flat(Arc::new([])))
    }
}

impl Array {
    /// An empty array.
    pub fn new() -> Self {
        Self::default()
    }

    /// A builder that assembles an array from elements and slices of other
    /// arrays, sharing their storage where it pays.
    pub fn builder() -> ArrayBuilder {
        ArrayBuilder::default()
    }

    /// The number of elements. O(1).
    pub fn len(&self) -> usize {
        match &self.0 {
            Rope::Flat(chunk) => chunk.len(),
            Rope::Views(views) => views.last().map_or(0, |v| v.end),
        }
    }

    /// Whether the array has no elements.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The element at `index`.
    pub fn get(&self, index: usize) -> Option<&Value> {
        match &self.0 {
            Rope::Flat(chunk) => chunk.get(index),
            Rope::Views(views) => {
                let view = views.get(locate(views, index))?;
                view.items().get(index - view.first())
            }
        }
    }

    /// The elements in order.
    pub fn iter(&self) -> ArrayIter<'_> {
        let (current, views): (&[Value], &[View]) = match &self.0 {
            Rope::Flat(chunk) => (chunk, &[]),
            Rope::Views(views) => (&[], views.as_slice()),
        };
        ArrayIter {
            current: current.iter(),
            views: views.iter(),
            left: self.len(),
        }
    }

    /// Whether both share storage (then they are equal).
    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Rope::Flat(a), Rope::Flat(b)) => Arc::ptr_eq(a, b),
            (Rope::Views(a), Rope::Views(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// The elements of an [`Array`] in order.
#[derive(Clone)]
pub struct ArrayIter<'a> {
    current: std::slice::Iter<'a, Value>,
    views: std::slice::Iter<'a, View>,
    left: usize,
}

impl<'a> Iterator for ArrayIter<'a> {
    type Item = &'a Value;

    fn next(&mut self) -> Option<&'a Value> {
        loop {
            if let Some(item) = self.current.next() {
                self.left -= 1;
                return Some(item);
            }
            self.current = self.views.next()?.items().iter();
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for ArrayIter<'_> {}

impl<'a> IntoIterator for &'a Array {
    type Item = &'a Value;
    type IntoIter = ArrayIter<'a>;
    fn into_iter(self) -> ArrayIter<'a> {
        self.iter()
    }
}

impl fmt::Debug for Array {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl From<Vec<Value>> for Array {
    fn from(items: Vec<Value>) -> Self {
        Self(Rope::Flat(items.into()))
    }
}

impl FromIterator<Value> for Array {
    fn from_iter<I: IntoIterator<Item = Value>>(items: I) -> Self {
        Self(Rope::Flat(items.into_iter().collect()))
    }
}

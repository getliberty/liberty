//! Editing arrays by path copying: only storage another clone shares is
//! copied, and in a large shared array only the edited element is.

use std::ops::Range;
use std::sync::Arc;

use super::ArrayBuilder;
use super::rope::{Rope, locate};
use crate::{Array, Error, Report, Value};

/// Shared chunks longer than this are not copied to edit one element: the
/// element is isolated into a chunk of its own instead.
const COPY_MAX: usize = 64;

impl Array {
    /// The element at `index` for editing.
    ///
    /// Storage this array owns alone is edited in place. A shared chunk of
    /// up to 64 elements is copied; in a longer one the element is split
    /// into its own chunk, so the rest stays shared: O(views) instead of
    /// O(n). Repeated isolations are flattened once there are more than 32
    /// views.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut Value> {
        if index >= self.len() {
            return None;
        }
        if self.must_isolate(index) {
            let item = self.get(index)?.clone();
            self.replace(index..index + 1, std::iter::once(item));
        }
        match &mut self.0 {
            Rope::Flat(chunk) => Arc::make_mut(chunk).get_mut(index),
            Rope::Views(views) => {
                let at = locate(views, index);
                let view = Arc::make_mut(views).get_mut(at)?;
                let offset = view.start + index - view.first();
                Arc::make_mut(&mut view.chunk).get_mut(offset)
            }
        }
    }

    /// Whether editing `index` in place would copy a chunk longer than
    /// `COPY_MAX`: the chunk is shared, or the view list holding it is
    /// (copying the list shares every chunk it names).
    fn must_isolate(&self, index: usize) -> bool {
        match &self.0 {
            Rope::Flat(chunk) => chunk.len() > COPY_MAX && Arc::strong_count(chunk) > 1,
            Rope::Views(views) => views.get(locate(views, index)).is_some_and(|view| {
                view.chunk.len() > COPY_MAX
                    && (Arc::strong_count(&view.chunk) > 1 || Arc::strong_count(views) > 1)
            }),
        }
    }

    /// Inserts `value` before position `index` (`index == len` appends).
    /// Costs as [`Array::splice`] of one element.
    pub fn insert(&mut self, index: usize, value: Value) -> Result<(), Error> {
        let len = self.len();
        if index > len {
            return Err(Error::IndexOutOfBounds { index, len });
        }
        self.replace(index..index, std::iter::once(value));
        Ok(())
    }

    /// Appends `value`: amortised O(log n) (see [`Array::splice`]).
    pub fn push(&mut self, value: Value) {
        let len = self.len();
        self.replace(len..len, std::iter::once(value));
    }

    /// Removes and returns the element at `index`, or `None` past the end.
    /// Costs as [`Array::splice`]; O(views) at the end.
    pub fn remove(&mut self, index: usize) -> Option<Value> {
        let item = self.get(index)?.clone();
        self.replace(index..index + 1, std::iter::empty());
        Some(item)
    }

    /// Replaces `self[range]` by `items` and reports the work done
    /// (views made, elements cloned or copied).
    ///
    /// Cost: O(views + items), plus the copies the build rules make. The
    /// array keeps the storage around `range` shared. At the end of the
    /// array (push, pop) that is amortised O(log n) per call: new elements
    /// go into fresh chunks that merge like a binary counter, so an array
    /// grown at its end has O(log n) views. In the middle, each edit adds
    /// up to two views and more than 32 are flattened, so a loop of middle
    /// edits costs amortised O(n / 16) each, like `Vec::insert`'s O(n).
    /// Arrays of 64 elements or fewer are always copied flat.
    pub fn splice(
        &mut self,
        range: Range<usize>,
        items: impl IntoIterator<Item = Value>,
    ) -> Result<Report, Error> {
        let len = self.len();
        if range.start > range.end || range.end > len {
            return Err(Error::RangeOutOfBounds {
                start: range.start,
                end: range.end,
                len,
            });
        }
        Ok(self.replace(range, items))
    }

    /// [`Array::splice`] for a range already checked to lie within `self`.
    fn replace(&mut self, range: Range<usize>, items: impl IntoIterator<Item = Value>) -> Report {
        let len = self.len();
        let mut builder = ArrayBuilder::default();
        builder.append_range(self, 0..range.start);
        for item in items {
            builder.push(item);
        }
        builder.append_range(self, range.end..len);
        let (array, report) = builder.build_with_report();
        *self = array;
        report
    }
}

#[cfg(test)]
mod tests {
    use super::Rope;
    use crate::{Array, Value};

    fn numbers(n: u32) -> Array {
        (0..n).map(Value::from).collect()
    }

    #[test]
    fn isolates_one_element_of_a_large_shared_array() {
        let original = numbers(10_000);
        let mut edited = original.clone();
        if let Some(slot) = edited.get_mut(5_000) {
            *slot = Value::from("x");
        }
        assert_eq!(original.get(5_000).and_then(Value::as_f64), Some(5_000.0));
        assert_eq!(edited.get(5_000).and_then(Value::as_str), Some("x"));
        assert_eq!(edited.get(4_999).and_then(Value::as_f64), Some(4_999.0));
        assert_eq!(edited.len(), 10_000);
    }

    #[test]
    fn edits_an_array_it_owns_alone_in_place() {
        let mut owned = numbers(10_000);
        let before = owned.get(0).map(std::ptr::from_ref);
        if let Some(slot) = owned.get_mut(3) {
            *slot = Value::Null;
        }
        assert_eq!(owned.get(0).map(std::ptr::from_ref), before);
    }

    #[test]
    fn inserts_removes_and_pushes() {
        let mut array = numbers(3);
        assert!(array.insert(1, Value::from(9)).is_ok());
        array.push(Value::from(7));
        assert_eq!(array.remove(0).and_then(|v| v.as_f64()), Some(0.0));
        let items: Vec<_> = array.iter().filter_map(Value::as_f64).collect();
        assert_eq!(items, [9.0, 1.0, 2.0, 7.0]);
        assert!(array.insert(9, Value::Null).is_err());
        assert!(array.remove(4).is_none());
    }

    #[test]
    fn keeps_logarithmically_many_views_while_growing_at_the_end() {
        let mut array = numbers(1_000);
        let source = array.clone();
        for i in 0..100_000 {
            array.push(Value::from(i));
        }
        let views = match &array.0 {
            Rope::Flat(_) => 0,
            Rope::Views(views) => views.len(),
        };
        // log₂(100,000) ≈ 17 fresh views, plus the shared source chunk.
        assert!(views <= 19, "{views} views");
        assert_eq!(array.len(), 101_000);
        assert!(source.len() == 1_000 && array.get(999).is_some_and(|v| v.as_f64() == Some(999.0)));
    }

    #[test]
    fn rejects_splice_ranges_outside_the_array() {
        let mut array = numbers(5);
        assert!(array.splice(2..6, []).is_err());
        let (start, end) = (3, 2);
        assert!(array.splice(start..end, []).is_err());
        assert!(array.splice(1..3, [Value::Null]).is_ok());
        assert_eq!(array.len(), 4);
    }
}

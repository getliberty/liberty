//! Assembling arrays from elements and slices of other arrays, and the
//! rules that decide between a flat array and views.

use std::ops::Range;
use std::sync::Arc;

use super::rope::{Array, Rope, View, locate};
use crate::{Error, Report, Value};

/// Arrays up to this length are always flat: copying them is cheaper than
/// keeping views.
const FLAT_MAX: usize = 64;
/// More views than this are flattened (bounds lookup and iteration cost).
const MAX_VIEWS: usize = 32;
/// Slices shorter than this are cloned element by element.
const VIEW_MIN: usize = 16;
/// Views must cover at least 1/`COVERAGE` of the chunks they keep alive;
/// otherwise a short array could pin a large chunk.
const COVERAGE: usize = 4;

/// Builds an [`Array`] from pushed elements and appended slices.
///
/// Appending a slice of at least 16 elements shares the source's storage:
/// one view per source chunk it touches, not one clone per element, and
/// contiguous slices of the same chunk merge into one view. [`build`]
/// flattens into one allocation when the array is short (≤ 64), has more
/// than 32 views, or covers less than a quarter of the chunks it would keep
/// alive.
///
/// Pushed elements go into chunks of their own ("fresh" chunks). When a
/// fresh chunk is made, it is merged with the fresh chunk before it while it
/// is at least half that one's length, like carries in a binary counter. So
/// an array grown at its end keeps O(log n) views, and each element is
/// copied O(log n) times over n pushes. Shared source chunks are never
/// merged: their storage stays shared.
///
/// [`build`]: ArrayBuilder::build
#[derive(Default)]
pub struct ArrayBuilder {
    views: Vec<View>,
    /// Elements pushed since the last view, not yet in a chunk.
    loose: Vec<Value>,
    /// Elements in `views`.
    viewed: usize,
    work: usize,
}

impl ArrayBuilder {
    /// Appends one element. Amortised O(1).
    pub fn push(&mut self, value: Value) {
        self.work += 1;
        self.loose.push(value);
    }

    /// Appends `source[range]`, sharing `source`'s storage where it pays:
    /// O(views of `source` in range) for slices of 16 or more elements,
    /// O(range) below.
    pub fn append_slice(&mut self, source: &Array, range: Range<usize>) -> Result<(), Error> {
        let len = source.len();
        if range.start > range.end || range.end > len {
            return Err(Error::RangeOutOfBounds {
                start: range.start,
                end: range.end,
                len,
            });
        }
        self.append_range(source, range);
        Ok(())
    }

    /// [`ArrayBuilder::append_slice`] for a range already checked to lie
    /// within `source`.
    pub(super) fn append_range(&mut self, source: &Array, range: Range<usize>) {
        if range.len() < VIEW_MIN {
            self.work += range.len();
            self.loose
                .extend(range.filter_map(|i| source.get(i).cloned()));
            return;
        }
        self.flush();
        match &source.0 {
            Rope::Flat(chunk) => self.view(chunk.clone(), range.start, range.len(), false),
            Rope::Views(views) => {
                for v in views.iter().skip(locate(views, range.start)) {
                    let first = v.first();
                    if first >= range.end {
                        break;
                    }
                    let (from, to) = (range.start.max(first), range.end.min(v.end));
                    self.view(v.chunk.clone(), v.start + from - first, to - from, v.fresh);
                }
            }
        }
    }

    /// The number of elements so far.
    pub fn len(&self) -> usize {
        self.viewed + self.loose.len()
    }

    /// Whether nothing was appended yet.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The array.
    pub fn build(self) -> Array {
        self.build_with_report().0
    }

    /// The array, and the work spent: elements cloned, views made, and the
    /// elements copied if it was flattened.
    pub fn build_with_report(mut self) -> (Array, Report) {
        let array = self.finish();
        (array, Report { work: self.work })
    }

    fn finish(&mut self) -> Array {
        if self.views.is_empty() {
            return Array(Rope::Flat(std::mem::take(&mut self.loose).into()));
        }
        if self.len() <= FLAT_MAX {
            return Array(Rope::Flat(self.flatten().into()));
        }
        self.flush();
        if let [only] = self.views.as_slice()
            && only.start == 0
            && only.len == only.chunk.len()
        {
            return Array(Rope::Flat(only.chunk.clone()));
        }
        if self.views.len() > MAX_VIEWS || self.sparse() {
            return Array(Rope::Flat(self.flatten().into()));
        }
        Array(Rope::Views(Arc::new(std::mem::take(&mut self.views))))
    }

    /// Whether the views cover less than 1/`COVERAGE` of the chunks they
    /// keep alive. O(views²), and views are at most `MAX_VIEWS` here.
    fn sparse(&self) -> bool {
        let kept: usize = self
            .views
            .iter()
            .enumerate()
            .filter(|(i, v)| {
                let mut earlier = self.views.iter().take(*i);
                !earlier.any(|e| Arc::ptr_eq(&e.chunk, &v.chunk))
            })
            .map(|(_, v)| v.chunk.len())
            .sum();
        self.viewed * COVERAGE < kept
    }

    /// Every element in one `Vec`: views cloned, loose elements moved.
    fn flatten(&mut self) -> Vec<Value> {
        let mut all = Vec::with_capacity(self.len());
        for view in self.views.drain(..) {
            self.work += view.len;
            all.extend_from_slice(view.items());
        }
        all.append(&mut self.loose);
        all
    }

    /// Moves the loose elements into a fresh chunk of their own, views it,
    /// and merges it into the fresh views before it (see the type's docs).
    fn flush(&mut self) {
        if !self.loose.is_empty() {
            let chunk: Arc<[Value]> = self.loose.drain(..).collect();
            let len = chunk.len();
            self.view(chunk, 0, len, true);
            self.carry();
        }
    }

    /// While the last two views are fresh and the last is at least half the
    /// length of the one before, replaces both by one fresh chunk holding
    /// their elements. Keeps fresh view lengths more than halving towards
    /// the end: O(log n) of them. Costs the elements copied.
    fn carry(&mut self) {
        while let [.., before, last] = self.views.as_slice()
            && before.fresh
            && last.fresh
            && last.len * 2 >= before.len
        {
            let len = before.len + last.len;
            let chunk: Arc<[Value]> = before.items().iter().chain(last.items()).cloned().collect();
            self.work += len;
            self.views.truncate(self.views.len() - 2);
            self.viewed -= len;
            self.view(chunk, 0, len, true);
        }
    }

    /// Appends a view of `chunk[start..start + len]`, extending the last
    /// view instead when it ends right where this one starts. `fresh` marks
    /// a chunk this crate made from pushed elements (see [`View::fresh`]).
    fn view(&mut self, chunk: Arc<[Value]>, start: usize, len: usize, fresh: bool) {
        if len == 0 {
            return;
        }
        self.work += 1;
        self.viewed += len;
        if let Some(last) = self.views.last_mut()
            && Arc::ptr_eq(&last.chunk, &chunk)
            && last.start + last.len == start
        {
            last.len += len;
            last.end = self.viewed;
            return;
        }
        let end = self.viewed;
        self.views.push(View {
            chunk,
            start,
            len,
            end,
            fresh,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::rope::Rope;
    use crate::{Array, Value};

    fn numbers(n: u32) -> Array {
        (0..n).map(Value::from).collect()
    }

    fn views(array: &Array) -> usize {
        match &array.0 {
            Rope::Flat(_) => 0,
            Rope::Views(views) => views.len(),
        }
    }

    fn appended(source: &Array, ranges: &[std::ops::Range<usize>]) -> Array {
        let mut builder = Array::builder();
        for range in ranges {
            assert!(builder.append_slice(source, range.clone()).is_ok());
        }
        builder.build()
    }

    #[test]
    fn shares_the_source_when_appending_large_slices() {
        let source = numbers(1000);
        let array = appended(&source, &[0..400, 600..1000]);
        assert_eq!(array.len(), 800);
        assert_eq!(views(&array), 2);
        assert_eq!(array.get(400).and_then(Value::as_f64), Some(600.0));
    }

    #[test]
    fn merges_contiguous_slices_of_one_chunk() {
        let source = numbers(1000);
        let array = appended(&source, &[0..500, 500..1000]);
        assert!(array.ptr_eq(&source));
    }

    #[test]
    fn flattens_short_arrays() {
        let source = numbers(1000);
        assert_eq!(views(&appended(&source, &[0..30, 500..530])), 0);
    }

    #[test]
    fn flattens_views_that_pin_mostly_unused_chunks() {
        let source = numbers(10_000);
        let array = appended(&source, &[0..100, 5000..5100]);
        assert_eq!(views(&array), 0);
        assert_eq!(array.len(), 200);
    }

    #[test]
    fn flattens_more_than_32_views() {
        let sources: Vec<Array> = (0..33).map(|_| numbers(100)).collect();
        let mut builder = Array::builder();
        for source in &sources {
            assert!(builder.append_slice(source, 0..100).is_ok());
        }
        let array = builder.build();
        assert_eq!(views(&array), 0);
        assert_eq!(array.len(), 3300);
    }

    #[test]
    fn rejects_ranges_outside_the_source() {
        let source = numbers(10);
        let mut builder = Array::builder();
        assert!(builder.append_slice(&source, 5..11).is_err());
        let (start, end) = (6, 5);
        assert!(builder.append_slice(&source, start..end).is_err());
    }
}

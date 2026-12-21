//! A stable sort whose comparison may fail: the sort stops at the first
//! error. `order()` pays each comparison of long keys as it runs (SEC-15),
//! so the step limit and the deadline stop a sort mid-way; `slice::sort_by`
//! cannot be stopped, and a comparator that gives up by answering `Equal`
//! breaks the total order it relies on.

use std::cmp::Ordering;
use std::ops::Range;

/// Elements a run is first sorted by insertion over.
const RUN: usize = 16;

/// Sorts `items` stably by `compare`, or returns its first error (`items`
/// is then some permutation of itself). Bottom-up merge sort over
/// insertion-sorted runs of [`RUN`]: `O(n log n)` comparisons, `O(n)`
/// extra space, an element moves only past one it compares greater than.
pub(crate) fn try_sort_by<T: Copy, E>(
    items: &mut [T],
    mut compare: impl FnMut(&T, &T) -> Result<Ordering, E>,
) -> Result<(), E> {
    let n = items.len();
    for run in items.chunks_mut(RUN) {
        for i in 1..run.len() {
            let mut j = i;
            while j > 0 && compare(&run[j - 1], &run[j])?.is_gt() {
                run.swap(j - 1, j);
                j -= 1;
            }
        }
    }
    if n <= RUN {
        return Ok(());
    }
    let mut buffer = items.to_vec();
    let mut in_items = true;
    let mut width = RUN;
    while width < n {
        let (from, to): (&[T], &mut [T]) = if in_items {
            (&*items, &mut buffer)
        } else {
            (&buffer, &mut *items)
        };
        for lo in (0..n).step_by(2 * width) {
            let mid = (lo + width).min(n);
            let hi = (lo + 2 * width).min(n);
            merge(&from[lo..hi], mid - lo, &mut to[lo..hi], &mut compare)?;
        }
        in_items = !in_items;
        width *= 2;
    }
    if !in_items {
        items.copy_from_slice(&buffer);
    }
    Ok(())
}

/// The first `count` of `items` in the order [`try_sort_by`] gives them,
/// sorted, or the first error of `compare`. A max-heap of the best so far:
/// `O(n + count · log count · log(n / count))` comparisons on shuffled
/// input, at most `2 · n · log₂ count` and the final sort's, `O(count)`
/// space.
pub(crate) fn try_first_by<E>(
    items: Range<usize>,
    count: usize,
    mut compare: impl FnMut(&usize, &usize) -> Result<Ordering, E>,
) -> Result<Vec<usize>, E> {
    // Equal items are ordered by position, as a stable sort leaves them.
    let mut after = |a: &usize, b: &usize| Ok(compare(a, b)?.then(a.cmp(b)).is_gt());
    let mut heap: Vec<usize> = items.clone().take(count).collect();
    for root in (0..heap.len() / 2).rev() {
        sift_down(&mut heap, root, &mut after)?;
    }
    for item in items.skip(count) {
        let Some(last) = heap.first_mut() else { break };
        if after(last, &item)? {
            *last = item;
            sift_down(&mut heap, 0, &mut after)?;
        }
    }
    // By position first, so the stable sort breaks ties by it.
    heap.sort_unstable();
    try_sort_by(&mut heap, compare)?;
    Ok(heap)
}

/// Moves `heap[at]` below every child that comes after it.
fn sift_down<E>(
    heap: &mut [usize],
    mut at: usize,
    after: &mut impl FnMut(&usize, &usize) -> Result<bool, E>,
) -> Result<(), E> {
    loop {
        let left = 2 * at + 1;
        let Some(mut child) = heap.get(left).map(|_| left) else {
            return Ok(());
        };
        if let Some(right) = heap.get(left + 1)
            && after(right, &heap[left])?
        {
            child = left + 1;
        }
        if !after(&heap[child], &heap[at])? {
            return Ok(());
        }
        heap.swap(at, child);
        at = child;
    }
}

/// Merges the sorted halves `from[..mid]` and `from[mid..]` into `to`,
/// taking from the left on ties (stable).
fn merge<T: Copy, E>(
    from: &[T],
    mid: usize,
    to: &mut [T],
    compare: &mut impl FnMut(&T, &T) -> Result<Ordering, E>,
) -> Result<(), E> {
    let (left, right) = from.split_at(mid);
    let (mut i, mut j) = (0, 0);
    for slot in to.iter_mut() {
        let take_right = match (left.get(i), right.get(j)) {
            (Some(a), Some(b)) => compare(b, a)?.is_lt(),
            (None, _) => true,
            (Some(_), None) => false,
        };
        if take_right {
            *slot = right[j];
            j += 1;
        } else {
            *slot = left[i];
            i += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use proptest::prelude::*;

    use super::{try_first_by, try_sort_by};

    proptest! {
        #[test]
        fn sorts_stably_like_the_standard_sort(items in prop::collection::vec((0u8..8, any::<u16>()), 0..300)) {
            let mut ours = items.clone();
            let result: Result<(), Infallible> = try_sort_by(&mut ours, |a, b| Ok(a.0.cmp(&b.0)));
            prop_assert!(result.is_ok());
            let mut expected = items;
            expected.sort_by_key(|item| item.0);
            prop_assert_eq!(ours, expected);
        }

        #[test]
        fn the_first_are_those_of_the_stable_sort(
            items in prop::collection::vec(0u8..8, 0..300), count in 0usize..320,
        ) {
            let by = |a: &usize, b: &usize| Ok::<_, Infallible>(items[*a].cmp(&items[*b]));
            let mut sorted: Vec<usize> = (0..items.len()).collect();
            sorted.sort_by_key(|&i| items[i]);
            sorted.truncate(count);
            prop_assert_eq!(try_first_by(0..items.len(), count, by), Ok(sorted));
        }
    }

    #[test]
    fn stops_at_the_first_error() {
        let mut items: Vec<u32> = (0..100).rev().collect();
        let mut compared = 0;
        let result = try_sort_by(&mut items, |a, b| {
            compared += 1;
            if compared > 10 {
                Err("stop")
            } else {
                Ok(a.cmp(b))
            }
        });
        assert_eq!(result, Err("stop"));
        assert_eq!(compared, 11);
    }
}

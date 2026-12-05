//! A writable array on the output stack.
//!
//! Elements go onto the shared scratch stack, and the array is allocated
//! once, at its exact size, when finished. The first slice of the input of
//! at least [`SHARE_MIN`] elements switches to an [`ArrayBuilder`], which
//! shares the input's storage (rope views) instead of cloning each element,
//! so `ArrayAppendSlice` on a 10k-element array costs O(views), not O(n).

use liberty_value::{Array, ArrayBuilder, Value};

use super::slice::Slice;
use crate::Error;

/// Slices at least this long go through [`ArrayBuilder`], which may share
/// them; shorter ones are cloned (a reference-count bump per element is
/// cheaper than a builder for a handful of elements).
const SHARE_MIN: usize = 16;

pub(super) enum ArrayOut {
    /// Elements in the scratch stack from `start`.
    Items { start: usize },
    /// Elements and shared slices of other arrays.
    Builder(Box<ArrayBuilder>),
}

impl ArrayOut {
    /// An empty array whose elements start at the end of `items`. The
    /// first array of an apply reserves room for [`SHARE_MIN`] elements:
    /// one allocation instead of growing 4, 8, 16.
    pub(super) fn new(items: &mut Vec<Value>) -> Self {
        if items.capacity() == 0 {
            items.reserve(SHARE_MIN);
        }
        Self::Items { start: items.len() }
    }

    /// Appends `value`. Amortised O(1).
    pub(super) fn push(&mut self, value: Value, items: &mut Vec<Value>) {
        match self {
            Self::Items { .. } => items.push(value),
            Self::Builder(builder) => builder.push(value),
        }
    }

    /// Appends `source[slice]`: O(slice) clones below [`SHARE_MIN`]
    /// elements, O(views of `source`) at or above it. `slice` was checked
    /// against `source`; a breach is [`Error::SliceOutOfRange`].
    pub(super) fn append(
        &mut self,
        source: &Array,
        slice: Slice,
        items: &mut Vec<Value>,
    ) -> Result<(), Error> {
        match self {
            Self::Items { .. } if slice.range().len() < SHARE_MIN => {
                for index in slice.range() {
                    items.push(source.get(index).ok_or(slice.out_of_range())?.clone());
                }
                Ok(())
            }
            Self::Items { start } => {
                let mut builder = Box::new(ArrayBuilder::default());
                for item in items.drain(*start..) {
                    builder.push(item);
                }
                share(&mut builder, source, slice)?;
                *self = Self::Builder(builder);
                Ok(())
            }
            Self::Builder(builder) => share(builder, source, slice),
        }
    }

    /// The array; one allocation for elements on the scratch stack.
    pub(super) fn finish(self, items: &mut Vec<Value>) -> Array {
        match self {
            // `Drain` has an exact length, so this allocates once.
            Self::Items { start } => items.drain(start..).collect(),
            Self::Builder(builder) => builder.build(),
        }
    }
}

/// Appends `source[slice]` to `builder`, sharing storage where it pays.
fn share(builder: &mut ArrayBuilder, source: &Array, slice: Slice) -> Result<(), Error> {
    builder
        .append_slice(source, slice.range())
        .map_err(Error::from_value_error)
}

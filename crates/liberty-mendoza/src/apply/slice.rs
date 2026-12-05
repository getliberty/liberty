//! A slice range of an `*AppendSlice` operation, checked once against its
//! source: holding a [`Slice`] proves `left <= right <= len`.
//!
//! The check runs after the input type and before the output type, the
//! order Go's applier uses (mendoza-js checks nothing).

use std::ops::Range;

use crate::Error;

#[derive(Clone, Copy, Debug)]
pub(super) struct Slice {
    left: usize,
    right: usize,
    len: usize,
}

impl Slice {
    /// `left..right` of a source of length `len`, or
    /// [`Error::SliceOutOfRange`] if it is reversed or past the end.
    pub(super) fn within(left: usize, right: usize, len: usize) -> Result<Self, Error> {
        if left > right || right > len {
            return Err(Error::SliceOutOfRange { left, right, len });
        }
        Ok(Self { left, right, len })
    }

    pub(super) fn range(self) -> Range<usize> {
        self.left..self.right
    }

    pub(super) fn is_empty(self) -> bool {
        self.left == self.right
    }

    /// The error for this slice, for a source that turned out shorter
    /// than checked (an invariant breach, reported, not assumed away).
    pub(super) fn out_of_range(self) -> Error {
        Error::SliceOutOfRange {
            left: self.left,
            right: self.right,
            len: self.len,
        }
    }
}

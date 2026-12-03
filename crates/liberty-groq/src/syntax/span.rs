//! Byte-offset spans into the query text.

use std::fmt;
use std::ops::Range;

use super::error::{ErrorKind, SyntaxError};

/// A half-open byte range `start..end` into the query text.
///
/// Offsets are `u32`: every span of a query comes from its [`SourceLen`],
/// which [`tokenize`](super::tokenize) checks once, so every offset fits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct Span {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl Span {
    /// Creates the span `start..end`.
    pub(crate) const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// The empty span at `offset`, used for "end of query" errors.
    pub(crate) const fn empty(offset: u32) -> Self {
        Self::new(offset, offset)
    }

    /// The smallest span covering both `self` and `other`.
    #[must_use]
    pub(crate) fn to(self, other: Self) -> Self {
        Self::new(self.start.min(other.start), self.end.max(other.end))
    }
}

/// The byte length of a query text checked to fit in `u32`, so every byte
/// offset into that text converts to a [`Span`] offset without a check.
///
/// Made only by [`SourceLen::of`], once per query (in
/// [`tokenize`](super::tokenize)): the one place a too-long query is
/// rejected, and the reason every later conversion is infallible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceLen(u32);

impl SourceLen {
    /// The length of `src`, or [`ErrorKind::QueryTooLong`] when it exceeds
    /// `u32::MAX` bytes.
    pub(crate) fn of(src: &str) -> Result<Self, SyntaxError> {
        Self::checked(src.len())
    }

    fn checked(len: usize) -> Result<Self, SyntaxError> {
        let Ok(checked) = u32::try_from(len) else {
            return Err(SyntaxError::new(
                ErrorKind::QueryTooLong(len),
                Span::empty(0),
            ));
        };
        Ok(Self(checked))
    }

    /// The length in bytes: the offset of the end of the query.
    pub(crate) const fn get(self) -> u32 {
        self.0
    }

    /// The span of the byte range `range` of the checked text. O(1).
    pub(crate) fn span(self, range: Range<usize>) -> Span {
        Span::new(self.offset(range.start), self.offset(range.end))
    }

    /// Byte offset `at` of the checked text; `at` is at most its length.
    fn offset(self, at: usize) -> u32 {
        debug_assert!(
            at <= self.0 as usize,
            "offset {at} past the query's {} bytes",
            self.0
        );
        #[expect(
            clippy::cast_possible_truncation,
            reason = "`at` is at most the length, which `SourceLen::of` checked fits in u32"
        )]
        let offset = at as u32;
        offset
    }
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

impl From<Span> for Range<usize> {
    fn from(span: Span) -> Self {
        span.start as usize..span.end as usize
    }
}

#[cfg(test)]
mod tests {
    use super::{SourceLen, Span};
    use crate::syntax::error::ErrorKind;

    #[test]
    fn merges_and_converts() {
        let span = Span::new(3, 5).to(Span::new(1, 4));
        assert_eq!(span, Span::new(1, 5));
        assert_eq!(std::ops::Range::<usize>::from(span), 1..5);
        assert_eq!(Span::empty(7), Span::new(7, 7));
        assert_eq!(format!("{span:?}"), "1..5");
    }

    #[test]
    fn source_len_converts_ranges_of_the_checked_text() {
        let len = SourceLen::of("abcdef").unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(len.get(), 6);
        assert_eq!(len.span(2..6), Span::new(2, 6));
    }

    #[test]
    fn source_len_rejects_lengths_past_u32() {
        let fits = SourceLen::checked(u32::MAX as usize).map(SourceLen::get);
        assert_eq!(fits, Ok(u32::MAX));
        let huge = u32::MAX as usize + 1;
        let err = SourceLen::checked(huge).err();
        assert_eq!(
            err.map(|err| (err.kind, err.span)),
            Some((ErrorKind::QueryTooLong(huge), Span::empty(0)))
        );
    }
}

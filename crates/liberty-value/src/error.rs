//! The crate's error type.

/// What can go wrong when parsing JSON or editing a value.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The input is not JSON (or has trailing characters after the value).
    #[error("invalid JSON: {0}")]
    Syntax(#[source] serde_json::Error),
    /// The input escapes half of a UTF-16 surrogate pair on its own
    /// (`"\ud800"`). `JSON.parse` accepts it; a Rust string cannot hold it.
    #[error(
        "lone UTF-16 surrogate escape at line {line}, column {column}: a \\uD800-\\uDBFF \
         escape must be followed by a \\uDC00-\\uDFFF escape (strings here are UTF-8 \
         and cannot hold half a pair)"
    )]
    LoneSurrogate {
        /// 1-based line of the escape's backslash.
        line: usize,
        /// 1-based byte column of the escape's backslash.
        column: usize,
    },
    /// The input nests arrays and objects deeper than the limit.
    #[error("JSON nests deeper than {max} levels")]
    TooDeep {
        /// The limit, [`crate::MAX_DEPTH`].
        max: usize,
    },
    /// An array index past the end.
    #[error("index {index} is out of bounds for an array of length {len}")]
    IndexOutOfBounds {
        /// The index asked for.
        index: usize,
        /// The array's length.
        len: usize,
    },
    /// An array range that is reversed or reaches past the end.
    #[error("range {start}..{end} is out of bounds for an array of length {len}")]
    RangeOutOfBounds {
        /// First index of the range.
        start: usize,
        /// One past the last index of the range.
        end: usize,
        /// The array's length.
        len: usize,
    },
    /// A number that is not a finite double (JavaScript has no other kind).
    #[error("number {text} is not a finite double")]
    Number {
        /// The number as text.
        text: String,
    },
}

/// A decoded object key or string value contains U+0000.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("a JSON string or key contains a NUL character")]
pub struct NulCharacter;

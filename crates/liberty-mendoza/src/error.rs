//! The single error type of the crate: creating, decoding and applying
//! patches.

use crate::OpKind;

/// Why a patch could not be created, decoded or applied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The wire form of a patch is not a JSON array.
    #[error("a mendoza patch must be a JSON array")]
    NotAnArray,
    /// An opcode is not one of the 24 known operations.
    #[error("unknown opcode: {0}")]
    UnknownOpcode(String),
    /// The patch ended in the middle of an operation.
    #[error("operation {op} is missing a parameter")]
    MissingParameter {
        /// Name of the truncated operation.
        op: OpKind,
    },
    /// A parameter that must be a non-negative integer is something else.
    #[error("operation {op} expects a non-negative integer, got {found}")]
    ExpectedUint {
        /// Name of the operation.
        op: OpKind,
        /// The offending JSON value.
        found: String,
    },
    /// A parameter that must be a string is something else.
    #[error("operation {op} expects a string, got {found}")]
    ExpectedString {
        /// Name of the operation.
        op: OpKind,
        /// The offending JSON value.
        found: String,
    },
    /// An operation needs an input value but the input stack is empty.
    #[error("the input stack is empty")]
    EmptyInputStack,
    /// An operation needs an output value but the output stack is empty.
    #[error("the output stack is empty")]
    EmptyOutputStack,
    /// The input value has the wrong JSON type for the operation.
    #[error("the input value is not {expected}")]
    InputType {
        /// The JSON type the operation needs.
        expected: &'static str,
    },
    /// The output value has the wrong JSON type for the operation.
    #[error("the output value is not {expected}")]
    OutputType {
        /// The JSON type the operation needs.
        expected: &'static str,
    },
    /// A field or element index is past the end of the input value.
    #[error("index {index} is out of range for a value of length {len}")]
    IndexOutOfRange {
        /// The requested index.
        index: usize,
        /// Number of fields or elements of the input value.
        len: usize,
    },
    /// A slice range is reversed or past the end of the input value.
    #[error("slice {left}..{right} is out of range for a value of length {len}")]
    SliceOutOfRange {
        /// Inclusive start.
        left: usize,
        /// Exclusive end.
        right: usize,
        /// Length of the input array, or byte length of the input string.
        len: usize,
    },
    /// `PushParent` asked for an ancestor deeper than the input stack.
    #[error("PushParent: no such parent in the input stack")]
    NoSuchParent,
    /// `ReturnIntoObjectSameKey` ran while the input value was not entered by key.
    #[error("the input value was not entered through an object field")]
    MissingKey,
    /// A document given to `create_patch`, the document `apply_patch` would
    /// build, or a value in a decoded patch nests deeper than `MAX_DEPTH`.
    #[error("the document nests deeper than {limit} levels")]
    TooDeep {
        /// The deepest nesting accepted.
        limit: usize,
    },
    /// A `serde_json` value in a patch has no document value form (migration
    /// adapter `Patch::from_json` only).
    #[error("invalid patch value: {0}")]
    InvalidValue(String),
}

impl Error {
    /// The error for a `liberty-value` operation that failed: a
    /// `serde_json` value that did not convert, or a slice out of range.
    pub(crate) fn from_value_error(error: liberty_value::Error) -> Self {
        match error {
            liberty_value::Error::TooDeep { max } => Self::TooDeep { limit: max },
            liberty_value::Error::RangeOutOfBounds { start, end, len } => Self::SliceOutOfRange {
                left: start,
                right: end,
                len,
            },
            other => Self::InvalidValue(other.to_string()),
        }
    }
}

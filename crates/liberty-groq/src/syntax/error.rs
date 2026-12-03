//! Syntax errors: what went wrong, and where.

use super::span::Span;
use crate::ParseKind;

/// A lexing or parsing error at a byte range of the query.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{kind}")]
pub(crate) struct SyntaxError {
    pub(crate) kind: ErrorKind,
    pub(crate) span: Span,
}

impl SyntaxError {
    pub(crate) const fn new(kind: ErrorKind, span: Span) -> Self {
        Self { kind, span }
    }
}

/// The reason a query was rejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub(crate) enum ErrorKind {
    #[error("query is {0} bytes long; at most 4 GiB is supported")]
    QueryTooLong(usize),
    #[error("unexpected character `{0}`")]
    UnexpectedChar(char),
    #[error("unterminated string literal")]
    UnterminatedString,
    #[error("invalid escape sequence `\\{0}`")]
    InvalidEscape(char),
    #[error("malformed unicode escape; expected `\\uXXXX` or `\\u{{X..}}`")]
    MalformedUnicodeEscape,
    #[error("escape `U+{0:04X}` is not a valid unicode scalar value")]
    InvalidCodePoint(u32),
    #[error("missing digits after the exponent marker")]
    MissingExponentDigits,
    #[error("malformed number literal")]
    MalformedNumber(#[source] std::num::ParseFloatError),
    #[error("expected a parameter name after `$`")]
    MissingParamName,
    #[error("expression too large or too deeply nested (limit {0})")]
    TooDeep(u32),
    #[error("expected {expected}, found {found}")]
    Expected {
        expected: &'static str,
        found: &'static str,
    },
    #[error("expected {expected}, found end of query")]
    UnclosedBracket { open: u32, expected: &'static str },
    #[error("expected `,` or `}}` in object, found end of query")]
    UnclosedObject { open: u32 },
    #[error("comparison operators are non-associative; add parentheses around one side of `{0}`")]
    NonAssociative(&'static str),
    #[error("`=>` is only allowed as a function argument or an object entry")]
    MisplacedPair,
    #[error("`{0}` is only allowed as an argument of a pipe function such as `order()`")]
    MisplacedOrder(&'static str),
}

impl ErrorKind {
    /// Maps this internal syntax error kind to the public [`ParseKind`].
    pub(crate) fn parse_kind(&self) -> ParseKind {
        match self {
            Self::Expected {
                expected: "an expression",
                found: "end of query",
            } => ParseKind::UnexpectedEofExpectedExpression,
            Self::UnclosedBracket { open, .. } => ParseKind::UnclosedBracket {
                open: *open as usize,
            },
            Self::UnclosedObject { open } => ParseKind::UnclosedObject {
                open: *open as usize,
            },
            Self::QueryTooLong(_)
            | Self::UnexpectedChar(_)
            | Self::UnterminatedString
            | Self::InvalidEscape(_)
            | Self::MalformedUnicodeEscape
            | Self::InvalidCodePoint(_)
            | Self::MissingExponentDigits
            | Self::MalformedNumber(_)
            | Self::MissingParamName
            | Self::TooDeep(_)
            | Self::Expected { .. }
            | Self::NonAssociative(_)
            | Self::MisplacedPair
            | Self::MisplacedOrder(_) => ParseKind::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ErrorKind, Span, SyntaxError};

    #[test]
    fn messages_are_precise() {
        let err = SyntaxError::new(
            ErrorKind::Expected {
                expected: "`]`",
                found: "end of query",
            },
            Span::empty(3),
        );
        assert_eq!(err.to_string(), "expected `]`, found end of query");
        assert_eq!(
            ErrorKind::InvalidCodePoint(0xD800).to_string(),
            "escape `U+D800` is not a valid unicode scalar value"
        );
        assert_eq!(
            ErrorKind::MalformedUnicodeEscape.to_string(),
            "malformed unicode escape; expected `\\uXXXX` or `\\u{X..}`"
        );
    }
}

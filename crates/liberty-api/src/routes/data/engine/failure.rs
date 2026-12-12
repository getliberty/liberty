//! How a groq error of one query becomes an [`ApiError`]: parse errors
//! with Sanity's hosted descriptions and UTF-16 offsets (oracle
//! `groq-parse-error`), limits, runtime errors, the store's typed failures
//! and the deadline. Shared by `/data/query`, `/data/listen` and
//! `/data/mutate` selection queries.

use std::ops::Range;
use std::time::Duration;

use liberty_groq::{Error as GroqError, LimitExceeded, ParseKind, ValidationKind};
use liberty_store::StoreError;

use crate::error::{ApiError, BadRequestKind};

/// Maps a groq error for the query `text`. Syntax and validation errors
/// are the client's (`queryParseError`), as is a runtime error of a valid
/// query (400); a store failure maps as a [`StoreError`] (never an empty
/// result); any other source failure or a broken engine invariant is the
/// server's (500); the deadline is a timeout of `timeout`.
pub(crate) fn query_error(error: GroqError, text: &str, timeout: Duration) -> ApiError {
    match error {
        GroqError::Parse {
            kind,
            message,
            span,
        } => parse_error(kind, message, span, text),
        GroqError::Validation { kind, span } => validation_error(&kind, span, text),
        GroqError::Unsupported { function, span } => ApiError::QueryParse {
            description: format!("function {function}() is not supported"),
            query: text.to_owned(),
            start: non_zero(utf16_offset(text, span.start)),
            end: non_zero(utf16_offset(text, span.end)),
        },
        GroqError::Limit(LimitExceeded::Deadline) => ApiError::Timeout {
            duration: timeout,
            gate: None,
        },
        GroqError::Limit(limit) => ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("Query exceeds a limit: {limit}"),
        },
        GroqError::Runtime { kind, .. } => ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: kind.to_string(),
        },
        // The store's typed failure is mapped as everywhere else (scan
        // limit 400, overload 503, statement timeout 504); any other
        // source's failure is the server's.
        GroqError::Source(source) => match source.downcast::<StoreError>() {
            Ok(store) => store.into(),
            Err(other) => ApiError::internal(format!("document source: {other}")),
        },
        GroqError::Internal { invariant, .. } => {
            ApiError::internal(format!("GROQ engine invariant broken: {invariant}"))
        }
    }
}

/// Formats a syntax error into Sanity's hosted `queryParseError` shape
/// (oracle `groq-parse-error`).
fn parse_error(kind: ParseKind, message: String, span: Range<usize>, text: &str) -> ApiError {
    let eof = utf16_offset(text, text.len()) + 1;
    let (description, start, end) = match kind {
        ParseKind::UnexpectedEofExpectedExpression => (
            "unexpected end-of-file, expected expression".to_owned(),
            Some(eof),
            Some(eof),
        ),
        ParseKind::UnclosedBracket { open } => (
            "expected ']' following expression".to_owned(),
            non_zero(utf16_offset(text, open)),
            Some(eof),
        ),
        ParseKind::UnclosedObject { open } => (
            "expected '}' following object body".to_owned(),
            non_zero(utf16_offset(text, open)),
            non_zero(utf16_offset(text, span.end)),
        ),
        ParseKind::Other => (
            message,
            non_zero(utf16_offset(text, span.start)),
            non_zero(utf16_offset(text, span.end)),
        ),
    };
    ApiError::QueryParse {
        description,
        query: text.to_owned(),
        start,
        end,
    }
}

/// Formats a validation error into Sanity's hosted `queryParseError` shape
/// (oracle `groq-parse-error`).
fn validation_error(kind: &ValidationKind, span: Range<usize>, text: &str) -> ApiError {
    let start = non_zero(utf16_offset(text, span.start));
    let end = utf16_offset(text, span.end);
    let (description, end) = match (kind, text.get(span)) {
        (ValidationKind::UndefinedParameter, Some(param)) => (
            format!("param {param} referenced, but not provided"),
            non_zero(end.saturating_sub(1)),
        ),
        (ValidationKind::UnknownFunction, Some(name)) => {
            (format!("Undefined function \"{name}\""), non_zero(end))
        }
        _ => (kind.to_string(), non_zero(end)),
    };
    ApiError::QueryParse {
        description,
        query: text.to_owned(),
        start,
        end,
    }
}

/// Zero offsets are omitted from `queryParseError` JSON (Sanity's Go
/// `omitempty`, oracle `groq-parse-error` `nope(1)`).
const fn non_zero(offset: usize) -> Option<usize> {
    if offset == 0 { None } else { Some(offset) }
}

/// The UTF-16 code-unit offset (JavaScript string index) of byte `offset`
/// in `text`; an offset inside a character counts that character as
/// started. O(offset).
fn utf16_offset(text: &str, offset: usize) -> usize {
    text.char_indices()
        .take_while(|(index, _)| *index < offset)
        .map(|(_, c)| c.len_utf16())
        .sum()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use liberty_groq::{DateTime, EvalContext, MemorySource, evaluate, parse};
    use serde_json::json;

    use super::{query_error, utf16_offset};

    fn render(query: &str) -> serde_json::Value {
        let err = match parse(query) {
            Ok(parsed) => evaluate(
                &parsed,
                &MemorySource::default(),
                &EvalContext::new(DateTime::EPOCH),
            )
            .expect_err("query must fail"),
            Err(err) => err,
        };
        let api = query_error(err, query, Duration::from_secs(5));
        serde_json::to_value(api.channel_error()).unwrap()
    }

    #[test]
    fn utf16_offsets_count_code_units() {
        let text = "é😀x";
        assert_eq!(utf16_offset(text, 0), 0);
        assert_eq!(utf16_offset(text, 2), 1);
        assert_eq!(utf16_offset(text, 6), 3);
        assert_eq!(utf16_offset(text, 7), 4);
        assert_eq!(utf16_offset(text, 100), 4);
    }

    /// Oracle `groq-parse-error`: every recorded malformed query produces
    /// Sanity's exact description and start/end offsets.
    #[test]
    fn groq_parse_errors_match_hosted_descriptions_and_positions() {
        assert_eq!(
            render("*[_type == "),
            json!({"error": {
                "type": "queryParseError",
                "description": "unexpected end-of-file, expected expression",
                "query": "*[_type == ",
                "start": 12,
                "end": 12
            }})
        );
        assert_eq!(
            render("*[_typ"),
            json!({"error": {
                "type": "queryParseError",
                "description": "expected ']' following expression",
                "query": "*[_typ",
                "start": 1,
                "end": 7
            }})
        );
        assert_eq!(
            render(r#"*[_type == "a"]{"#),
            json!({"error": {
                "type": "queryParseError",
                "description": "expected '}' following object body",
                "query": r#"*[_type == "a"]{"#,
                "start": 15,
                "end": 16
            }})
        );
        assert_eq!(
            render("*[_type == $missing]"),
            json!({"error": {
                "type": "queryParseError",
                "description": "param $missing referenced, but not provided",
                "query": "*[_type == $missing]",
                "start": 11,
                "end": 18
            }})
        );
        assert_eq!(
            render("nope(1)"),
            json!({"error": {
                "type": "queryParseError",
                "description": "Undefined function \"nope\"",
                "query": "nope(1)",
                "end": 4
            }})
        );
    }
}

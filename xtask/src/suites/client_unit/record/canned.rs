//! The answer a mocked test gave a request, typed: what the verdict may
//! compare (`replay/verdict.rs`) is decided from this alone.

use serde::Deserialize;
use serde_json::Value;

/// The body of a canned error answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) enum CannedBody {
    /// No body: the test made up a status to drive the client's error
    /// handling, with nothing a server would send.
    Empty,
    /// A content-lake error (`{"error": {"type": …}}`): its type.
    Typed(String),
    /// A Boom error (`{"statusCode": <number>, "error": <string>, …}`), the
    /// other shape the API answers errors with.
    Boom,
    /// Another JSON object that carries a message (`message`, a string
    /// `error`, or `error.message`), as the Media Library and Functions
    /// APIs answer a missing resource.
    Message,
    /// A body in no shape the API sends (plain text, an unknown JSON shape)
    /// or one not read (a scripted stream): made up to drive the client's
    /// handling of odd answers.
    Unshaped,
}

/// What the mock answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) enum Canned {
    /// A status, and for a 4xx or 5xx its body.
    Status { status: u16, body: CannedBody },
    /// A 4xx the same recording answers with a 2xx for the identical
    /// request elsewhere (`twins.rs`): the test chose it.
    Contradicted { status: u16 },
    /// The test made the request fail at the transport.
    TransportError,
    /// No answer was noted for this request (a stalled stream, or one the
    /// test aborted).
    Unknown,
}

/// The recorder's `answer` field.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::suites::client_unit) struct Answer {
    status: Option<u16>,
    error: Option<String>,
    /// The body of an error answer (4xx, 5xx), as text.
    body: Option<String>,
    /// The error answer had a scripted stream body, not read.
    streamed: bool,
}

impl Canned {
    /// The canned answer the recorder noted (`None`: none noted).
    pub(in crate::suites::client_unit) fn from_answer(answer: Option<&Answer>) -> Self {
        match answer {
            Some(Answer {
                status: Some(status),
                streamed: true,
                ..
            }) => Self::Status {
                status: *status,
                body: CannedBody::Unshaped,
            },
            Some(Answer {
                status: Some(status),
                body,
                ..
            }) => Self::Status {
                status: *status,
                body: CannedBody::of(body.as_deref()),
            },
            Some(Answer { error: Some(_), .. }) => Self::TransportError,
            _ => Self::Unknown,
        }
    }
}

impl CannedBody {
    fn of(text: Option<&str>) -> Self {
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return Self::Empty;
        };
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return Self::Unshaped;
        };
        if let Some(typed) = typed_error(&value) {
            return Self::Typed(typed.kind);
        }
        let boom = value.get("statusCode").is_some_and(Value::is_u64)
            && value.get("error").is_some_and(Value::is_string);
        if boom {
            return Self::Boom;
        }
        let text_at = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
        };
        let error = value.get("error");
        let message = text_at(value.get("message"))
            || text_at(error)
            || text_at(error.and_then(|error| error.get("message")));
        if message {
            Self::Message
        } else {
            Self::Unshaped
        }
    }
}

/// A content-lake error body (`{"error": {"type": …}}`): `error.type`, and
/// the `error.type` of each of its `error.items` (a `mutationError` names
/// the failed mutations).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) struct TypedError {
    pub(in crate::suites::client_unit) kind: String,
    /// One entry per item; an item without a string type is `None`.
    pub(in crate::suites::client_unit) items: Vec<Option<String>>,
}

/// `value` as a content-lake error; `None` for any other shape (Boom's
/// `"error": "Bad Request"`). The one reader of that shape, for canned and
/// live answers.
pub(in crate::suites::client_unit) fn typed_error(value: &Value) -> Option<TypedError> {
    let error = value.get("error")?;
    let kind = error.get("type")?.as_str()?.to_owned();
    // A body without `items` has none: that is its shape, not a failure.
    let items = match error.get("items").and_then(Value::as_array) {
        Some(items) => items
            .iter()
            .map(|item| {
                item.pointer("/error/type")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect(),
        None => Vec::new(),
    };
    Some(TypedError { kind, items })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(json: &str) -> Canned {
        let answer: Answer = serde_json::from_str(json).unwrap();
        Canned::from_answer(Some(&answer))
    }

    #[test]
    fn a_canned_error_body_is_empty_typed_or_other() {
        let status = |body| Canned::Status { status: 400, body };
        assert_eq!(
            answer(r#"{"status":400,"error":null,"streamed":false,"body":""}"#),
            status(CannedBody::Empty)
        );
        assert_eq!(
            answer(r#"{"status":400,"error":null,"streamed":false,"body":null}"#),
            status(CannedBody::Empty)
        );
        assert_eq!(
            answer(
                r#"{"status":400,"error":null,"streamed":false,"body":"{\"error\":{\"type\":\"queryParseError\"}}"}"#
            ),
            status(CannedBody::Typed("queryParseError".into()))
        );
        assert_eq!(
            answer(
                r#"{"status":400,"error":null,"streamed":false,"body":"{\"statusCode\":400,\"error\":\"Bad Request\"}"}"#
            ),
            status(CannedBody::Boom)
        );
        for message in [
            r#""{\"error\":\"Asset not found\"}""#,
            r#""{\"error\":{\"message\":\"Media Library not found\"},\"statusCode\":404}""#,
            r#""{\"error\":\"NOT_FOUND\",\"message\":\"Callback not found\"}""#,
        ] {
            let json =
                format!(r#"{{"status":400,"error":null,"streamed":false,"body":{message}}}"#);
            assert_eq!(answer(&json), status(CannedBody::Message), "{message}");
        }
        for unshaped in [
            r#""Bad Request""#,
            r#""{\"error\":{\"hmm\":1}}""#,
            r#""{\"error\":\"\"}""#,
        ] {
            let json =
                format!(r#"{{"status":400,"error":null,"streamed":false,"body":{unshaped}}}"#);
            assert_eq!(answer(&json), status(CannedBody::Unshaped), "{unshaped}");
        }
        assert_eq!(
            answer(r#"{"status":null,"error":"boom","streamed":false,"body":null}"#),
            Canned::TransportError
        );
        assert_eq!(
            answer(r#"{"status":500,"error":null,"streamed":true,"body":null}"#),
            Canned::Status {
                status: 500,
                body: CannedBody::Unshaped
            }
        );
        assert_eq!(Canned::from_answer(None), Canned::Unknown);
    }
}

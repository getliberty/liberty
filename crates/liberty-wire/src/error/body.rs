//! The two error body shapes Sanity clients parse.
//!
//! Every field is typed, so a body can never carry a key twice.

use serde::{Deserialize, Serialize};

use super::codes::SanityErrorCode;

/// Envelope A, the Content Lake shape: `{"error": {"type", "description", …}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LakeErrorBody {
    /// The error.
    pub error: LakeError,
}

/// The `error` object of [`LakeErrorBody`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LakeError {
    /// camelCase error type, e.g. `queryParseError`; absent on generic errors.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Human-readable text; left out when empty (the hosted
    /// `httpNotFound` of an endpoint a version does not serve has none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// `queryParseError`: the query as received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// `queryParseError`: start offset of the offending text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<usize>,
    /// `queryParseError`: end offset of the offending text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<usize>,
    /// `mutationError`: one entry per failed item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<LakeErrorItem>>,
    /// The document or transaction the error names
    /// (`documentNotFoundError`, `documentAlreadyExistsError`,
    /// `transactionAlreadyExistsError`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// `documentRevisionIDDoesNotMatchError`: the document's revision.
    #[serde(rename = "currentRevisionID", skip_serializing_if = "Option::is_none")]
    pub current_revision_id: Option<String>,
    /// `documentRevisionIDDoesNotMatchError`: the revision the request named.
    #[serde(rename = "expectedRevisionID", skip_serializing_if = "Option::is_none")]
    pub expected_revision_id: Option<String>,
    /// `validationError` of a release action: the value it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<ErrorValue>,
    /// `releaseLimitExceededError`: the limit hit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// `insufficientPermissionsError` of a refused purge: the permission
    /// that was missing (oracle `version-discard`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    /// `httpUnknownQueryStringParameters`: the unknown parameter names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// `httpInvalidRequestBody`: whether the body was cut at the size limit.
    #[serde(rename = "bodyTruncated", skip_serializing_if = "Option::is_none")]
    pub body_truncated: Option<bool>,
}

/// The `value` of a `validationError`, as the hosted API spells it:
/// `{"Kind": {"string_value": "<value>"}}` (oracle `release-lifecycle`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorValue {
    /// The value.
    #[serde(rename = "Kind")]
    pub kind: ErrorValueKind,
}

/// The kinds of [`ErrorValue`] the hosted API was seen to send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorValueKind {
    /// A string, such as a release id.
    StringValue(String),
}

/// One item of a `mutationError`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LakeErrorItem {
    /// What went wrong with this item.
    pub error: LakeError,
    /// The index of the failed mutation or action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
}

/// Envelope B, the gateway (Boom) shape:
/// `{"statusCode", "error"?, "message", "errorCode"?}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoomErrorBody {
    /// The HTTP status.
    pub status_code: u16,
    /// The status reason phrase, e.g. `Not Found` (absent on some 400s,
    /// e.g. a malformed `Authorization` header on listen).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Human-readable text.
    pub message: String,
    /// A code Studio acts on, such as `SIO-401-ANF`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<SanityErrorCode>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn query_parse_error_matches_the_documented_shape() {
        let wire = json!({"error": {"type": "queryParseError", "description": "unexpected token",
            "query": "*[", "start": 1, "end": 2}});
        let body: LakeErrorBody = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(body.error.kind.as_deref(), Some("queryParseError"));
        assert_eq!(body.error.start, Some(1));
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);
    }

    #[test]
    fn mutation_error_carries_items() {
        let wire = json!({"error": {"type": "mutationError", "description": "Mutation failed",
            "items": [{"error": {"description": "Document not found"}}]}});
        let body: LakeErrorBody = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(body.error.items.as_ref().map(Vec::len), Some(1));
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);
    }

    /// The hosted bodies of oracle `mutate-revision-checks` and
    /// `release-lifecycle` round-trip.
    #[test]
    fn typed_write_errors_carry_their_fields() {
        let wire = json!({"error": {"type": "mutationError",
            "description": "Mutation failed: Document \"a\" has unexpected revision ID (\"r1\"), expected \"r0\"",
            "items": [{"error": {"type": "documentRevisionIDDoesNotMatchError",
                "description": "Document \"a\" has unexpected revision ID (\"r1\"), expected \"r0\"",
                "currentRevisionID": "r1", "expectedRevisionID": "r0"}, "index": 0}]}});
        let body: LakeErrorBody = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);
        let release = json!({"error": {"type": "validationError",
            "description": "Release \"r\" was not found",
            "value": {"Kind": {"string_value": "r"}}}});
        let body: LakeErrorBody = serde_json::from_value(release.clone()).unwrap();
        assert_eq!(
            body.error.value,
            Some(ErrorValue {
                kind: ErrorValueKind::StringValue("r".into())
            })
        );
        assert_eq!(serde_json::to_value(&body).unwrap(), release);
    }

    #[test]
    fn generic_lake_error_has_no_type() {
        let wire = json!({"error": {"description": "Something went wrong"}});
        let body: LakeErrorBody = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(body.error.kind, None);
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);
    }

    #[test]
    fn boom_error_matches_the_documented_shapes() {
        let wire = json!({"statusCode": 401, "error": "Unauthorized",
            "message": "Session not found", "errorCode": "SIO-401-ANF"});
        let body: BoomErrorBody = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(body.error_code, Some(SanityErrorCode::SessionNotFound));
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);

        let without_error = json!({"statusCode": 400,
            "message": "Invalid authorization header - please double-check token"});
        let body: BoomErrorBody = serde_json::from_value(without_error.clone()).unwrap();
        assert_eq!(body.error, None);
        assert_eq!(serde_json::to_value(&body).unwrap(), without_error);
    }
}

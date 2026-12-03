//! Response DTOs for Comments v2 write endpoints.
//!
//! Mirrors `@sanity/client` `CommentMutationResponse` and
//! `CommentDocumentMutationResponse` (`{ transactionId, results: [{ id, operation, document? }] }`).

use serde::Serialize;
use serde_json::value::RawValue;

use crate::Operation;

/// One affected comment document in a Comments v2 write response.
#[derive(Debug, Clone, Serialize)]
pub struct CommentMutationResult {
    /// Comment document `_id`.
    pub id: String,
    /// `"create"`, `"update"`, or `"delete"`.
    pub operation: Operation,
    /// Full resulting comment document (present on create/update/reactions, omitted on delete).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<Box<RawValue>>,
}

/// Write response envelope returned by `POST`, `PATCH`, `DELETE`, and reaction endpoints.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentMutationResponse {
    /// Transaction id of the atomic write.
    pub transaction_id: String,
    /// Per-document results in transaction order.
    pub results: Vec<CommentMutationResult>,
}

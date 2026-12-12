//! The 200 answer of a commit: `{transactionId, results}`, written once into one buffer in `JSON.stringify` form (no
//! `axum::Json`, no re-parse). `results[].id` and `results[].document` are
//! left out unless `returnIds` and `returnDocuments` ask for them.

use axum::body::Body;
use axum::response::{IntoResponse, Response};
use http::header::CONTENT_TYPE;
use liberty_mutate::Operation;
use liberty_store::{CommitReceipt, ReadAccess};
use liberty_value::{JsFormatter, Value};
use liberty_wire::{
    MutateParams, MutateResponse, MutationResult, Operation as WireOperation, Visibility,
};
use serde::Serialize as _;

use crate::error::ApiError;

/// When a commit is answered.
enum AckPoint {
    /// Once `Store::commit` returns: the documents are queryable, the log
    /// is sequenced after.
    Committed,
}

/// The answer point of each `visibility` (decision
/// `2026-12-05-mutate-endpoint-params-and-visibility`): exhaustive, so a
/// new visibility must choose one.
fn ack_point(visibility: Visibility) -> AckPoint {
    match visibility {
        Visibility::Sync | Visibility::Async | Visibility::Deferred => AckPoint::Committed,
    }
}

/// The response to `receipt`, shaped by `params`.
///
/// When `returnDocuments=true`, every returned document body is additionally
/// checked against `read_access` (defense in depth so write-only callers or
/// no-op `createIfNotExists` results can never leak unreadable bodies).
pub(super) fn committed(
    receipt: &CommitReceipt,
    params: &MutateParams,
    read_access: &ReadAccess,
) -> Result<Response, ApiError> {
    let AckPoint::Committed = ack_point(params.visibility);
    let mut results: Vec<MutationResult<&Value>> = Vec::new();
    for result in receipt.results() {
        // A delete that found nothing is not reported (oracle
        // `mutate-revision-checks`: `{"results": []}`); its document is the
        // one stored before the transaction, so none means it was missing.
        if result.operation == Operation::Delete && result.document.is_none() {
            continue;
        }
        let document = match result.document {
            Some(doc) if params.return_documents => {
                let id_text = result.id.to_string();
                read_access
                    .allows_stored_value(&id_text, doc)?
                    .then_some(doc)
            }
            _ => None,
        };
        results.push(MutationResult {
            id: params.return_ids.then(|| result.id.clone()),
            operation: operation(result.operation),
            document,
        });
    }
    let response = MutateResponse {
        transaction_id: receipt.txn().clone(),
        results,
    };
    let mut body = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut body, JsFormatter);
    response
        .serialize(&mut serializer)
        .map_err(|error| ApiError::internal(format!("writing a mutate response: {error}")))?;
    Ok(([(CONTENT_TYPE, "application/json")], Body::from(body)).into_response())
}

/// The wire spelling of what happened to a document.
fn operation(operation: Operation) -> WireOperation {
    match operation {
        Operation::Create => WireOperation::Create,
        // OQ-1 (oracle `mutate-results-and-options`): a `createIfNotExists`
        // that kept its document (`None`) reports "update".
        Operation::Update | Operation::None => WireOperation::Update,
        Operation::Delete => WireOperation::Delete,
    }
}

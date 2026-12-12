//! A mutate request's body and URL parameters as one [`CommitRequest`]
//! (W6a brief §1.3, §2 steps 7–8).
//!
//! The body is the wire's [`MutateRequest`] with its mutations as
//! `liberty_value` values (key order and number text as sent, one parse
//! through `liberty_value`'s serde impl), parsed on a blocking thread when
//! it is larger than `WriteLimits::inline_plan_bytes`. The mutations are
//! moved, not copied, into the store's [`MutationBatch::decode`]; their
//! limits (`_type`, ids, `transactionId`) are the store's to check.

use axum::body::Bytes;
use liberty_core::{ApiVersion, EvaluationMemory, WriteLimits};
use liberty_mutate::{ArrayKeys, MutationDecodeError};
use liberty_store::new_transaction_id;
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, MutationBatch, ReadAccess, WriteGrants,
};
use liberty_value::{Array, Value};
use liberty_wire::{MutateParams, MutateRequest};

use crate::error::{ApiError, BadRequestKind, WriteFailure};
use crate::extract::{RawQuery, from_parts_extractor};
use crate::routes::data::commit::parse_body;

/// The URL parameters of a mutate request, as a parts extractor (the
/// `P` of [`Admitted`](crate::routes::data::commit::Admitted)).
pub(super) struct MutateQuery(pub(super) MutateParams);

from_parts_extractor!(MutateQuery, |parts| {
    let RawQuery(pairs) = RawQuery::from_parts(parts);
    Ok(Self(MutateParams::parse(&pairs)?))
});

/// The commit `body` and `params` ask `author` to run at API `version`;
/// its selections may use `selection_memory` (the request's query memory).
pub(super) async fn commit_request(
    body: Bytes,
    params: &MutateParams,
    author: Author,
    version: ApiVersion,
    limits: &WriteLimits,
    selection_memory: EvaluationMemory,
) -> Result<CommitRequest, ApiError> {
    let body: MutateRequest<Value> = parse_body(body, limits).await?;
    let dry_run = body.is_dry_run(params);
    let txn = match (body.transaction_id, &params.transaction_id) {
        (Some(body), Some(url)) if body != *url => {
            return Err(bad_request(
                "transactionId differs between the body and the URL",
            ));
        }
        (Some(txn), _) => txn,
        (None, Some(url)) => url.clone(),
        (None, None) => new_transaction_id(),
    };
    Ok(CommitRequest {
        txn,
        author,
        body: CommitBody::Mutations(batch(Array::from(body.mutations))?),
        mode: if dry_run {
            CommitMode::DryRun
        } else {
            CommitMode::Commit
        },
        array_keys: if params.auto_generate_array_keys {
            ArrayKeys::Generate
        } else {
            ArrayKeys::AsSent
        },
        api_version: version,
        selection_memory,
        // Fail-closed until the handler attaches the dataset's resolved grants.
        write_grants: WriteGrants::deny_all(),
        selection_access: ReadAccess::Nothing,
    })
}

/// A mutation of `{"mutations": [...], "transactionId"?, "dryRun"?}`
/// (other body keys are ignored) that does not decode is 400
/// `mutationError` with its index.
fn batch(items: Array) -> Result<MutationBatch, ApiError> {
    MutationBatch::decode(items).map_err(|MutationDecodeError { index, kind }| ApiError::Mutation {
        failure: WriteFailure::invalid(kind.to_string()),
        index: Some(index),
    })
}

fn bad_request(description: &str) -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::HttpBadRequest,
        description: description.to_owned(),
    }
}

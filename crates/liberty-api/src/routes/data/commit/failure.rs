//! How a refused commit becomes an [`ApiError`] (W6a brief §1.5), for
//! `/data/mutate` and `/data/actions` alike, in the hosted shapes (oracle
//! fixtures `patch-missing-document`, `mutate-revision-checks`,
//! `document-actions`, `version-*`, `release-lifecycle`):
//!
//! - a mutation that cannot be applied, also one an action wrote, is a
//!   `mutationError` whose item is the typed [`WriteFailure`];
//! - an action refused before it wrote sends the typed error alone;
//! - an invalid action is 400 `httpBadRequest` "action index N: …".
//!
//! A selection query that does not compile maps as the query endpoint maps
//! it; a store failure maps as everywhere else.

use std::time::Duration;

use http::Method;
use liberty_core::{DocumentId, Permission, ReleaseState, TransactionId};
use liberty_mutate::{
    ActionErrorKind, MutationError, MutationErrorKind, ReleaseActionKind, ReleaseError,
    RevisionMismatch, VariantError,
};
use liberty_store::{CommitError, InvalidWrite};
use liberty_wire::error::codes::{ConflictCode, ErrorCode};

use super::wrong_id::wrong_id_text;
use crate::error::{ApiError, BadRequestKind, WriteFailure};
use crate::routes::data::engine::query_error;

const TRANSACTION_EXISTS: ConflictCode = ConflictCode::new(ErrorCode::TransactionAlreadyExists);
const TRANSACTION_CONFLICT: ConflictCode = ConflictCode::new(ErrorCode::TransactionConflict);

/// Which write endpoint answers: a request refused as a whole is a
/// `mutationError` on `/data/mutate` and an `httpBadRequest` on
/// `/data/actions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::routes) enum WriteEndpoint {
    Mutate,
    Actions,
}

/// The answer `endpoint` gives to transaction `txn` (when the caller named
/// one) that `error` refused; `timeout` is the request's (a selection that
/// runs out of time).
pub(in crate::routes) fn commit_error(
    error: CommitError,
    endpoint: WriteEndpoint,
    txn: Option<&TransactionId>,
    timeout: Duration,
) -> ApiError {
    match error {
        // Studio reads it as success.
        CommitError::TransactionExists => ApiError::MutationConflict {
            code: TRANSACTION_EXISTS,
            description: match txn {
                Some(txn) => format!("A transaction with the ID \"{txn}\" already exists"),
                // Unverified: a server-chosen id cannot be reused by a
                // client, so no oracle case records this text.
                None => "A transaction with this ID already exists".to_owned(),
            },
            id: txn.map(ToString::to_string),
        },
        CommitError::Conflict => ApiError::MutationConflict {
            code: TRANSACTION_CONFLICT,
            description: "The transaction conflicted with another, retry it".to_owned(),
            id: None,
        },
        CommitError::SequencingHalted => ApiError::unavailable(
            "sequencing_halted",
            "Writes to this dataset are paused: its transaction log needs an operator",
        ),
        CommitError::OutcomeUnknown => ApiError::unavailable(
            "outcome_unknown",
            "The outcome of the transaction is unknown; retry it with the same transactionId",
        ),
        CommitError::Mutation(error) => {
            let MutationError { index, id, kind } = *error;
            ApiError::Mutation {
                failure: write_failure(id.as_ref(), &kind),
                index: Some(index),
            }
        }
        CommitError::Action { index, kind } => action_error(index, *kind),
        CommitError::Release { index, kind } => release_error(index, &kind),
        CommitError::Variant { index, kind } => variant_error(index, &kind),
        // `queryParseError` has no index field (W6a brief §1.5): the
        // query's offsets say where it failed.
        CommitError::Selection { query, error, .. } => query_error(*error, &query, timeout),
        CommitError::Invalid(invalid) => invalid_write(&invalid, endpoint),
        CommitError::PermissionDenied {
            permission,
            index,
            reason,
            ..
        } => permission_denied(endpoint, permission, index, reason),
        CommitError::NotImplemented(feature) => ApiError::NotImplemented {
            method: Method::POST,
            path: feature.to_owned(),
        },
        CommitError::Store(error) => error.into(),
    }
}

/// A write refused for a missing permission. A purge of `/data/actions`
/// names the permission and its action (oracle `version-discard`); any
/// other refusal is the bare `mutationError`.
fn permission_denied(
    endpoint: WriteEndpoint,
    permission: Option<Permission>,
    index: Option<usize>,
    reason: String,
) -> ApiError {
    match (endpoint, permission, index) {
        (WriteEndpoint::Actions, Some(permission), Some(index)) => {
            ApiError::ActionPermissionDenied {
                permission,
                index,
                reason,
            }
        }
        _ => ApiError::PermissionDenied(reason),
    }
}

/// The typed failure of one mutation on document `id`.
fn write_failure(id: Option<&DocumentId>, kind: &MutationErrorKind) -> WriteFailure {
    let Some(id) = id else {
        // A mutation that failed before it named a document (a generated
        // id that does not parse): nothing to type it by.
        return WriteFailure::invalid(kind.to_string());
    };
    match kind {
        MutationErrorKind::NotFound => WriteFailure::not_found(id),
        MutationErrorKind::AlreadyExists => WriteFailure::already_exists(id),
        MutationErrorKind::RevisionMismatch(mismatch) => revision_mismatch(id, mismatch),
        MutationErrorKind::Patch(_) | MutationErrorKind::InvalidDocument(_) => {
            WriteFailure::invalid(format!("Document \"{id}\": {kind}"))
        }
    }
}

fn revision_mismatch(id: impl std::fmt::Display, mismatch: &RevisionMismatch) -> WriteFailure {
    WriteFailure::revision_mismatch(
        id,
        mismatch.current.as_ref().map(ToString::to_string),
        mismatch.expected.to_string(),
    )
}

/// Action `index` refused for `kind`.
fn action_error(index: usize, kind: ActionErrorKind) -> ApiError {
    match kind {
        ActionErrorKind::NotFound { id } => ApiError::ActionRefused(WriteFailure::not_found(id)),
        ActionErrorKind::ReplaceTargetMissing { id } => {
            ApiError::ActionRefused(WriteFailure::replace_target_missing(&id, id.published()))
        }
        // The hosted API meets it when it writes (oracle
        // `version-create-existing`): the mutation's error.
        ActionErrorKind::AlreadyExists { id } => ApiError::Mutation {
            failure: WriteFailure::already_exists(id),
            index: Some(index),
        },
        ActionErrorKind::RevisionMismatch { id, mismatch } => {
            ApiError::ActionRefused(revision_mismatch(id, &mismatch))
        }
        ActionErrorKind::UnlistedDraft { .. } => {
            ApiError::ActionRefused(WriteFailure::unlisted_draft(kind.to_string()))
        }
        ActionErrorKind::WrongId {
            field,
            ref id,
            ref expected,
        } => {
            let text = wrong_id_text(field, id, expected).unwrap_or_else(|| kind.to_string());
            invalid_action(index, &text)
        }
        ActionErrorKind::ReleaseVersionsUnsupported { .. }
        | ActionErrorKind::SystemNotAnObject { .. }
        | ActionErrorKind::InvalidDocument(_)
        | ActionErrorKind::Patch(_) => invalid_action(index, &kind),
        ActionErrorKind::Mutation(error) => ApiError::Mutation {
            failure: write_failure(error.id.as_ref(), &error.kind),
            index: Some(index),
        },
        // A broken stored document is not the client's fault.
        ActionErrorKind::CorruptStored { .. } => {
            ApiError::internal(format!("action {index}: {kind}"))
        }
    }
}

/// Action `index` is invalid: 400 `httpBadRequest` naming it (oracle
/// `document-actions`).
pub(in crate::routes) fn invalid_action(index: usize, why: &dyn std::fmt::Display) -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::HttpBadRequest,
        description: format!("action index {index}: {why}"),
    }
}

/// Release action `index` refused for `kind` (oracle `release-lifecycle`).
fn release_error(index: usize, kind: &ReleaseError) -> ApiError {
    let validation = |release: &dyn std::fmt::Display, description: String| {
        ApiError::ActionRefused(WriteFailure::release_refused(release, description))
    };
    match kind {
        ReleaseError::LimitExceeded { limit } => ApiError::ReleaseLimitExceeded {
            description: kind.to_string(),
            limit: *limit,
        },
        ReleaseError::NotFound { release } => {
            ApiError::ActionRefused(WriteFailure::release_not_found(release))
        }
        ReleaseError::AlreadyExists { release } => {
            ApiError::ActionRefused(WriteFailure::release_exists(release))
        }
        ReleaseError::RevisionMismatch { id, mismatch } => {
            ApiError::ActionRefused(revision_mismatch(id, mismatch))
        }
        ReleaseError::InvalidTransition {
            release,
            from,
            action,
        } => validation(
            release,
            format!(
                "Release \"{release}\": is not permitted to transition from state \"{from}\" to \"{}\"",
                transition_target(*action, *from)
            ),
        ),
        ReleaseError::InvalidMetadataPath { .. }
        | ReleaseError::InvalidId(_)
        | ReleaseError::InvalidDocument(_)
        | ReleaseError::InvalidData { .. } => invalid_action(index, kind),
    }
}

/// The state `action` moves a release in state `from` towards, as the
/// hosted transition error names it (oracle `release-lifecycle`: a publish
/// goes through `scheduling`, a delete to `deleted`); an action that keeps
/// the state names `from`.
fn transition_target(action: ReleaseActionKind, from: ReleaseState) -> &'static str {
    match action {
        ReleaseActionKind::Schedule | ReleaseActionKind::Publish => {
            ReleaseState::Scheduling.as_str()
        }
        ReleaseActionKind::Unschedule => ReleaseState::Unscheduling.as_str(),
        ReleaseActionKind::Archive => ReleaseState::Archiving.as_str(),
        ReleaseActionKind::Unarchive => ReleaseState::Unarchiving.as_str(),
        ReleaseActionKind::Delete => "deleted",
        ReleaseActionKind::Create | ReleaseActionKind::Edit | ReleaseActionKind::Import => {
            from.as_str()
        }
    }
}

/// Content variant action `index` refused for `kind`: missing documents and revision guards as the document actions
/// answer them; the variant texts stay open (OQ-33).
fn variant_error(index: usize, kind: &VariantError) -> ApiError {
    match kind {
        VariantError::NotFound { id } => ApiError::ActionRefused(WriteFailure::not_found(id)),
        VariantError::AlreadyExists { id } => ApiError::Mutation {
            failure: WriteFailure::already_exists(id),
            index: Some(index),
        },
        VariantError::RevisionMismatch { id, mismatch } => {
            ApiError::ActionRefused(revision_mismatch(id, mismatch))
        }
        VariantError::InvalidConditionKey { .. }
        | VariantError::EmptyConditionValue { .. }
        | VariantError::InvalidPatchPath { .. }
        | VariantError::InvalidDefinitionField { .. }
        | VariantError::InvalidBundle { .. }
        | VariantError::InvalidPublishedId { .. }
        | VariantError::InvalidId(_)
        | VariantError::InvalidDocumentId(_)
        | VariantError::InvalidDocument(_)
        | VariantError::Patch(_) => invalid_action(index, kind),
    }
}

/// A write the store refuses for the request as a whole: no item names
/// one mutation or action.
fn invalid_write(invalid: &InvalidWrite, endpoint: WriteEndpoint) -> ApiError {
    let description = invalid.to_string();
    match endpoint {
        WriteEndpoint::Mutate => ApiError::Mutation {
            failure: WriteFailure::invalid(description),
            index: None,
        },
        WriteEndpoint::Actions => ApiError::BadRequest {
            kind: BadRequestKind::HttpBadRequest,
            description,
        },
    }
}

//! Conversions between Comments v2 wire DTOs, `liberty-mutate` domain inputs,
//! commit receipts, and Boom [`ApiError`] responses.

use liberty_mutate::{
    AnchorPoint, AnchorUpdate, CommentCreateInput, CommentError, CommentStatus,
    CommentTargetCreateInput, CommentUpdateInput, MutationErrorKind, PortableTextAnchor,
};
use liberty_store::{CommitError, CommitOutcome, ThreadCommitError};
use liberty_value::{Object, Value};
use liberty_wire::Operation;
use liberty_wire::collaboration::{
    CommentAnchorInput, CommentCreateRequest, CommentMutationResponse, CommentMutationResult,
    CommentRangeInput, CommentTargetInput, CommentUpdateRequest, NullableField, PortableTextPoint,
};
use serde_json::value::RawValue;

use crate::error::ApiError;
use crate::routes::data::commit::{WriteEndpoint, commit_error};
use crate::state::AppState;

/// Converts `POST /collaboration/comments` wire DTO to domain input.
pub(super) fn convert_create(req: CommentCreateRequest) -> Result<CommentCreateInput, ApiError> {
    let id = req
        .id
        .map(|raw| raw.parse())
        .transpose()
        .map_err(comment_error)?;
    let message = convert_json_vec(&req.message)?;
    let context = req.context.as_ref().map(convert_json_map).transpose()?;
    let target = req.target.map(convert_target).transpose()?;
    Ok(CommentCreateInput {
        id,
        message,
        context,
        target,
        thread_id: req.thread_id,
        parent_comment_id: req.parent_comment_id,
    })
}

/// Converts `PATCH /collaboration/comments/{id}` wire DTO to domain input,
/// normalizing deprecated `range` + `fieldValue` and rejecting `range: null`
/// combined with `fieldValue`.
pub(super) fn convert_update(req: CommentUpdateRequest) -> Result<CommentUpdateInput, ApiError> {
    let message = req.message.as_deref().map(convert_json_vec).transpose()?;
    let status = req
        .status
        .map(|raw| raw.parse::<CommentStatus>())
        .transpose()
        .map_err(comment_error)?;
    let anchor = resolve_update_anchor(req.anchor, req.range, req.field_value)?;
    Ok(CommentUpdateInput {
        message,
        status,
        anchor,
    })
}

fn convert_target(input: CommentTargetInput) -> Result<CommentTargetCreateInput, ApiError> {
    let anchor = match (input.anchor, input.range, input.field_value) {
        (Some(anchor), _, _) => Some(convert_anchor(anchor)?),
        (None, NullableField::Absent | NullableField::Null, Some(_)) => {
            return Err(comment_error(CommentError::RangeRequiredForFieldValue));
        }
        (None, NullableField::Value(range), field_value) => {
            Some(convert_range(range, field_value.as_deref())?)
        }
        (None, NullableField::Absent | NullableField::Null, None) => None,
    };
    Ok(CommentTargetCreateInput {
        document_id: input.document_id,
        document_type: input.document_type,
        document_revision_id: input.document_revision_id,
        path: input.path,
        anchor,
    })
}

fn resolve_update_anchor(
    anchor: NullableField<CommentAnchorInput>,
    range: NullableField<CommentRangeInput>,
    field_value: Option<Vec<serde_json::Value>>,
) -> Result<AnchorUpdate, ApiError> {
    match anchor {
        NullableField::Value(a) => return Ok(AnchorUpdate::Set(convert_anchor(a)?)),
        NullableField::Null => return Ok(AnchorUpdate::Clear),
        NullableField::Absent => {}
    }
    match (range, field_value) {
        (NullableField::Null | NullableField::Absent, Some(_)) => {
            Err(comment_error(CommentError::RangeRequiredForFieldValue))
        }
        (NullableField::Null, None) => Ok(AnchorUpdate::Clear),
        (NullableField::Value(r), fv) => Ok(AnchorUpdate::Set(convert_range(r, fv.as_deref())?)),
        (NullableField::Absent, None) => Ok(AnchorUpdate::Keep),
    }
}

fn convert_anchor(input: CommentAnchorInput) -> Result<PortableTextAnchor, ApiError> {
    match input {
        CommentAnchorInput::PortableText {
            start,
            end,
            field_value,
        } => Ok(PortableTextAnchor {
            start: convert_point(start)?,
            end: convert_point(end)?,
            field_value: field_value.as_deref().map(convert_json_vec).transpose()?,
        }),
    }
}

fn convert_range(
    range: CommentRangeInput,
    field_value: Option<&[serde_json::Value]>,
) -> Result<PortableTextAnchor, ApiError> {
    Ok(PortableTextAnchor {
        start: convert_point(range.start)?,
        end: convert_point(range.end)?,
        field_value: field_value.map(convert_json_vec).transpose()?,
    })
}

fn convert_point(point: PortableTextPoint) -> Result<AnchorPoint, ApiError> {
    let offset = usize::try_from(point.offset).map_err(|err| {
        ApiError::CollaborationBadRequest(format!(
            "anchor offset must be non-negative, got {}: {err}",
            point.offset
        ))
    })?;
    Ok(AnchorPoint {
        key: point.key,
        offset,
    })
}

fn convert_json_vec(items: &[serde_json::Value]) -> Result<Vec<Value>, ApiError> {
    items.iter().map(convert_json_value).collect()
}

fn convert_json_map(map: &serde_json::Map<String, serde_json::Value>) -> Result<Object, ApiError> {
    let mut out = Object::new();
    for (k, v) in map {
        out.insert(k.clone(), convert_json_value(v)?);
    }
    Ok(out)
}

fn convert_json_value(val: &serde_json::Value) -> Result<Value, ApiError> {
    let text = serde_json::to_string(val)
        .map_err(|err| ApiError::internal(format!("serializing comment JSON: {err}")))?;
    Value::from_slice(text.as_bytes())
        .map_err(|err| ApiError::CollaborationBadRequest(format!("invalid JSON value: {err}")))
}

/// Maps a [`CommentError`] to Sanity's Boom error envelope (400 or 404).
pub(super) fn comment_error(err: CommentError) -> ApiError {
    match err {
        CommentError::ParentNotFound(id) => ApiError::CommentNotFound(id),
        CommentError::MalformedStoredComment { id, reason } => {
            ApiError::internal(format!("malformed stored comment {id:?}: {reason}"))
        }
        other => ApiError::CollaborationBadRequest(other.to_string()),
    }
}

/// Formats a [`CommitOutcome`] as a Comments v2 [`CommentMutationResponse`].
pub(super) fn receipt_to_response(
    outcome: &CommitOutcome,
    include_documents: bool,
) -> Result<CommentMutationResponse, ApiError> {
    let receipt = outcome.receipt();
    let mut results = Vec::with_capacity(receipt.results().len());
    for item in receipt.results() {
        let operation = match item.operation {
            liberty_mutate::Operation::Create => Operation::Create,
            liberty_mutate::Operation::Update => Operation::Update,
            liberty_mutate::Operation::Delete => Operation::Delete,
            liberty_mutate::Operation::None => Operation::None,
        };
        let document = if include_documents {
            item.document
                .map(|doc| {
                    RawValue::from_string(doc.to_json_string())
                        .map_err(|err| ApiError::internal(format!("comment response JSON: {err}")))
                })
                .transpose()?
        } else {
            None
        };
        results.push(CommentMutationResult {
            id: item.id.to_string(),
            operation,
            document,
        });
    }
    Ok(CommentMutationResponse {
        transaction_id: receipt.txn().as_str().to_owned(),
        results,
    })
}

/// Maps a [`ThreadCommitError`] to a Boom [`ApiError`].
pub(super) fn map_thread_err(state: &AppState, err: ThreadCommitError<ApiError>) -> ApiError {
    match err {
        ThreadCommitError::Aborted(api_err) => api_err,
        ThreadCommitError::Commit(commit_err) => map_commit_err(state, commit_err),
    }
}

/// Maps collaboration write conflicts to consistent Boom 409 responses.
pub(super) fn map_commit_err(state: &AppState, err: CommitError) -> ApiError {
    match err {
        CommitError::TransactionExists => {
            ApiError::CollaborationConflict("Transaction ID already exists".to_owned())
        }
        CommitError::Conflict => ApiError::CollaborationConflict(
            "Comment write conflicted with a concurrent update; retry".to_owned(),
        ),
        CommitError::Mutation(m) if matches!(m.kind, MutationErrorKind::AlreadyExists) => {
            let msg = match m.id {
                Some(id) => format!("Comment {id} already exists"),
                None => "Comment already exists".to_owned(),
            };
            ApiError::CollaborationConflict(msg)
        }
        CommitError::Mutation(m) if matches!(m.kind, MutationErrorKind::RevisionMismatch(_)) => {
            ApiError::CollaborationConflict("Comment was modified concurrently; retry".to_owned())
        }
        // `TransactionExists` is answered above: no transaction id to name.
        other => commit_error(
            other,
            WriteEndpoint::Mutate,
            None,
            state.limits.request_timeout,
        ),
    }
}

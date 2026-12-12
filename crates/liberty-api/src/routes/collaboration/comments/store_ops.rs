//! Store reads, thread-locked commit helpers, and Boom conflict mapping
//! shared by Comments v2 CRUD and reaction handlers.

use axum::Json;
use liberty_auth::Identity;
use liberty_core::{
    ApiVersion as CoreApiVersion, Clock as _, DocumentId, EvaluationMemory, TransactionId,
};
use liberty_mutate::{PortableTextAnchor, StoredComment};
use liberty_store::{
    Author, CollaborationStoreHandle, CommitBody, CommitMode, CommitOutcome, CommitRequest,
    FetchRequest, Fetched, MutationBatch, ReadAccess, RequestedId, StoredCommentRow, SystemClock,
    ThreadCommitOutcome, ThreadPlan, WriteGrants,
};
use liberty_value::{Array, Value};
use liberty_wire::collaboration::CommentMutationResponse;

use super::super::scope::CollaborationContext;
use super::convert::{comment_error, map_commit_err, map_thread_err, receipt_to_response};
use crate::error::ApiError;
use crate::state::AppState;
use crate::telemetry;

/// How a thread-locked comment mutation handles an absent target and response body.
pub(super) enum ThreadTargetPolicy {
    /// Target must exist (`404` when absent); response includes mutated documents.
    RequireExisting { operation: &'static str },
    /// Absent target is an idempotent `200` with empty `results` (`DELETE`).
    EmptyWhenMissing,
}

/// Target and lock options for [`commit_thread_comment`].
pub(super) struct ThreadCommitTarget<'a> {
    pub(super) handle: &'a CollaborationStoreHandle,
    pub(super) version: CoreApiVersion,
    pub(super) id: &'a str,
    pub(super) include_replies: bool,
    pub(super) policy: ThreadTargetPolicy,
}

/// Returns the organization's existing collaboration store when `id` is a valid
/// [`DocumentId`], or `None` when no comment with `id` can exist.
pub(super) fn existing_comment_store(
    ctx: &CollaborationContext,
    id: &str,
) -> Option<CollaborationStoreHandle> {
    if id.parse::<DocumentId>().is_err() {
        return None;
    }
    ctx.store_handle.clone()
}

/// Like [`existing_comment_store`], returning `404 CommentNotFound` when absent.
pub(super) fn require_comment_store(
    ctx: &CollaborationContext,
    id: &str,
) -> Result<CollaborationStoreHandle, ApiError> {
    existing_comment_store(ctx, id).ok_or_else(|| ApiError::CommentNotFound(id.to_owned()))
}

/// Runs a per-thread advisory-locked comment mutation: loads and tenant-checks
/// the target comment (and direct replies when `include_replies`), invokes
/// `plan`, commits under telemetry, and formats the response.
pub(super) async fn commit_thread_comment<F>(
    state: &AppState,
    ctx: &CollaborationContext,
    target: ThreadCommitTarget<'_>,
    plan: F,
) -> Result<Json<CommentMutationResponse>, ApiError>
where
    F: FnOnce(&ThreadWriteEnv, StoredComment, Vec<StoredComment>) -> Result<Array, ApiError>
        + Send
        + 'static,
{
    let env = ThreadWriteEnv::from_ctx(state, ctx, target.version);
    let missing_id = target.id.to_owned();
    let include_replies = target.include_replies;
    let noop_when_missing = matches!(target.policy, ThreadTargetPolicy::EmptyWhenMissing);
    let commit = state.store.commit_collaboration_thread(
        target.handle,
        ctx.scope(),
        target.id,
        include_replies,
        move |snap| {
            let comment = match decode_scoped_target(snap.target, &env.prefix) {
                Ok(Some(c)) => c,
                Ok(None) if noop_when_missing => return ThreadPlan::NoOp,
                Ok(None) => return ThreadPlan::Abort(ApiError::CommentNotFound(missing_id)),
                Err(err) => return ThreadPlan::Abort(err),
            };
            let replies = if include_replies {
                match decode_scoped_replies(snap.replies, &env.prefix) {
                    Ok(r) => r,
                    Err(err) => return ThreadPlan::Abort(err),
                }
            } else {
                Vec::new()
            };
            match plan(&env, comment, replies) {
                Ok(ops) => env.commit_plan(ops),
                Err(err) => ThreadPlan::Abort(err),
            }
        },
    );
    let result = telemetry::timed_commit(state.telemetry.recorder(), commit)
        .await
        .map_err(|err| map_thread_err(state, err))?;

    match (result, target.policy) {
        (ThreadCommitOutcome::Committed(outcome), ThreadTargetPolicy::EmptyWhenMissing) => {
            Ok(Json(receipt_to_response(&outcome, false)?))
        }
        (ThreadCommitOutcome::Committed(outcome), ThreadTargetPolicy::RequireExisting { .. }) => {
            Ok(Json(receipt_to_response(&outcome, true)?))
        }
        (ThreadCommitOutcome::NoOp, ThreadTargetPolicy::EmptyWhenMissing) => {
            Ok(Json(empty_delete_response(ctx)))
        }
        (ThreadCommitOutcome::NoOp, ThreadTargetPolicy::RequireExisting { operation }) => {
            Err(ApiError::internal(format!("{operation} returned NoOp")))
        }
    }
}

/// Pre-reads one comment outside a thread lock (used only to resolve the live
/// `sourceDocumentId` before acquiring a thread advisory lock).
pub(super) async fn load_comment_in_scope(
    state: &AppState,
    handle: &CollaborationStoreHandle,
    prefix: &str,
    id: &str,
) -> Result<Option<StoredComment>, ApiError> {
    if id.parse::<DocumentId>().is_err() {
        return Ok(None);
    }
    let Some(row) = state.store.collaboration().get_comment(handle, id).await? else {
        return Ok(None);
    };
    let parsed = parse_stored_row(row)?;
    Ok(parsed.belongs_to_resource(prefix).then_some(parsed))
}

/// Fetches the live target document from the content dataset when an inline
/// anchor omits `fieldValue`, enforcing the caller's dataset [`ReadAccess`].
pub(super) async fn load_source_doc(
    state: &AppState,
    ctx: &CollaborationContext,
    doc_id: &str,
    anchor: Option<&PortableTextAnchor>,
) -> Result<Option<Value>, ApiError> {
    let Some(anchor) = anchor else {
        return Ok(None);
    };
    if anchor.field_value.is_some() {
        return Ok(None);
    }
    let req = FetchRequest {
        ids: vec![RequestedId::parse(doc_id)],
        include_all_versions: false,
    };
    let access = ctx.dataset_read_access.clone();
    let fetched = state
        .store
        .fetch_in(ctx.scope(), &req, move |_| access)
        .await?;
    let Some(Fetched::Found { body, .. }) = fetched.into_iter().next() else {
        return Ok(None);
    };
    let val = Value::from_slice(body.as_json().as_bytes())
        .map_err(|err| ApiError::internal(format!("source document {doc_id:?}: {err}")))?;
    Ok(Some(val))
}

/// Owned request context moved into `Send + 'static` thread-locked planner closures.
pub(super) struct ThreadWriteEnv {
    pub(super) prefix: String,
    pub(super) identity: Identity,
    pub(super) user_id: String,
    txn: Option<TransactionId>,
    version: CoreApiVersion,
    memory: EvaluationMemory,
}

impl ThreadWriteEnv {
    fn from_ctx(state: &AppState, ctx: &CollaborationContext, version: CoreApiVersion) -> Self {
        Self {
            prefix: ctx.resource_prefix(),
            identity: ctx.identity.clone(),
            user_id: ctx.user_id.clone(),
            txn: ctx.transaction_id.clone(),
            version,
            memory: state.query_limits.memory,
        }
    }

    fn commit_plan(self, ops: Array) -> ThreadPlan<ApiError> {
        match build_commit_request(self.txn, self.user_id, self.version, self.memory, ops) {
            Ok(req) => ThreadPlan::Commit(req),
            Err(err) => ThreadPlan::Abort(err),
        }
    }
}

/// Commits top-level (parent-free) `ops` atomically into `handle`.
pub(super) async fn commit_ops(
    state: &AppState,
    ctx: &CollaborationContext,
    handle: &CollaborationStoreHandle,
    version: CoreApiVersion,
    ops: Array,
) -> Result<CommitOutcome, ApiError> {
    let req = build_commit_request(
        ctx.transaction_id.clone(),
        ctx.user_id.clone(),
        version,
        state.query_limits.memory,
        ops,
    )?;
    let commit = state.store.commit_collaboration(handle, ctx.scope(), req);
    telemetry::timed_commit(state.telemetry.recorder(), commit)
        .await
        .map_err(|err| map_commit_err(state, err))
}

/// Response for `DELETE` on an absent (or out-of-scope) comment: 200 with
/// empty `results` matching Sanity's spec.
pub(super) fn empty_delete_response(ctx: &CollaborationContext) -> CommentMutationResponse {
    let txn = ctx
        .transaction_id
        .clone()
        .unwrap_or_else(liberty_store::new_transaction_id);
    CommentMutationResponse {
        transaction_id: txn.as_str().to_owned(),
        results: Vec::new(),
    }
}

/// The current instant as a comment's `lastEditedAt` and a reaction's
/// `addedAt` are spelled ([`liberty_core::Timestamp::millis_text`]).
pub(super) fn comment_now() -> Result<String, ApiError> {
    Ok(SystemClock.timestamp()?.millis_text())
}

fn build_commit_request(
    txn: Option<TransactionId>,
    user_id: String,
    version: CoreApiVersion,
    selection_memory: EvaluationMemory,
    ops: Array,
) -> Result<CommitRequest, ApiError> {
    let batch = MutationBatch::decode(ops)
        .map_err(|err| ApiError::CollaborationBadRequest(err.to_string()))?;
    Ok(CommitRequest {
        txn: txn.unwrap_or_else(liberty_store::new_transaction_id),
        author: Author::new(user_id),
        body: CommitBody::Mutations(batch),
        mode: CommitMode::Commit,
        array_keys: liberty_mutate::ArrayKeys::AsSent,
        api_version: version,
        selection_memory,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::Nothing,
    })
}

fn decode_scoped_target(
    row: Option<StoredCommentRow>,
    prefix: &str,
) -> Result<Option<StoredComment>, ApiError> {
    let Some(row) = row else {
        return Ok(None);
    };
    let parsed = parse_stored_row(row)?;
    Ok(parsed.belongs_to_resource(prefix).then_some(parsed))
}

fn decode_scoped_replies(
    rows: Vec<StoredCommentRow>,
    prefix: &str,
) -> Result<Vec<StoredComment>, ApiError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let parsed = parse_stored_row(row)?;
        if parsed.belongs_to_resource(prefix) {
            out.push(parsed);
        }
    }
    Ok(out)
}

fn parse_stored_row(row: StoredCommentRow) -> Result<StoredComment, ApiError> {
    let body = Value::from_slice(row.body.as_json().as_bytes())
        .map_err(|err| ApiError::internal(format!("stored comment {:?}: {err}", row.id)))?;
    StoredComment::from_value(row.id, row.rev, &body).map_err(comment_error)
}

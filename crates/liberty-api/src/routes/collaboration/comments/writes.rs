//! Comments v2 create and update handlers: `POST /collaboration/comments`
//! and `PATCH /collaboration/comments/{id}`.
//!
//! Reply creation and `PATCH` run inside per-thread advisory-locked
//! transactions (`Store::commit_collaboration_thread`) so concurrent replies
//! and parent cascades can never orphan replies or create split-brain threads.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, patch, post};
use liberty_core::ApiVersion as CoreApiVersion;
use liberty_mutate::{
    AnchorUpdate, CommentCreateInput, CommentUpdateInput, plan_create, plan_update,
};
use liberty_store::{CollaborationStoreHandle, new_document_id};
use liberty_wire::collaboration::{
    CommentCreateRequest, CommentMutationResponse, CommentUpdateRequest,
};

use super::super::request::CollaborationHead;
use super::super::scope::{CollaborationContext, require_author_or_admin_for};
use super::convert::{comment_error, convert_create, convert_update, receipt_to_response};
use super::delete::delete_comment;
use super::store_ops::{
    ThreadCommitTarget, ThreadTargetPolicy, comment_now, commit_ops, commit_thread_comment,
    load_comment_in_scope, load_source_doc, require_comment_store,
};
use crate::error::ApiError;
use crate::extract::{JsonBody, RequestIdentity, from_parts_extractor, param};
use crate::state::AppState;

pub(super) fn create_route() -> MethodRouter<Arc<AppState>> {
    post(create_comment)
}

pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    patch(update_comment).delete(delete_comment)
}

/// Path parameter `{id}` (percent-decoded, e.g. `comment%2F1` → `comment/1`).
pub(super) struct CommentPathId(pub(super) String);

from_parts_extractor!(CommentPathId, |parts| param(parts, "id").map(Self));

async fn create_comment(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    JsonBody(body): JsonBody<CommentCreateRequest>,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let (_slot, mut ctx) = head.resolve_write(&state, identity).await?;
    let input = convert_create(body)?;
    if let Some(parent_id) = input.parent_comment_id.clone() {
        return create_reply(&state, &ctx, head.version, &parent_id, input).await;
    }
    let handle = ctx.ensure_store(&state).await?;
    let source_doc = match &input.target {
        Some(t) => load_source_doc(&state, &ctx, &t.document_id, t.anchor.as_ref()).await?,
        None => None,
    };
    let ops = plan_create(
        input,
        &ctx.user_id,
        &ctx.resource_prefix(),
        &new_document_id(),
        &new_document_id(),
        None,
        source_doc.as_ref(),
    )
    .map_err(comment_error)?;
    let outcome = commit_ops(&state, &ctx, &handle, head.version, ops).await?;
    Ok(Json(receipt_to_response(&outcome, true)?))
}

async fn create_reply(
    state: &AppState,
    ctx: &CollaborationContext,
    version: CoreApiVersion,
    parent_id: &str,
    input: CommentCreateInput,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let handle = require_comment_store(ctx, parent_id)?;
    let gen_id = new_document_id();
    let gen_thread = new_document_id();
    let target = ThreadCommitTarget {
        handle: &handle,
        version,
        id: parent_id,
        include_replies: false,
        policy: ThreadTargetPolicy::RequireExisting {
            operation: "reply create",
        },
    };
    commit_thread_comment(state, ctx, target, move |env, parent, _| {
        plan_create(
            input,
            &env.user_id,
            &env.prefix,
            &gen_id,
            &gen_thread,
            Some(&parent),
            None,
        )
        .map_err(comment_error)
    })
    .await
}

async fn update_comment(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    CommentPathId(id): CommentPathId,
    JsonBody(body): JsonBody<CommentUpdateRequest>,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let (_slot, ctx) = head.resolve_write(&state, identity).await?;
    let input = convert_update(body)?;
    let handle = require_comment_store(&ctx, &id)?;
    let source_doc = prefetch_anchor_source(&state, &ctx, &handle, &id, &input).await?;
    commit_update_locked(&state, &ctx, &handle, head.version, &id, input, source_doc).await
}

async fn prefetch_anchor_source(
    state: &AppState,
    ctx: &CollaborationContext,
    handle: &CollaborationStoreHandle,
    id: &str,
    input: &CommentUpdateInput,
) -> Result<Option<liberty_value::Value>, ApiError> {
    let AnchorUpdate::Set(anchor) = &input.anchor else {
        return Ok(None);
    };
    if anchor.field_value.is_some() {
        return Ok(None);
    }
    let comment = load_comment_in_scope(state, handle, &ctx.resource_prefix(), id)
        .await?
        .ok_or_else(|| ApiError::CommentNotFound(id.to_owned()))?;
    ctx.require_author_or_admin(&comment)?;
    load_source_doc(state, ctx, &comment.source_document_id, Some(anchor)).await
}

async fn commit_update_locked(
    state: &AppState,
    ctx: &CollaborationContext,
    handle: &CollaborationStoreHandle,
    version: CoreApiVersion,
    id: &str,
    input: CommentUpdateInput,
    source_doc: Option<liberty_value::Value>,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let needs_author = input.message.is_some() || !matches!(input.anchor, AnchorUpdate::Keep);
    let now = comment_now()?;
    let target = ThreadCommitTarget {
        handle,
        version,
        id,
        include_replies: true,
        policy: ThreadTargetPolicy::RequireExisting {
            operation: "comment update",
        },
    };
    commit_thread_comment(state, ctx, target, move |env, comment, replies| {
        if needs_author {
            require_author_or_admin_for(&env.identity, &env.user_id, &comment)?;
        }
        plan_update(&comment, &replies, input, &now, source_doc.as_ref()).map_err(comment_error)
    })
    .await
}

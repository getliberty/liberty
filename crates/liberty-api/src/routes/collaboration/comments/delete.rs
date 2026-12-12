//! Comments v2 `DELETE /collaboration/comments/{id}` handler.
//!
//! Runs inside a per-thread advisory-locked transaction
//! (`Store::commit_collaboration_thread`) so concurrent replies and parent
//! deletions can never leave orphaned replies.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use liberty_mutate::plan_delete;
use liberty_wire::collaboration::CommentMutationResponse;

use super::super::request::CollaborationHead;
use super::super::scope::require_author_or_admin_for;
use super::store_ops::{
    ThreadCommitTarget, ThreadTargetPolicy, commit_thread_comment, empty_delete_response,
    existing_comment_store,
};
use super::writes::CommentPathId;
use crate::error::ApiError;
use crate::extract::RequestIdentity;
use crate::state::AppState;

pub(super) async fn delete_comment(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    CommentPathId(id): CommentPathId,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let (_slot, ctx) = head.resolve_write(&state, identity).await?;
    let Some(handle) = existing_comment_store(&ctx, &id) else {
        return Ok(Json(empty_delete_response(&ctx)));
    };
    let target = ThreadCommitTarget {
        handle: &handle,
        version: head.version,
        id: &id,
        include_replies: true,
        policy: ThreadTargetPolicy::EmptyWhenMissing,
    };
    commit_thread_comment(&state, &ctx, target, move |env, comment, replies| {
        require_author_or_admin_for(&env.identity, &env.user_id, &comment)?;
        Ok(plan_delete(&comment, &replies))
    })
    .await
}

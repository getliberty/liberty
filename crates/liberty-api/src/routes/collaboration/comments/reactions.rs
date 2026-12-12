//! Comments v2 reaction endpoints:
//! `POST /v{v}/collaboration/comments/{id}/reactions` and
//! `DELETE /v{v}/collaboration/comments/{id}/reactions/{shortName}`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, delete, post};
use liberty_core::ApiVersion as CoreApiVersion;
use liberty_mutate::{ReactionShortName, plan_add_reaction, plan_remove_reaction};
use liberty_wire::collaboration::{CommentMutationResponse, CommentReactionRequest};

use super::super::request::CollaborationHead;
use super::super::scope::CollaborationContext;
use super::convert::comment_error;
use super::store_ops::{
    ThreadCommitTarget, ThreadTargetPolicy, comment_now, commit_thread_comment,
    require_comment_store,
};
use super::writes::CommentPathId;
use crate::error::ApiError;
use crate::extract::{JsonBody, RequestIdentity, from_parts_extractor, param};
use crate::state::AppState;

pub(super) fn add_route() -> MethodRouter<Arc<AppState>> {
    post(add_reaction)
}

pub(super) fn remove_route() -> MethodRouter<Arc<AppState>> {
    delete(remove_reaction)
}

struct ReactionPath {
    id: String,
    short_name: String,
}

from_parts_extractor!(ReactionPath, |parts| param(parts, "id").and_then(|id| {
    param(parts, "shortName").map(|short_name| Self { id, short_name })
}));

async fn add_reaction(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    CommentPathId(id): CommentPathId,
    JsonBody(body): JsonBody<CommentReactionRequest>,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let (_slot, ctx) = head.resolve_write(&state, identity).await?;
    let short_name: ReactionShortName = body.short_name.parse().map_err(comment_error)?;
    mutate_reaction(&state, &ctx, head.version, &id, short_name, true).await
}

async fn remove_reaction(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    path: ReactionPath,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let (_slot, ctx) = head.resolve_write(&state, identity).await?;
    let short_name: ReactionShortName = path.short_name.parse().map_err(comment_error)?;
    mutate_reaction(&state, &ctx, head.version, &path.id, short_name, false).await
}

async fn mutate_reaction(
    state: &AppState,
    ctx: &CollaborationContext,
    version: CoreApiVersion,
    id: &str,
    short_name: ReactionShortName,
    add: bool,
) -> Result<Json<CommentMutationResponse>, ApiError> {
    let handle = require_comment_store(ctx, id)?;
    let now = comment_now()?;
    let target = ThreadCommitTarget {
        handle: &handle,
        version,
        id,
        include_replies: false,
        policy: ThreadTargetPolicy::RequireExisting {
            operation: "reaction update",
        },
    };
    commit_thread_comment(state, ctx, target, move |env, comment, _| {
        Ok(if add {
            plan_add_reaction(&comment, &env.user_id, short_name, &now)
        } else {
            plan_remove_reaction(&comment, &env.user_id, short_name)
        })
    })
    .await
}

//! `GET /v{v}/collaboration/comments/listen`: SSE stream over the
//! organization's collaboration store, reusing `routes::data::listen` and
//! strictly filtered by the caller's multi-tenant [`ReadAccess`].

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};

use super::super::request::CollaborationHead;
use crate::admission::listener_slot::ListenerSlot;
use crate::error::ApiError;
use crate::extract::RequestIdentity;
use crate::routes::data::listen::{Opened, Reauthorize, answer_with, open_for_handle};
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(listen)
}

async fn listen(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    slot: ListenerSlot,
) -> Result<Response, ApiError> {
    match open(&state, identity, &head).await {
        Ok((opened, reauthorize)) => answer_with(Ok(opened), slot, &state, reauthorize),
        Err(error) => answer_with(Err(error), slot, &state, None),
    }
}

async fn open(
    state: &AppState,
    identity: RequestIdentity,
    head: &CollaborationHead,
) -> Result<(Opened, Option<Reauthorize>), ApiError> {
    let (slot, mut ctx, remaining) = head.resolve_read(state, identity).await?;
    // Follow the resource's project (not only the HTTP Host) so global-host
    // listeners (`useProjectHostname: false`) also end on revocation or expiry.
    let reauthorize = Reauthorize::follow(
        state,
        Some(&ctx.scope().project),
        &head.headers,
        &ctx.identity,
    )
    .await?;
    let access = ctx.collaboration_read_access()?;
    // Uses `find()` first; only inserts the org's store row on the very first
    // listener connection before any comment has been created.
    let handle = ctx.ensure_store(state).await?;
    drop(slot);
    let dataset = ctx.collaboration_dataset_handle(&handle);
    let opened = open_for_handle(
        state,
        &head.budget,
        (&dataset, &ctx.identity),
        access,
        head.version,
        &remaining,
        &head.headers,
    )
    .await?;
    Ok((opened, reauthorize))
}

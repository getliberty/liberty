//! Studio's access requests, on the global host and through its project
//! client on the project host (where the path's project must be the
//! host's): `GET /access/requests/me` (the caller's own),
//! `POST /access/project/<p>/requests` ("request access" at 2024-07-01,
//! "ask to edit" at 2024-09-26) and `GET /access/project/<p>/requests/state`
//! (its `returnQuery` only matters for SSO redirects, which Liberty never
//! answers). Organizations take no requests: a path naming one is 404.
//! The handlers map shapes; `liberty_manage::access_requests` decides.
//! Human review: auth (self-only, host binding).

use std::sync::Arc;

use axum::routing::{MethodRouter, get, post};
use axum::{Extension, Json};
use liberty_manage::access_requests::{
    AccessRequest, Create, Eligibility, Mine, RequestKind, State,
};
use liberty_wire::manage::access_requests::{
    AccessRequestReply, NewAccessRequest, PROJECT_RESOURCE, RequestState, RequestType,
};

use super::resource::ResourcePath;
use crate::error::ApiError;
use crate::extract::{ApiVersion, JsonBody};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(super) fn mine_route() -> MethodRouter<Arc<AppState>> {
    get(mine)
}

pub(super) fn create_route() -> MethodRouter<Arc<AppState>> {
    post(create)
}

pub(super) fn state_route() -> MethodRouter<Arc<AppState>> {
    get(state)
}

async fn mine(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
) -> Result<Json<Vec<AccessRequestReply>>, ApiError> {
    let requests = call.run_addressing(None, Mine {}).await?;
    Ok(Json(requests.into_iter().map(reply).collect()))
}

async fn create(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    path: ResourcePath,
    JsonBody(body): JsonBody<NewAccessRequest>,
) -> Result<Json<AccessRequestReply>, ApiError> {
    let project = path.project()?;
    let kind = match body.kind {
        RequestType::Access => RequestKind::Access,
        RequestType::Role => RequestKind::Role,
    };
    let mut command = Create::new(project.clone(), kind);
    command.requested_role = body.requested_role;
    command.note = body.note;
    command.request_url = body.request_url;
    let created = call.run_addressing(Some(&project), command).await?;
    Ok(Json(reply(created)))
}

async fn state(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    path: ResourcePath,
) -> Result<Json<RequestState<Eligibility>>, ApiError> {
    let project = path.project()?;
    let state = State {
        project: project.clone(),
    };
    let eligibility = call.run_addressing(Some(&project), state).await?;
    Ok(Json(RequestState { state: eligibility }))
}

/// A request as Studio reads it.
fn reply(request: AccessRequest) -> AccessRequestReply {
    AccessRequestReply {
        id: request.id.to_string(),
        status: request.status.name(),
        resource_id: request.project.to_string(),
        resource_type: PROJECT_RESOURCE,
        created_at: request.created_at,
        updated_at: request.updated_at,
        updated_by_user_id: request.updated_by,
        requested_by_user_id: request.requested_by.to_string(),
        requested_role: request.requested_role,
        kind: match request.kind {
            RequestKind::Access => RequestType::Access,
            RequestKind::Role => RequestType::Role,
        },
        note: request.note,
    }
}

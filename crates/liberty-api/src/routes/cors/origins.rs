//! `GET|POST /v{v}/projects/{project}/cors` and
//! `DELETE /v{v}/projects/{project}/cors/{id}`: the CLI's shapes
//! (`liberty_wire::manage::cors`) over the `cors.*` commands.

use std::sync::Arc;

use axum::routing::{MethodRouter, delete, get};
use axum::{Extension, Json};
use http::StatusCode;
use http::request::Parts;
use liberty_core::CorsOriginId;
use liberty_manage::cors::{Add, Delete, List, Origin};
use liberty_wire::manage::cors::{AddOriginRequest, CorsOrigin, DeletedOrigin};

use crate::error::ApiError;
use crate::extract::from_parts_extractor;
use crate::extract::{ApiVersion, JsonBody, ProjectPath, param, validation};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(super) fn collection_route() -> MethodRouter<Arc<AppState>> {
    get(list).post(add)
}

pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    delete(remove)
}

async fn list(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
) -> Result<Json<Vec<CorsOrigin>>, ApiError> {
    let origins = call.run(List { project }).await?;
    Ok(Json(origins.into_iter().map(wire).collect()))
}

async fn add(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    JsonBody(request): JsonBody<AddOriginRequest>,
) -> Result<(StatusCode, Json<CorsOrigin>), ApiError> {
    let added = call
        .run(Add {
            project,
            origin: request.origin,
            allow_credentials: request.allow_credentials,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(wire(added))))
}

async fn remove(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    OriginPath(id): OriginPath,
) -> Result<Json<DeletedOrigin>, ApiError> {
    call.run(Delete { project, id }).await?;
    Ok(Json(DeletedOrigin {
        id: id.into_inner(),
        deleted: true,
    }))
}

/// An origin as the CLI reads it.
fn wire(origin: Origin) -> CorsOrigin {
    CorsOrigin {
        id: origin.id.into_inner(),
        origin: origin.origin,
        allow_credentials: origin.allow_credentials,
        project_id: origin.project.to_string(),
        created_at: origin.created_at,
        updated_at: None,
        deleted_at: None,
    }
}

/// The `{id}` segment: a positive number. unverified: what Sanity answers
/// for one that is not (settle with fixture `mgmt-cors-delete-answer`).
struct OriginPath(CorsOriginId);

from_parts_extractor!(OriginPath, Self::parse);

impl OriginPath {
    fn parse(parts: &Parts) -> Result<Self, ApiError> {
        param(parts, "id")?
            .parse()
            .map(Self)
            .map_err(|error| validation(format!("invalid CORS origin id: {error}")))
    }
}

//! `GET /access/{resourceType}/{resourceId}/user-permissions/me/check`: which
//! of the named permissions the caller holds there.

use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use liberty_manage::permissions::Check;
use liberty_wire::manage::access::{PermissionCheck, PermissionNames};
use std::sync::Arc;

use super::resource::ResourcePath;
use crate::error::ApiError;
use crate::extract::{ApiVersion, RawQuery};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(check)
}

async fn check(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ResourcePath(tenant): ResourcePath,
    RawQuery(pairs): RawQuery,
) -> Result<Json<PermissionCheck>, ApiError> {
    let PermissionNames(permissions) = PermissionNames::parse(pairs)?;
    let data = call
        .run(Check {
            tenant,
            permissions,
        })
        .await?;
    Ok(Json(PermissionCheck { data }))
}

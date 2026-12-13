//! `GET /v{v}/projects/{project}/grants`:
//! project-level grants per resource. The legacy grant map stays empty
//! until Studio descriptor upload and invitations are supported.
//!
//! `GET /v{v}/projects/{project}/roles` (INV#32) lists built-in human roles.
//! Studio's `RequestPermissionDialog` selects administrator unless it finds
//! an editor with `appliesToUsers`. Listing roles never assigns one.
//! Human review: scoped role visibility.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get};
use serde_json::Value;

use liberty_core::insufficient_permissions;
use liberty_manage::{Action, ProjectRole, Resource, ResourcePermission};
use liberty_wire::control::{project::ProjectUserRole, user::RoleRef};

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, ProjectCaller, ProjectPath};
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(grants)
}

async fn grants(_: ApiVersion, _: ProjectPath) -> Json<BTreeMap<String, Value>> {
    Json(BTreeMap::new())
}

pub(super) fn roles_route() -> MethodRouter<Arc<AppState>> {
    get(roles)
}

async fn roles(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    caller: ProjectCaller,
    _slot: StoreSlot,
) -> Result<Json<Vec<ProjectUserRole>>, ApiError> {
    let read = ResourcePermission {
        resource: Resource::ProjectRoles,
        action: Action::Read,
    };
    // A custom role's coarse Viewer tier must never supply management grants.
    let allowed = caller.identity.0.project_role_names().any(|name| {
        name.parse::<ProjectRole>()
            .is_ok_and(|role| role.permissions().contains(read))
    });
    if !allowed {
        return Err(ApiError::PermissionDenied(insufficient_permissions(read)));
    }
    let rows = state
        .store
        .access()
        .roles()
        .list_for_project(&caller.project)
        .await?;
    if rows.is_empty() {
        return Err(ApiError::ProjectNotFound);
    }
    Ok(Json(
        rows.into_iter()
            .filter(|row| row.builtin)
            .map(|row| ProjectUserRole {
                project_id: row.project,
                role: RoleRef {
                    name: row.name,
                    title: row.title,
                },
                description: row.description,
                is_custom: !row.builtin,
                applies_to_users: true,
            })
            .collect(),
    ))
}

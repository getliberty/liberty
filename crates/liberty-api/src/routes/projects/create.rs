//! `POST /v{v}/projects` on the global host: `sanity projects create` and
//! `sanity init` (API `v2025-05-14`) over the
//! `project.create` command, which decides who may create (an
//! administrator of the organization), the generated id and the creator's
//! membership. `GET` on the same path stays the data-plane list
//! (`project::list_route`). Human review: management auth, tenant ids.

use std::sync::Arc;

use axum::routing::MethodRouter;
use axum::{Extension, Json};
use http::StatusCode;
use liberty_auth::BuiltinRole;
use liberty_core::Timestamp;
use liberty_manage::members;
use liberty_manage::projects::{Create, Created, Delete, Update};
use liberty_wire::control::project::{ProjectMember, ProjectMetadata};
use liberty_wire::control::user::RoleRef;
use liberty_wire::manage::projects::{
    CreateProjectRequest, CreatedProject, DeletedProject, UpdateProjectRequest, UpdatedProject,
};

use crate::error::ApiError;
use crate::extract::{ApiVersion, JsonBody, ProjectPath, validation};
use crate::framework::{IntoDelete, ManagementCall, delete_with};
use crate::state::AppState;

/// `GET` lists (the data plane), `POST` creates (management).
pub(super) fn collection_route() -> MethodRouter<Arc<AppState>> {
    super::project::list_route().post(create)
}

/// `GET` reads (the data plane), `PATCH` renames and `DELETE` deletes (management).
pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    super::project::one_route()
        .patch(update)
        .delete(delete_with::<ProjectPath, Delete, DeletedProject>)
}

impl IntoDelete<Delete> for ProjectPath {
    fn into_delete(self) -> Delete {
        Delete { project: self.0 }
    }
}

async fn create(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    JsonBody(request): JsonBody<CreateProjectRequest>,
) -> Result<(StatusCode, Json<CreatedProject>), ApiError> {
    let command = command(request)?;
    let created = call.run(command).await?;
    Ok((StatusCode::CREATED, Json(wire(created)?)))
}

async fn update(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    JsonBody(request): JsonBody<UpdateProjectRequest>,
) -> Result<Json<UpdatedProject>, ApiError> {
    let updated = call
        .run(Update {
            project,
            display_name: request.display_name,
        })
        .await?;
    Ok(Json(UpdatedProject {
        id: updated.id,
        organization_id: updated.organization_id,
        display_name: updated.display_name,
    }))
}

/// The command a body asks for. A caller-chosen id and a missing
/// organization are refused, never ignored: Liberty generates every id
/// and creates no organization on the side.
fn command(request: CreateProjectRequest) -> Result<Create, ApiError> {
    if request.id.is_some() {
        return Err(validation(
            "id: Liberty generates project ids; leave it out".to_owned(),
        ));
    }
    let organization = request.organization_id.ok_or_else(|| {
        validation(
            "organizationId is required: name the organization to create the project in \
             (sanity projects create --organization <id>)"
                .to_owned(),
        )
    })?;
    Ok(Create {
        organization: organization
            .parse()
            .map_err(|error| validation(format!("invalid organizationId: {error}")))?,
        display_name: request.display_name,
        create_default_cors_origin: request.create_default_cors_origin,
    })
}

/// The created project as the CLI reads it.
fn wire(created: Created) -> Result<CreatedProject, ApiError> {
    let created_at: Timestamp = created
        .created_at
        .parse()
        .map_err(|error| ApiError::internal(format!("project createdAt: {error}")))?;
    let members = created
        .creator
        .map(|creator| member(creator, created_at))
        .transpose()?
        .into_iter()
        .collect();
    Ok(CreatedProject {
        id: created.project.id,
        display_name: created.project.display_name,
        organization_id: created.project.organization_id,
        metadata: ProjectMetadata::default(),
        updated_at: created_at,
        created_at,
        members,
    })
}

/// The creator, who joined with the project.
fn member(creator: members::Summary, at: Timestamp) -> Result<ProjectMember, ApiError> {
    let role: BuiltinRole = creator
        .role_name
        .parse()
        .map_err(|error| ApiError::internal(format!("the creator's role: {error}")))?;
    Ok(ProjectMember {
        id: creator.user_id.to_string(),
        created_at: at,
        updated_at: at,
        is_current_user: true,
        is_robot: false,
        role: creator.role_name,
        roles: vec![RoleRef {
            name: role.name().to_owned(),
            title: role.title().to_owned(),
        }],
    })
}

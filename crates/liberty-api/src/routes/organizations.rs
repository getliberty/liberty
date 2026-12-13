//! `/v{v}/organizations` and `/v{v}/organizations/{organization}` on the global
//! host: `GET` lists/reads, `POST` creates, `PATCH`
//! updates, `DELETE` deletes — each through its `org.*` catalog command, which
//! decides the grant, validation, conflict checks and tenancy.
//! Human review: management auth, tenant ids, destructive delete.

use std::num::NonZeroU8;
use std::sync::Arc;

use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use http::StatusCode;
use http::request::Parts;
use liberty_core::OrganizationId;
use liberty_manage::organizations::{Create, Created, Delete, Get, List, Summary, Update};
use liberty_wire::manage::organizations::{
    CreateOrganizationRequest, CreatedOrganization, DeletedOrganization, OrganizationSummary,
    UpdateOrganizationRequest,
};

use crate::error::ApiError;
use crate::extract::{ApiVersion, JsonBody, from_parts_extractor, param, validation};
use crate::framework::{
    AuthNeed, EndpointSpec, IntoDelete, ManagementCall, MethodCommands, Scope, delete_with,
};
use crate::state::AppState;

pub(super) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/organizations",
        Scope::Versioned,
        AuthNeed::management_collection::<List, Create>(),
        collection_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/organizations/{organization}",
        Scope::Versioned,
        AuthNeed::management_methods(
            MethodCommands::NONE
                .get::<Get>()
                .patch::<Update>()
                .delete::<Delete>(),
        ),
        item_route,
    )
    .fallback_501(),
];

/// Organizations per `org.list` call: its largest page.
const PAGE: NonZeroU8 = NonZeroU8::MAX;

fn collection_route() -> MethodRouter<Arc<AppState>> {
    get(list).post(create)
}

fn item_route() -> MethodRouter<Arc<AppState>> {
    get(get_one)
        .patch(update)
        .delete(delete_with::<OrganizationPath, Delete, DeletedOrganization>)
}

/// Every page: Sanity answers the whole list, so none is cut off.
async fn list(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
) -> Result<Json<Vec<OrganizationSummary>>, ApiError> {
    let organizations = call
        .run_every_page(
            PAGE,
            |last: &Summary| last.id.clone(),
            |after, limit| List {
                after,
                limit: Some(limit),
            },
        )
        .await?;
    Ok(Json(organizations.into_iter().map(wire).collect()))
}

async fn create(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    JsonBody(request): JsonBody<CreateOrganizationRequest>,
) -> Result<(StatusCode, Json<CreatedOrganization>), ApiError> {
    let created = call
        .run(Create {
            name: request.name,
            slug: request.slug,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(wire_created(created))))
}

async fn get_one(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    OrganizationPath(organization): OrganizationPath,
) -> Result<Json<OrganizationSummary>, ApiError> {
    let org = call.run(Get { organization }).await?;
    Ok(Json(wire(org)))
}

async fn update(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    OrganizationPath(organization): OrganizationPath,
    JsonBody(request): JsonBody<UpdateOrganizationRequest>,
) -> Result<Json<OrganizationSummary>, ApiError> {
    let updated = call
        .run(Update {
            organization,
            name: request.name,
            slug: request.slug,
        })
        .await?;
    Ok(Json(wire(updated)))
}

fn wire(organization: Summary) -> OrganizationSummary {
    OrganizationSummary {
        id: organization.id.to_string(),
        name: organization.name,
        slug: organization.slug,
    }
}

fn wire_created(created: Created) -> CreatedOrganization {
    CreatedOrganization {
        id: created.organization.id.to_string(),
        name: created.organization.name,
        slug: created.organization.slug,
        created_by_user_id: created.creator.map(|c| c.user_id.to_string()),
        default_role_name: None,
        features: Vec::new(),
        members: Vec::new(),
        updated_at: created.created_at.clone(),
        created_at: created.created_at,
    }
}

struct OrganizationPath(OrganizationId);

impl IntoDelete<Delete> for OrganizationPath {
    fn into_delete(self) -> Delete {
        Delete {
            organization: self.0,
        }
    }
}

from_parts_extractor!(OrganizationPath, Self::parse);

impl OrganizationPath {
    fn parse(parts: &Parts) -> Result<Self, ApiError> {
        param(parts, "organization")?
            .parse()
            .map(Self)
            .map_err(|error| validation(format!("invalid organization id: {error}")))
    }
}

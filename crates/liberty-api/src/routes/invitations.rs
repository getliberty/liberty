//! `/v{v}/invitations/project/{project}` on the global host (the CLI's
//! `useGlobalApi: true`): `POST` runs
//! `invite.create` (`users invite`), `GET` pages `invite.list`
//! (`users list --invitations`). The catalog commands decide everything:
//! the grant, the role ceiling, the duplicate check and the tenant.
//! Human review: management auth, role ceiling, tenant ids.

use std::num::NonZeroU8;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use http::StatusCode;
use liberty_manage::invites::{Create, Invitation, InviteStatus, List};
use liberty_wire::manage::invitations::{CreatedInvite, Invite, InviteRequest};

use crate::admission::RequestBudget;
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{ApiVersion, JsonBody, ProjectPath};
use crate::framework::{AuthNeed, EndpointSpec, ManagementCall, Scope};
use crate::routes::users::{RoleLabels, TitleBudget};
use crate::state::AppState;

pub(super) const ENDPOINTS: &[EndpointSpec] = &[EndpointSpec::route(
    "/{version}/invitations/project/{project}",
    Scope::Versioned,
    AuthNeed::management_collection::<List, Create>(),
    route,
)
.fallback_501()];

/// Invitations per `invite.list` call: its largest page.
const PAGE: NonZeroU8 = NonZeroU8::MAX;

fn route() -> MethodRouter<Arc<AppState>> {
    get(list).post(create)
}

async fn create(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    JsonBody(request): JsonBody<InviteRequest>,
) -> Result<(StatusCode, Json<CreatedInvite>), ApiError> {
    let issued = call
        .run(Create::new(project, request.email, request.role))
        .await?;
    let mut invites = wire(&state, &budget, vec![issued.invitation]).await?;
    let invite = invites
        .pop()
        .ok_or_else(|| ApiError::internal("an issued invitation lost its answer"))?;
    let code = issued.code.expose().to_owned();
    Ok((StatusCode::CREATED, Json(CreatedInvite { invite, code })))
}

async fn list(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
) -> Result<Json<Vec<Invite>>, ApiError> {
    let invitations = call
        .run_every_page(
            PAGE,
            |last: &Invitation| last.id.clone(),
            |after, limit| List {
                project: project.clone(),
                after,
                limit: Some(limit),
            },
        )
        .await?;
    Ok(Json(wire(&state, &budget, invitations).await?))
}

/// The CLI's `Invite` of each invitation, its role titled as the project
/// stores it.
async fn wire(
    state: &AppState,
    budget: &RequestBudget,
    invitations: Vec<Invitation>,
) -> Result<Vec<Invite>, ApiError> {
    let titles = TitleBudget::new(budget.result_memory.share(), too_large);
    let roles = invitations
        .iter()
        .map(|invitation| (&invitation.project, invitation.role_name.as_str()));
    let mut labels = RoleLabels::for_roles(&state.store, titles, roles).await?;
    invitations
        .into_iter()
        .map(|invitation| {
            let role = labels.role(&invitation.project, &invitation.role_name)?;
            Ok(Invite {
                email: invitation.email,
                created_at: invitation.created_at,
                is_accepted: invitation.status == InviteStatus::Accepted,
                is_revoked: invitation.status == InviteStatus::Revoked,
                accepted_by_user_id: None,
                roles: vec![role],
            })
        })
        .collect()
}

fn too_large() -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: "Invitation roles exceed the response size limit".to_owned(),
    }
}

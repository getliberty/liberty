//! `GET /v{v}/users/me`: the signed-in user,
//! on both the project and the global host; anonymous → 401
//! `SIO-401-ANF`. Password-session callers populate `roles` from their
//! project membership(s) in `public.memberships`.
//!
//! Global `GET /users/me/grants` uses the management credential and scope.
//! Human review: credential isolation and tenant visibility.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use liberty_core::UserId;
use liberty_manage::permissions;
use liberty_store::StoredMembership;
use liberty_wire::control::user::{CurrentUser, RoleRef};
use liberty_wire::manage::access::UserGrantsResponse;

use super::labels::{RoleLabels, TitleBudget, role_labels};
use crate::admission::RequestBudget;
use crate::admission::store_slot::{CatalogReply, StoreSlot};
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{ApiVersion, Host, RequestIdentity};
use crate::framework::ManagementCall;
use crate::host::HostTarget;
use crate::routes::data::engine::whole_json_response;
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(me)
}

pub(super) fn grants_route() -> MethodRouter<Arc<AppState>> {
    get(grants)
}

async fn grants(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
) -> Result<Json<UserGrantsResponse>, ApiError> {
    let grants = call.run(permissions::List {}).await?;
    Ok(Json(UserGrantsResponse::new(
        grants.organizations,
        grants.projects,
    )))
}

async fn me(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    budget: RequestBudget,
    Host(target): Host,
) -> Result<Response, ApiError> {
    let user = identity.user()?;
    // Membership resolution can block. Leave result memory available
    // for unrelated queries until we have the user's actual role names.
    let members = if let Some(user_id) = user.session_user_id() {
        let _slot = StoreSlot::take(&budget).await?;
        Some(session_members(&state, &target, user_id).await?)
    } else {
        None
    };
    let lookup = target.project().filter(|_| identity.0.needs_role_lookup());
    let needs_titles = match &members {
        Some(rows) => rows
            .iter()
            .any(|row| RoleLabels::needs_title(row.role_name.as_str())),
        None => lookup.is_some(),
    };
    let read = if needs_titles {
        CatalogReply::stored(&budget).await?
    } else {
        CatalogReply::local(&budget).await?
    };
    let titles = TitleBudget::new(budget.result_memory.share(), too_large);
    let (role, roles) = if let Some(members) = members {
        session_roles(&state, &members, titles).await?
    } else {
        let caller = lookup.map(|project| (&identity.0, std::slice::from_ref(project)));
        RoleLabels::load(&state.store, titles, &[], caller)
            .await?
            .identity(&identity.0, target.project())?
    };
    let response = CurrentUser {
        id: user.id().to_owned(),
        sanity_user_id: Some(user.id().to_owned()),
        name: user.name().to_owned(),
        email: user.email().to_owned(),
        profile_image: user.profile_image().map(str::to_owned),
        provider: user.provider().to_owned(),
        role,
        roles,
    };
    let held = read.json(response, too_large)?;
    Ok(whole_json_response(held, budget.started, &state.limits))
}

fn too_large() -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: "User data exceeds the response size limit".to_owned(),
    }
}

async fn session_members(
    state: &AppState,
    target: &HostTarget,
    user_id: &UserId,
) -> Result<Vec<StoredMembership>, ApiError> {
    let access = state.store.access();
    let memberships = access.memberships();
    Ok(match target {
        HostTarget::Project(project) => memberships
            .find(project, user_id)
            .await?
            .into_iter()
            .collect(),
        HostTarget::Global | HostTarget::Cdn => memberships.list_for_user(user_id).await?,
    })
}

async fn session_roles(
    state: &AppState,
    members: &[StoredMembership],
    titles: TitleBudget,
) -> Result<(String, Vec<RoleRef>), ApiError> {
    // Global membership order is by project. Keep the first occurrence of
    // each name, including its own title, just as for the singular role.
    let mut seen = BTreeSet::new();
    let distinct: Vec<_> = members
        .iter()
        .filter(|member| seen.insert(member.role_name.as_str()))
        .collect();
    let mut labels = RoleLabels::load(&state.store, titles, distinct.iter().copied(), None).await?;
    Ok(role_labels(
        distinct
            .into_iter()
            .map(|member| labels.member(member))
            .collect::<Result<_, _>>()?,
    ))
}

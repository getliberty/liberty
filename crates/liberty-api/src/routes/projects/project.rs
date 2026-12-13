//! `GET /v{v}/projects` and `GET /v{v}/projects/{project}`: project metadata with `members[]` populated
//! from `public.memberships` (plus the caller if authenticated by a dev or
//! project token not stored in `memberships`). A project is listed when the
//! caller's credentials are valid for it; unknown → 404 `SIO-404-PNF`, then
//! the one membership rule (`liberty_auth::authorize_member`: anonymous →
//! 401, a stranger holding no role there → 403). On a
//! project host the list holds that project only (security: no project lists
//! another through its host, where its CORS origins apply). On the global
//! host the list costs a constant number of reads, whatever the instance's
//! project count: the authenticator's one [`ProjectReach`] answer, the
//! caller's memberships, then the projects, member lists and pending
//! invitation counts in batch (task Q8; human review: auth).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use http::HeaderMap;
use liberty_auth::{
    AccessDenied, AuthError, Credentials, Identity, ProjectReach, User, authorize_member,
};
use liberty_core::{ProjectId, Timestamp, UserId};
use liberty_store::{PendingInvitations, ProjectRow, StoredMembership};
use liberty_wire::control::project::{ProjectData, ProjectMember, ProjectMetadata};

use crate::admission::{RequestBudget, store_slot::CatalogReply};
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{ApiVersion, Host, ProjectCaller, RequestIdentity, credentials};
use crate::host::HostTarget;
use crate::routes::data::engine::whole_json_response;
use crate::routes::users::{RoleLabels, TitleBudget};
use crate::state::AppState;

pub(super) fn list_route() -> MethodRouter<Arc<AppState>> {
    get(list)
}

pub(super) fn one_route() -> MethodRouter<Arc<AppState>> {
    get(one)
}

/// Every project the caller's credentials are valid for, by id; on a
/// project host only the host's project.
async fn list(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    identity: RequestIdentity,
    Host(target): Host,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let user = identity.user()?;
    let read = CatalogReply::stored(&budget).await?;
    let titles = TitleBudget::new(budget.result_memory.share(), too_large);
    let projects = match &target {
        // The request identity was authenticated for the host's project.
        HostTarget::Project(host) => {
            let row = state.store.catalog().project(host).await?;
            vec![single_project(&state, row, user, &identity.0, titles).await?]
        }
        HostTarget::Global => {
            let credentials = credentials(&headers)?;
            reached_projects(&state, &identity.0, &credentials, titles).await?
        }
        // The asset CDN host lists no projects.
        HostTarget::Cdn => return Err(ApiError::ProjectRequired),
    };
    let held = read.json(projects, too_large)?;
    Ok(whole_json_response(held, budget.started, &state.limits))
}

/// How the caller appears in the projects its credentials reach.
enum Caller {
    /// As this identity in each (the dev token).
    As(Identity),
    /// As the direct member `UserId` (a session), so only where a
    /// membership row names it.
    Member(UserId),
}

/// The projects the credentials reach ([`ProjectReach`]), in a constant
/// number of reads whatever the instance's project count (task Q8): one
/// reach, at most one membership resolution, then the projects, their
/// member lists and pending invitation counts in one statement each.
async fn reached_projects(
    state: &AppState,
    request: &Identity,
    credentials: &Credentials,
    titles: TitleBudget,
) -> Result<Vec<ProjectData>, ApiError> {
    let (mut ids, caller): (Vec<ProjectId>, _) = match state.auth.reach(credentials).await? {
        ProjectReach::Nowhere => return Ok(Vec::new()),
        ProjectReach::Listed { projects, identity } => {
            (projects.into_iter().collect(), Caller::As(identity))
        }
        ProjectReach::Memberships(user) => {
            let resolved = state.store.access().resolve_user_memberships(&user).await?;
            let ids = resolved.projects.into_iter().map(|m| m.project).collect();
            (ids, Caller::Member(user))
        }
    };
    let mut rows = state.store.catalog().projects_in(&ids).await?;
    // The catalog can return a strict subset of the reached projects.
    // Reuse the requested IDs when every project still exists.
    if rows.len() != ids.len() {
        ids.clear();
        ids.extend(rows.iter().map(|row| row.id.clone()));
    }
    let mut members = project_members(state, &ids).await?;
    let pending = pending_invitations(state, &ids).await?;
    let (identity, extra) = match &caller {
        Caller::As(identity) => (identity, Some((identity, ids.as_slice()))),
        Caller::Member(user) => {
            // A membership can disappear after reach. Exclude the project
            // before reading titles so its size cannot affect the response.
            members.retain(|_, group| has_member(group, user.as_str()));
            rows.retain(|row| members.contains_key(&row.id));
            (request, None)
        }
    };
    let selected = members.values().flatten();
    let mut labels = RoleLabels::load(&state.store, titles, selected, extra).await?;
    let mut projects = Vec::with_capacity(rows.len());
    for row in rows {
        // No membership rows is an empty member list, not a failure.
        let memberships = members.remove(&row.id).unwrap_or_default();
        let Some(user) = &identity.user else {
            return Err(AuthError::SessionNotFound.into());
        };
        let invites = pending.of(&row.id);
        projects.push(project_data(
            row,
            user,
            identity,
            &memberships,
            &mut labels,
            invites,
        )?);
    }
    Ok(projects)
}

/// Keep the store's member order within each project for Studio.
async fn project_members(
    state: &AppState,
    ids: &[ProjectId],
) -> Result<HashMap<ProjectId, Vec<StoredMembership>>, ApiError> {
    let mut members: HashMap<ProjectId, Vec<StoredMembership>> = HashMap::new();
    let access = state.store.access();
    for membership in access.memberships().list_for_projects(ids).await? {
        members
            .entry(membership.project.clone())
            .or_default()
            .push(membership);
    }
    Ok(members)
}

async fn one(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: ProjectCaller,
) -> Result<Response, ApiError> {
    let read = CatalogReply::stored(&budget).await?;
    // The project first: Studio reads `SIO-404-PNF` before anyone signs in.
    let row = state.store.catalog().project(&caller.project).await?;
    authorize_member(&caller.identity.0, Some(&caller.project))?;
    let user = caller.identity.user()?;
    let project = single_project(
        &state,
        row,
        user,
        &caller.identity.0,
        TitleBudget::new(budget.result_memory.share(), too_large),
    )
    .await?;
    let held = read.json(project, too_large)?;
    Ok(whole_json_response(held, budget.started, &state.limits))
}

fn too_large() -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: "Project data exceeds the response size limit".to_owned(),
    }
}

fn has_member(members: &[StoredMembership], user_id: &str) -> bool {
    members.iter().any(|member| member.user.as_str() == user_id)
}

async fn single_project(
    state: &AppState,
    row: ProjectRow,
    user: &User,
    identity: &Identity,
    titles: TitleBudget,
) -> Result<ProjectData, ApiError> {
    let members = state
        .store
        .access()
        .memberships()
        .list_for_project(&row.id)
        .await?;
    // A cached session may still hold the role of a membership removed
    // since: refuse it as the stranger it now is, never synthesize a
    // removed member or fetch other members' titles.
    if let Some(user_id) = user.session_user_id()
        && !has_member(&members, user_id.as_str())
    {
        return Err(AccessDenied::NoRole.into());
    }
    let mut labels = RoleLabels::load(
        &state.store,
        titles,
        &members,
        Some((identity, std::slice::from_ref(&row.id))),
    )
    .await?;
    let pending = pending_invitations(state, std::slice::from_ref(&row.id)).await?;
    let invites = pending.of(&row.id);
    project_data(row, user, identity, &members, &mut labels, invites)
}

async fn pending_invitations(
    state: &AppState,
    ids: &[ProjectId],
) -> Result<PendingInvitations, ApiError> {
    Ok(state
        .store
        .access()
        .invitations()
        .pending_counts(ids)
        .await?)
}

fn project_data(
    row: ProjectRow,
    user: &User,
    identity: &Identity,
    memberships: &[StoredMembership],
    labels: &mut RoleLabels,
    pending_invites: u32,
) -> Result<ProjectData, ApiError> {
    let created = Timestamp::try_from(row.created_at)?;
    let mut members = Vec::with_capacity(memberships.len() + 1);
    let mut caller_listed = false;
    for membership in memberships {
        let is_current_user = membership.user.as_str() == user.id();
        caller_listed |= is_current_user;
        members.push(ProjectMember {
            id: membership.user.as_str().to_owned(),
            created_at: membership.created_at,
            updated_at: membership.created_at,
            is_current_user,
            is_robot: false,
            role: membership.role_name.clone(),
            roles: vec![labels.member(membership)?],
        });
    }
    if !caller_listed {
        let (role, roles) = labels.identity(identity, Some(&row.id))?;
        members.push(ProjectMember {
            id: user.id().to_owned(),
            created_at: created,
            updated_at: created,
            is_current_user: true,
            is_robot: user.is_robot(),
            role,
            roles,
        });
    }
    Ok(ProjectData {
        id: row.id,
        display_name: row.display_name,
        studio_host: None,
        is_blocked: false,
        is_disabled: false,
        is_disabled_by_user: false,
        metadata: ProjectMetadata::default(),
        activity_feed_enabled: false,
        created_at: created,
        updated_at: created,
        organization_id: Some(row.organization),
        members,
        features: super::features::available(row.features),
        pending_invites,
    })
}

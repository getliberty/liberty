//! `GET /v{v}/users/{ids}`: avatars, history
//! authors, and comment/task mention candidates. One id → one `User`;
//! otherwise an array of the known ones in request order. Unknown ids and
//! users outside the caller's project are left out (tenant isolation;
//! human review: auth).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get};
use http::request::Parts;
use liberty_auth::User;
use liberty_store::StoredUser;
use liberty_wire::control::user::{User as UserView, UsersResponse};

use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::{ApiError, BadRequestKind};
use crate::extract::from_parts_extractor;
use crate::extract::{ApiVersion, Host, RequestIdentity, param};
use crate::host::HostTarget;
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(users)
}

/// The comma-separated `{ids}` segment.
struct UserIds(Vec<String>);

impl UserIds {
    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once.
    fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        let ids = param(parts, "ids")?;
        Ok(Self(
            ids.split(',')
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect(),
        ))
    }
}

from_parts_extractor!(UserIds, Self::from_parts);

async fn users(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    identity: RequestIdentity,
    Host(target): Host,
    UserIds(ids): UserIds,
) -> Result<Json<UsersResponse>, ApiError> {
    let caller = identity.user()?;
    let max_ids = state.request_limits.max_doc_ids;
    if ids.len() > max_ids {
        return Err(ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("at most {max_ids} user ids per request, got {}", ids.len()),
        });
    }

    let mut by_id: HashMap<String, UserView> = HashMap::with_capacity(ids.len());
    by_id.insert(caller.id().to_owned(), public_user(caller));

    let other_ids = unique_other_ids(&ids, caller.id());
    if !other_ids.is_empty() {
        let _store = StoreSlot::take(&budget).await?;
        let fetched = lookup_members(&state, &target, caller, &other_ids).await?;
        for stored in fetched {
            by_id.insert(stored.id.as_str().to_owned(), stored_user_view(stored));
        }
    }

    let known: Vec<UserView> = ids.iter().filter_map(|id| by_id.get(id).cloned()).collect();
    Ok(Json(match (ids.len(), <[UserView; 1]>::try_from(known)) {
        (1, Ok([user])) => UsersResponse::One(user),
        (_, Ok(one)) => UsersResponse::Many(Vec::from(one)),
        (_, Err(many)) => UsersResponse::Many(many),
    }))
}

fn unique_other_ids(ids: &[String], caller_id: &str) -> Vec<String> {
    let mut seen = HashSet::with_capacity(ids.len());
    ids.iter()
        .filter(|id| id.as_str() != caller_id && seen.insert(id.as_str()))
        .cloned()
        .collect()
}

async fn lookup_members(
    state: &AppState,
    target: &HostTarget,
    caller: &User,
    ids: &[String],
) -> Result<Vec<StoredUser>, ApiError> {
    match target {
        HostTarget::Project(project) => Ok(state
            .store
            .access()
            .users()
            .find_project_members_by_ids(project, ids)
            .await?),
        HostTarget::Global => {
            // Only stored session users hold `public.memberships` rows on the
            // global host; robots and synthetic dev users see no other users.
            let Some(caller_id) = caller.session_user_id() else {
                return Ok(Vec::new());
            };
            Ok(state
                .store
                .access()
                .users()
                .find_co_members_by_ids(caller_id, ids)
                .await?)
        }
        HostTarget::Cdn => Err(ApiError::ProjectRequired),
    }
}

/// `user` as other users see them.
fn public_user(user: &User) -> UserView {
    UserView {
        id: user.id().to_owned(),
        sanity_user_id: Some(user.id().to_owned()),
        display_name: user.name().to_owned(),
        image_url: user.profile_image().map(str::to_owned),
        email: Some(user.email().to_owned()),
    }
}

/// A stored `public.users` member as other project members see them.
fn stored_user_view(user: StoredUser) -> UserView {
    let id = user.id.as_str().to_owned();
    UserView {
        sanity_user_id: Some(id.clone()),
        id,
        display_name: user.name,
        image_url: None,
        email: Some(user.email),
    }
}

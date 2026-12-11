//! Central authentication & authorization middleware enforced by
//! `routes::registry` from each endpoint's [`AuthNeed`] column
//! (audit `api/authz-per-handler`; human review: auth).
//!
//! A Sanity route that runs a management command (`AuthNeed::Management`
//! with `Admission::Project`) is checked here as `ProjectAdmin`, then gets
//! its `ManagementCall` (`management::admit`).
//!
//! Runs after `host_rules::scoped` (`off_cdn`, `same_project`), caches the
//! authenticated [`CheckedIdentity`] in request extensions so handlers'
//! `RequestIdentity` / `HostCaller` / `ProjectCaller` extractors reuse it with
//! zero duplicate lookups.
//!
//! **Strangers** (decision `2026-12-18-session-admission-fix`): a session
//! is user-wide, so a non-member's signs in on a project holding no role
//! there (owner decisions F6). Every need but [`AuthNeed::SignedIn`] and
//! [`AuthNeed::AuthenticatedAfterLookup`] hands the handler the identity
//! [`Identity::in_project`] makes of it, so a data-plane read serves a
//! stranger exactly as an anonymous caller; the needs that refuse it do so
//! with [`liberty_auth::authorize_member`]'s 403. The two kept whole
//! name the user (`/users/me`) or tell a stranger from anonymous after a
//! lookup (`GET /projects/{project}`, `/data/actions`), by the same rule.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use http::Method;
use liberty_auth::{
    AccessDenied, Identity, ProjectPermission, authorize_member, authorize_project,
};
use liberty_core::ProjectId;

use super::endpoint::AuthNeed;
use super::management::{Admission, ManagementRoute};
use crate::error::ApiError;
use crate::extract::{CheckedIdentity, authenticate_parts, request_project};
use crate::state::AppState;

/// Wraps `route` with the authentication and authorization check declared by
/// `need`. `Public` and `NotImplemented` add zero middleware overhead.
pub(crate) fn enforce(
    need: AuthNeed,
    route: MethodRouter<Arc<AppState>>,
    state: Arc<AppState>,
) -> MethodRouter<Arc<AppState>> {
    match need {
        AuthNeed::Public | AuthNeed::NotImplemented => route,
        AuthNeed::Management(command) if command.admission() == Admission::Bearer => route.layer(
            from_fn_with_state((state, command), super::management::check),
        ),
        AuthNeed::AuthenticatedOrManagement {
            route: command,
            after_lookup,
        } => route.layer(from_fn_with_state(
            (state, command, after_lookup),
            by_method,
        )),
        need => route.layer(from_fn_with_state((state, need), check_auth)),
    }
}

/// [`AuthNeed::AuthenticatedOrManagement`]: the management check for a
/// method with a command, the data-plane check for any other.
async fn by_method(
    State((state, route, after_lookup)): State<(Arc<AppState>, ManagementRoute, bool)>,
    request: Request,
    next: Next,
) -> Response {
    if route.runs(request.method()) {
        super::management::check(State((state, route)), request, next)
            .await
            .into_response()
    } else {
        let fallback = if after_lookup {
            AuthNeed::AuthenticatedAfterLookup
        } else {
            AuthNeed::Authenticated
        };
        check_auth(State((state, fallback)), request, next).await
    }
}

async fn check_auth(
    State((state, need)): State<(Arc<AppState>, AuthNeed)>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let identity = match authenticate_parts(&parts, &state).await {
        Ok(identity) => identity,
        Err(refused) => return refused.into_response(),
    };
    let checked = request_project(&parts).and_then(|project| {
        verify_need(need, &parts.method, &identity, project)?;
        Ok(project.cloned())
    });
    let project = match checked {
        Ok(project) => project,
        Err(refused) => return refused.into_response(),
    };
    if let AuthNeed::Management(route) = need
        && let Err(refused) = super::management::admit(&state, &route, &mut parts, &identity)
    {
        return refused.into_response();
    }
    let acting = match need {
        AuthNeed::SignedIn | AuthNeed::AuthenticatedAfterLookup => identity,
        _ => identity.in_project(project.as_ref()),
    };
    parts.extensions.insert(CheckedIdentity::from_rule(acting));
    next.run(Request::from_parts(parts, body)).await
}

fn verify_need(
    need: AuthNeed,
    method: &Method,
    identity: &Identity,
    project: Option<&ProjectId>,
) -> Result<(), ApiError> {
    match need {
        AuthNeed::Public
        | AuthNeed::NotImplemented
        | AuthNeed::ReadAccess
        | AuthNeed::AuthenticatedAfterLookup => Ok(()),
        AuthNeed::SignedIn => Ok(authorize_member(identity, None)?),
        AuthNeed::Authenticated | AuthNeed::Write => Ok(authorize_member(identity, project)?),
        AuthNeed::AuthenticatedOrManagement { .. } => Err(ApiError::internal(
            "a split admission is checked per method",
        )),
        AuthNeed::Management(route) => match route.admission() {
            Admission::Project(permission) => project_admin(identity, project, permission),
            Admission::Bearer => Err(ApiError::internal(
                "management requires the bearer resolver",
            )),
        },
        // History answers an anonymous caller its own 401 body
        // (`unauthenticatedError`, which Studio maps to an ended session).
        AuthNeed::History => authorize_member(identity, project).map_err(|denied| match denied {
            AccessDenied::Anonymous => ApiError::Unauthenticated,
            refused => refused.into(),
        }),
        AuthNeed::ProjectAdmin(permission) => project_admin(identity, project, permission),
        AuthNeed::ProjectAdminToChange(permission) => {
            if matches!(*method, Method::GET | Method::HEAD) {
                Ok(authorize_member(identity, project)?)
            } else {
                project_admin(identity, project, permission)
            }
        }
    }
}

/// A member of `project` holding `permission` on it: anonymous → 401
/// `SIO-401-ANF`, a stranger or a role without it → 403
/// ([`AccessDenied`]'s one mapping).
fn project_admin(
    identity: &Identity,
    project: Option<&ProjectId>,
    permission: ProjectPermission,
) -> Result<(), ApiError> {
    authorize_member(identity, project)?;
    Ok(authorize_project(identity, permission)?)
}

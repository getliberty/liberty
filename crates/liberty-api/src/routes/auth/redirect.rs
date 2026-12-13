//! Where a login may send its session ([`login_redirect`]): the one rule of
//! the dev login, the password form and its submit, and the OIDC start. A
//! Studio (`type=dual`) redirect goes to an origin the operator lists for
//! the project (`LIBERTY_CORS_ORIGINS`) or, on that project's own host,
//! to one the project stores with credentials (owner decisions
//! `2026-12-18-owner-decisions-resolved` F5, hosted behaviour); a CLI
//! (`type=token`) redirect only to a loopback callback
//! ([`LoginRedirect::validate`]).
//!
//! **Security (human review):** the administrator of a project that stores
//! a credentialed origin receives the sessions of users who sign in
//! through it. The hosted service hands it a user-wide session; here a
//! session handed to a stored origin (not one the operator lists) is bound
//! to that project ([`AdmittedRedirect::session`]: decision
//! `2026-12-18-session-admission-fix`), so it reaches nothing else of the
//! user's. The global host, which carries no project, and a login that only
//! names its project in the path (the OIDC start) never consult stored
//! origins.

use http::HeaderValue;
use liberty_auth::{LoginRedirect, PasswordSession, RedirectError};
use liberty_core::{Origin, ProjectId};
use liberty_manage::cors::CorsDecision;
use liberty_wire::control::auth::LoginQuery;

use super::login::bad_request;
use crate::error::ApiError;
use crate::state::AppState;

/// Where a login starts, which decides the origins it may redirect to.
#[derive(Debug, Clone, Copy)]
pub(super) enum LoginHost<'a> {
    /// The project's own host: the operator's list for it and the
    /// project's stored origins that allow credentials.
    Project(&'a ProjectId),
    /// Another host naming the project in its path (the OIDC start, on the
    /// provider's callback host): the operator's list only.
    Named(&'a ProjectId),
    /// The global host: no project, so no Studio origin.
    Global,
}

impl<'a> LoginHost<'a> {
    /// The host of a request to `project`'s host, or to the global host.
    pub(super) fn of(project: Option<&'a ProjectId>) -> Self {
        project.map_or(Self::Global, Self::Project)
    }

    const fn project(self) -> Option<&'a ProjectId> {
        match self {
            Self::Project(project) | Self::Named(project) => Some(project),
            Self::Global => None,
        }
    }
}

/// [`login_redirect`] for a navigation's [`LoginQuery`] (the dev login,
/// the password page, the linked sign-in start): where its `sid` may go,
/// and the session it may receive.
pub(super) async fn query_redirect<'a>(
    state: &AppState,
    host: LoginHost<'a>,
    query: &LoginQuery,
) -> Result<AdmittedRedirect<'a>, ApiError> {
    login_redirect(
        state,
        host,
        query.origin.as_deref(),
        query.login_type.as_deref(),
        query.with_sid.as_deref(),
    )
    .await
}

/// A validated login redirect, and the session a password login hands it.
pub(super) struct AdmittedRedirect<'a> {
    /// Where the login sends its `sid`.
    pub(super) redirect: LoginRedirect,
    /// The session it may receive: bound to the host's project when only
    /// the project's stored origins admitted it, else user-wide.
    pub(super) session: PasswordSession<'a>,
}

impl AdmittedRedirect<'_> {
    /// The redirect, for a login whose credential no project can bind (the
    /// dev login's token, which proves the operator's dev user on every
    /// project it lists): only a redirect that may receive a user-wide
    /// session admits it. One only the project stores (a
    /// [`PasswordSession::BoundStudio`]) is refused: its administrator
    /// would receive a credential that reaches beyond the project (decision
    /// `2026-12-18-session-admission-fix`).
    pub(super) fn unbound(self) -> Result<LoginRedirect, ApiError> {
        match self.session {
            PasswordSession::Studio | PasswordSession::Console => Ok(self.redirect),
            PasswordSession::BoundStudio(project) => Err(bad_request(format!(
                "`origin` is admitted only because project {project} stores it, and this login \
                 hands out a credential that is not bound to the project; list the origin for \
                 the project in LIBERTY_CORS_ORIGINS, or sign in with a password"
            ))),
        }
    }
}

/// Validates `origin`, `type` and `withSid` through the single
/// [`LoginRedirect::validate`] rule, with the origins `host` admits.
pub(super) async fn login_redirect<'a>(
    state: &AppState,
    host: LoginHost<'a>,
    origin: Option<&str>,
    login_type: Option<&str>,
    with_sid: Option<&str>,
) -> Result<AdmittedRedirect<'a>, ApiError> {
    let raw_origin = origin.ok_or_else(|| bad_request("`origin` is required".to_owned()))?;
    let stored = stored_with_credentials(state, host, raw_origin).await;
    let listed = |origin: &Origin| {
        host.project()
            .is_some_and(|project| state.cors.lists(origin.as_str(), project))
    };
    let redirect = LoginRedirect::validate(raw_origin, login_type, with_sid, |parsed| {
        listed(parsed) || stored.as_ref() == Some(parsed)
    })
    .map_err(|error: RedirectError| bad_request(error.to_string()))?;
    let session = match (&redirect, host) {
        (LoginRedirect::Fragment { origin, .. }, LoginHost::Project(project))
            if !listed(origin) =>
        {
            PasswordSession::BoundStudio(project)
        }
        _ => PasswordSession::Studio,
    };
    Ok(AdmittedRedirect { redirect, session })
}

/// The origin of `url`, when `host` is a project's own host and that
/// project stores the origin with credentials: the CORS layer's own verdict
/// ([`ProjectOrigins`](crate::middleware::cors::ProjectOrigins), cached and
/// revalidated per node). `None` admits nothing beyond the operator's list.
async fn stored_with_credentials(
    state: &AppState,
    host: LoginHost<'_>,
    url: &str,
) -> Option<Origin> {
    let LoginHost::Project(project) = host else {
        return None;
    };
    // A URL without an origin is refused by `LoginRedirect::validate`,
    // which parses it the same way and names why.
    let Ok(origin) = Origin::of_url(url) else {
        return None;
    };
    // An `Origin` holds no byte a header refuses; were one there, no
    // stored origin could match it.
    let Ok(header) = HeaderValue::from_str(origin.as_str()) else {
        return None;
    };
    let verdict = state.cors_origins.decide(project, &header).await;
    (verdict == CorsDecision::Allow { credentials: true }).then_some(origin)
}

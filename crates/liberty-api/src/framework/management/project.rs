//! Project admission: Sanity's own management routes (`PUT|PATCH|DELETE
//! /datasets/<name>`) run their commands through the pipeline as the
//! data-plane identity the route always accepted. `auth_rules` has already
//! authenticated it for the request's project and required the route's
//! project permission (the 401 and 403 clients have always seen); this
//! binds the method's command and the caller, a member of that one project
//! with the roles it holds there (`ResolvedCaller::for_project`).
//! Human review: auth, tenancy.

use axum::http::request::Parts;
use liberty_auth::Identity;
use liberty_manage::{RequestId, ResolvedCaller};

use super::answers::project_caller_error;
use super::{ManagementCall, ManagementRoute};
use crate::admission::peer::Peer;
use crate::error::{ApiError, RequiredExtension};
use crate::extract::request_project;
use crate::state::AppState;

/// Installs the [`ManagementCall`] of `route` for `identity`. A method
/// without a command, or a request without a project (the handler's own
/// extractors answer it as before), gets none.
pub(in crate::framework) fn admit(
    state: &AppState,
    route: &ManagementRoute,
    parts: &mut Parts,
    identity: &Identity,
) -> Result<(), ApiError> {
    let Some(project) = request_project(parts)? else {
        return Ok(());
    };
    let Some(bound) = route.bind_project(&parts.method, project) else {
        return Ok(());
    };
    let management = state.management.as_ref().ok_or_else(|| {
        ApiError::internal("Sanity's management routes need the management service bound")
    })?;
    let peer = parts
        .extensions
        .get::<Peer>()
        .copied()
        .ok_or_else(|| ApiError::missing_layer("management", RequiredExtension::Connection))?;
    let caller = ResolvedCaller::for_project(identity, project).map_err(project_caller_error)?;
    let call = ManagementCall {
        bound,
        management: std::sync::Arc::clone(management),
        context: caller.into_http_context(RequestId::new(), peer.into()),
        admission: route.admission(),
    };
    parts.extensions.insert(call);
    Ok(())
}

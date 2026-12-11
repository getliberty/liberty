//! The host rules every route gets, applied by the registry to the whole
//! method router (handled methods, its 405/501 fallback and inert rows
//! alike) and to the router's fallback, so no handler can forget them:
//!
//! - the CDN host (`HostTarget::Cdn`) serves only [`Scope::Cdn`]
//!   endpoints; every other route, and every unrouted path, is 404 there;
//! - a route with a `{project}` segment needs the path's project to be the
//!   host's project on a project host (see [`ProjectPath`]).

use std::sync::Arc;

use axum::extract::Request;
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use liberty_core::{DatasetName, ProjectId};

use super::Scope;
use crate::error::{ApiError, NotFoundKind};
use crate::extract::{CheckedProject, ProjectPath, RawQuery};
use crate::host::HostTarget;
use crate::state::AppState;

/// `route` for `path` under the host rules of an endpoint of `scope`.
pub(crate) fn scoped(
    scope: Scope,
    path: &str,
    route: MethodRouter<Arc<AppState>>,
) -> MethodRouter<Arc<AppState>> {
    let route = if ProjectPath::in_route(path) {
        route.layer(from_fn(same_project))
    } else if path.starts_with("/{version}/collaboration/") {
        route.layer(from_fn(collaboration_project))
    } else {
        route
    };
    if scope == Scope::Cdn {
        route
    } else {
        route.layer(from_fn(off_cdn))
    }
}

/// Refuses (404) a request on the CDN host: it reaches only routes that are
/// not CDN endpoints. The layer runs before the project rule, so the CDN
/// host never sees a project error either.
async fn off_cdn(request: Request, next: Next) -> Response {
    match request.extensions().get::<HostTarget>() {
        Some(HostTarget::Cdn) => ApiError::NotFound(NotFoundKind::Route).into_response(),
        // No host layer (a router built without it): the extractors that
        // need a host report it; this rule has nothing to refuse.
        Some(HostTarget::Project(_) | HostTarget::Global) | None => next.run(request).await,
    }
}

/// Refuses (404 `SIO-404-PNF`) a request whose path project is not its
/// host's project; passes every other request through with the
/// [`CheckedProject`] in its extensions, for the extractor to reuse.
async fn same_project(request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    match ProjectPath::check(&parts) {
        Ok(project) => {
            parts.extensions.insert(CheckedProject::from_rule(project));
            next.run(Request::from_parts(parts, body)).await
        }
        Err(refused) => refused.into_response(),
    }
}

/// On the global host, resolves the target project from
/// `resourceType=dataset&resourceId=<projectId>.<dataset>` before `auth_rules`
/// runs, caching [`CheckedProject`] so project robot tokens and project
/// memberships authenticate centrally against that project.
///
/// Project hosts already authenticate against their host project, and
/// `routes::collaboration::scope` enforces host-vs-`resourceId` equality.
async fn collaboration_project(request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    if matches!(
        parts.extensions.get::<HostTarget>(),
        Some(HostTarget::Global)
    ) && let Some(project) = parts.uri.query().and_then(collaboration_dataset_project)
    {
        parts
            .extensions
            .insert(CheckedProject::from_rule(ProjectPath(project)));
    }
    next.run(Request::from_parts(parts, body)).await
}

fn collaboration_dataset_project(query: &str) -> Option<ProjectId> {
    let RawQuery(pairs) = RawQuery::parse(query);
    let mut resource_type: Option<&str> = None;
    let mut resource_id: Option<&str> = None;
    for (name, value) in &pairs {
        match name.as_str() {
            "resourceType" => resource_type = Some(value.as_str()),
            "resourceId" => resource_id = Some(value.as_str()),
            _ => {}
        }
    }
    if resource_type != Some("dataset") {
        return None;
    }
    let (proj_raw, ds_raw) = resource_id?.split_once('.')?;
    // Malformed ids fall through so the handler returns its 400 Boom error.
    let Ok(project) = proj_raw.parse::<ProjectId>() else {
        return None;
    };
    let Ok(_dataset) = ds_raw.parse::<DatasetName>() else {
        return None;
    };
    Some(project)
}

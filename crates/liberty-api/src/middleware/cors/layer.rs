//! The CORS middleware: [`decide`] once per request that carries an
//! `Origin` (none: no work), then `tower-http`'s `CorsLayer` answers from
//! that verdict, and preflights get Sanity's 204.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_REQUEST_METHOD, ORIGIN,
};
use http::request::Parts;
use http::{HeaderName, HeaderValue, Method, StatusCode};
use liberty_manage::cors::CorsDecision;
use tower_http::cors::{AllowCredentials, AllowHeaders, AllowMethods, AllowOrigin, CorsLayer};

use super::{CorsPolicy, ProjectOrigins, decide};
use crate::host::HostTarget;

/// The request's verdict, for the `CorsLayer` predicates.
#[derive(Debug, Clone, Copy)]
struct Verdict(CorsDecision);

/// What the deciding middleware reads.
type Deciders = (Arc<CorsPolicy>, ProjectOrigins);

/// Wraps `router` so preflights are answered before routing. Must sit
/// inside the host middleware, which provides the [`HostTarget`].
///
/// Headers and methods are mirrored for allowed origins: a wildcard is
/// illegal together with credentials, and mirroring covers
/// `authorization`, `content-type`, `last-event-id` and every `x-sanity-*`
/// header. A disallowed origin gets no CORS header at all; an origin
/// allowed without credentials gets no `Access-Control-Allow-Credentials`.
///
/// **Security (human review):** CORS only decides whether the browser
/// shows the response; a disallowed origin's simple request still runs.
/// That is safe because no credential is ambient: auth reads the
/// `Authorization` header only, never cookies (guarded by
/// `tests/it/control/auth.rs::auth_never_reads_cookies`).
pub(crate) fn apply<S>(
    router: Router<S>,
    policy: Arc<CorsPolicy>,
    origins: ProjectOrigins,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let origin = AllowOrigin::predicate(|_: &HeaderValue, parts: &Parts| {
        matches!(verdict(parts), Some(CorsDecision::Allow { .. }))
    });
    let credentials = AllowCredentials::predicate(|_: &HeaderValue, parts: &Parts| {
        matches!(
            verdict(parts),
            Some(CorsDecision::Allow { credentials: true })
        )
    });
    let cors = CorsLayer::new()
        .allow_origin(origin)
        .allow_methods(AllowMethods::mirror_request())
        .allow_headers(AllowHeaders::mirror_request())
        .allow_credentials(credentials);
    router
        .layer(cors)
        .layer(from_fn_with_state((policy, origins), decide_and_finish))
}

fn verdict(parts: &Parts) -> Option<CorsDecision> {
    parts
        .extensions
        .get::<Verdict>()
        .map(|Verdict(decision)| *decision)
}

/// The headers `CorsLayer` mirrors whatever the origin; meaningless (and
/// dropped) without `access-control-allow-origin`.
const MIRRORED: [HeaderName; 2] = [ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_HEADERS];

/// Decides the request's `Origin` for the `CorsLayer` inside; answers
/// preflights with 204 as Sanity's API does (`CorsLayer` sends 200), and
/// drops the mirrored headers from responses to disallowed origins.
async fn decide_and_finish(
    State((policy, origins)): State<Deciders>,
    request: Request,
    next: Next,
) -> Response {
    // The body is moved, not borrowed, across the await: it is not `Sync`.
    let (mut parts, body) = request.into_parts();
    if let Some(origin) = parts.headers.get(ORIGIN) {
        let target = parts.extensions.get::<HostTarget>();
        let decision = decide(&policy, &origins, origin, target).await;
        parts.extensions.insert(Verdict(decision));
    }
    let request = Request::from_parts(parts, body);
    let is_preflight = request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(ACCESS_CONTROL_REQUEST_METHOD);
    let mut response = next.run(request).await;
    if is_preflight && response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::NO_CONTENT;
    }
    if !response.headers().contains_key(ACCESS_CONTROL_ALLOW_ORIGIN) {
        for name in MIRRORED {
            response.headers_mut().remove(name);
        }
    }
    response
}

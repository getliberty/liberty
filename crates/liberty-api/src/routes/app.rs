//! The application router: the registered endpoints, the 501 fallback and
//! the middleware stack.

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::middleware::from_fn_with_state;
use axum::routing::any;
use http::Uri;
use http::uri::PathAndQuery;
use tower::ServiceBuilder;

use crate::admission::result_memory::ResultMemory;
use crate::framework::{Scope, not_implemented, scoped};
use crate::middleware::{bounds, cors, host, trace};
use crate::routes::registry;
use crate::state::AppState;

/// Builds the server's router.
///
/// Middleware, outermost first: leading-slash normalization (collapses
/// leading `//...` to `/` before routing, matching Sanity's edge proxy for
/// `@sanity/migrate`), request id, trace span and HTTP request duration,
/// host resolution (rejects unknown hosts, provides `HostTarget`), CORS (so
/// every answer below carries its headers), the tenant instruments (they
/// need the host's project, and must see the bounds' 503 and 504 but not a
/// preflight), resource bounds (load shedding, timeout, listener and query
/// slots; provides `RequestBudget`). Body limits and gzip are per
/// endpoint (`registry`).
///
/// [`serve`](crate::serve) puts each connection's facts into every
/// request's extensions before the router sees it: the client's `Peer`
/// (per-address limits) and the `ConnectionScheme` (`/auth/providers`
/// builds its URL with it). A router driven another way gets neither; the
/// routes that need them answer an internal error naming the missing
/// layer.
pub fn router(state: AppState) -> Router {
    let state = Arc::new(state);
    // Each endpoint applies its own body limit (`registry`); the 501
    // fallback reads no body, and keeps the host rules (404 on the CDN).
    let fallback = any(|request: Request| not_implemented(Scope::Unscoped, request));
    let routes = registry::endpoints(&state).fallback(scoped(Scope::Unscoped, "", fallback));
    let results = ResultMemory::new(state.query_slots, state.query_limits.memory.output)
        .with_staging(state.admission.store_slots.capacity());
    let routes = bounds::apply(routes, &state.limits, state.admission.clone(), results);
    let routes = trace::tenants(routes, &state);
    let routes = cors::apply(routes, Arc::clone(&state.cors), state.cors_origins.clone());
    let routes = routes.layer(from_fn_with_state(Arc::clone(&state), host::resolve_host));
    let routes = trace::apply(routes, &state.telemetry).with_state(state);
    Router::new().fallback_service(
        ServiceBuilder::new()
            .map_request(normalize_leading_slashes)
            .service(routes),
    )
}

/// Collapses leading repeated slashes (`//...` -> `/`) in the request URI
/// before Axum route matching while preserving scheme, authority, internal
/// path segments, and raw query verbatim.
///
/// Upstream `@sanity/migrate` constructs `https://<host>//v<ver>/data/...`
/// with a leading double slash; Sanity's edge proxy collapses it. Fast path
/// (`!path.starts_with("//")`) performs zero allocations.
fn normalize_leading_slashes(mut request: Request) -> Request {
    if let Some(normalized) = normalize_uri(request.uri()) {
        *request.uri_mut() = normalized;
    }
    request
}

fn normalize_uri(uri: &Uri) -> Option<Uri> {
    let path = uri.path();
    if !path.starts_with("//") {
        return None;
    }
    let trimmed = path.trim_start_matches('/');
    let rewritten = match uri.query() {
        Some(query) => format!("/{trimmed}?{query}"),
        None => format!("/{trimmed}"),
    };
    let path_and_query = match rewritten.parse::<PathAndQuery>() {
        Ok(parsed) => parsed,
        Err(error) => {
            tracing::warn!(
                %error,
                path_len = path.len(),
                "could not parse normalized request URI path"
            );
            return None;
        }
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(path_and_query);
    match Uri::from_parts(parts) {
        Ok(normalized) => Some(normalized),
        Err(error) => {
            tracing::warn!(
                %error,
                path_len = path.len(),
                "could not rebuild normalized request URI"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use http::Uri;

    use super::normalize_uri;

    #[test]
    fn leading_slash_normalization_collapses_only_leading_slashes_and_preserves_parts() {
        let single: Uri = "/v2024-01-29/data/export/prod?types=article"
            .parse()
            .unwrap();
        assert_eq!(normalize_uri(&single), None);

        let internal: Uri = "/v2024-01-29/data//export/prod".parse().unwrap();
        assert_eq!(normalize_uri(&internal), None);

        let double: Uri = "//v2024-01-29/data/export/prod?types=article&tag=sanity.cli"
            .parse()
            .unwrap();
        assert_eq!(
            normalize_uri(&double).unwrap().to_string(),
            "/v2024-01-29/data/export/prod?types=article&tag=sanity.cli"
        );

        let triple_with_internal: Uri = "///v2024-01-29/data//export/prod?a=1%2F2".parse().unwrap();
        assert_eq!(
            normalize_uri(&triple_with_internal).unwrap().to_string(),
            "/v2024-01-29/data//export/prod?a=1%2F2"
        );

        let absolute: Uri =
            "https://proj.example.test//v2024-01-29/data/mutate/prod?returnIds=true"
                .parse()
                .unwrap();
        assert_eq!(
            normalize_uri(&absolute).unwrap().to_string(),
            "https://proj.example.test/v2024-01-29/data/mutate/prod?returnIds=true"
        );

        let slashes_only: Uri = "///".parse().unwrap();
        assert_eq!(normalize_uri(&slashes_only).unwrap().to_string(), "/");
    }
}

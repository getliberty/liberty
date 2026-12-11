//! The one answer for endpoints Sanity has and Liberty does not yet, plus
//! 404 JSON Boom for methods explicitly unrouted on the hosted API.

use std::sync::Arc;

use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use http::{Method, StatusCode};

use super::endpoint::{MethodFallback, Scope};
use crate::error::{ApiError, NotFoundKind};
use crate::state::AppState;

/// `methods`, answering every other method with the shared 501 (not
/// axum's bare 405), so a method Sanity has and Liberty lacks reads like
/// any other missing endpoint.
pub(crate) fn or_not_implemented(
    methods: MethodRouter<Arc<AppState>>,
    scope: Scope,
) -> MethodRouter<Arc<AppState>> {
    apply_method_fallback(
        methods,
        scope,
        MethodFallback::NotImplemented { not_found: &[] },
    )
}

/// Applies `fallback` to `methods` for unhandled HTTP methods.
pub(crate) fn apply_method_fallback(
    methods: MethodRouter<Arc<AppState>>,
    scope: Scope,
    fallback: MethodFallback,
) -> MethodRouter<Arc<AppState>> {
    match fallback {
        MethodFallback::MethodNotAllowed => methods,
        MethodFallback::NotFoundOnly(not_found) => methods
            .fallback(move |request: Request| unhandled_method(scope, not_found, false, request)),
        MethodFallback::NotImplemented { not_found } => methods
            .fallback(move |request: Request| unhandled_method(scope, not_found, true, request)),
    }
}

async fn unhandled_method(
    scope: Scope,
    not_found_methods: &'static [Method],
    fallback_501: bool,
    request: Request,
) -> Response {
    let (mut parts, _body) = request.into_parts();
    if let Err(error) = scope.check(&mut parts).await {
        return error.into_response();
    }
    if not_found_methods.contains(&parts.method) {
        return ApiError::NotFound(NotFoundKind::Route).into_response();
    }
    if fallback_501 {
        return ApiError::NotImplemented {
            method: parts.method,
            path: parts.uri.path().to_owned(),
        }
        .into_response();
    }
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

/// Checks `scope` (so a bad version, dataset or host fails as it will on
/// the real endpoint), then answers a Sanity-shaped 501 naming the method
/// and path.
pub(crate) async fn not_implemented(scope: Scope, request: Request) -> ApiError {
    let (mut parts, _body) = request.into_parts();
    if let Err(error) = scope.check(&mut parts).await {
        return error;
    }
    ApiError::NotImplemented {
        method: parts.method,
        path: parts.uri.path().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::get;
    use http::{Method, StatusCode};

    use super::*;
    use crate::framework::{AuthNeed, EndpointSpec};

    #[test]
    fn method_fallback_builder_preserves_not_found_and_405_semantics() {
        let base = EndpointSpec::route("/x", Scope::Unscoped, AuthNeed::Public, || {
            get(|| async { StatusCode::OK })
        });
        assert_eq!(base.method_fallback, MethodFallback::MethodNotAllowed);
        assert_eq!(
            base.not_found_methods(&[Method::POST]).method_fallback,
            MethodFallback::NotFoundOnly(&[Method::POST])
        );
        assert_eq!(
            base.fallback_501().method_fallback,
            MethodFallback::NotImplemented { not_found: &[] }
        );
        assert_eq!(
            base.not_found_methods(&[Method::POST])
                .fallback_501()
                .method_fallback,
            MethodFallback::NotImplemented {
                not_found: &[Method::POST]
            }
        );
        assert_eq!(
            base.fallback_501()
                .not_found_methods(&[Method::POST])
                .method_fallback,
            MethodFallback::NotImplemented {
                not_found: &[Method::POST]
            }
        );
    }
}

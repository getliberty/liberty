//! Resolves the request's host ([`request_host`]) and its
//! `X-Sanity-Project-ID` once per request: unknown hosts are rejected,
//! known ones put their [`HostTarget`](crate::HostTarget) into the request
//! extensions. `/health` answers on any host, so probes can call it by IP
//! address.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;
use crate::host::{
    HostError, HostTarget, PROJECT_ID_HEADER, request_host, resolve_target, utf8_header,
};
use crate::routes::HEALTH_PATH;
use crate::state::AppState;

/// The host middleware. The target is not a request-span field: no
/// allowlisted attribute key names it (`liberty_core::telemetry`).
pub(crate) async fn resolve_host(
    State(state): State<Arc<AppState>>,
    mut request: Request,
    next: Next,
) -> Response {
    match target(&request, &state) {
        Ok(target) => {
            request.extensions_mut().insert(target);
            next.run(request).await
        }
        // `/health` answers on any host: an unresolved host is not its failure.
        Err(error) if request.uri().path() == HEALTH_PATH => {
            tracing::debug!(%error, "health check on an unresolved host");
            next.run(request).await
        }
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// The request's target. A header that is present but not UTF-8 is an
/// error (400), never treated as absent.
fn target(request: &Request, state: &AppState) -> Result<HostTarget, HostError> {
    let headers = request.headers();
    let host = request_host(headers, request.uri())?;
    let project = utf8_header(headers, PROJECT_ID_HEADER)?;
    resolve_target(host, project, &state.hosts)
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, HeaderValue, StatusCode};

    use super::*;

    #[test]
    fn a_non_utf8_project_header_is_an_error_not_absent() {
        let mut headers = HeaderMap::new();
        assert_eq!(utf8_header(&headers, PROJECT_ID_HEADER), Ok(None));
        headers.insert(PROJECT_ID_HEADER, HeaderValue::from_static("p1"));
        assert_eq!(utf8_header(&headers, PROJECT_ID_HEADER), Ok(Some("p1")));
        headers.insert(
            PROJECT_ID_HEADER,
            HeaderValue::from_bytes(b"p\xff").unwrap(),
        );
        let error = utf8_header(&headers, PROJECT_ID_HEADER).unwrap_err();
        assert!(matches!(
            error,
            HostError::NotUtf8 {
                header: PROJECT_ID_HEADER,
                ..
            }
        ));
        let error = ApiError::from(error);
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn a_host_conflict_is_a_bad_request() {
        let error = ApiError::from(HostError::Conflict);
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    }
}

//! Refuse other authorities, cross-origin requests and unbounded work
//! before reading the body. Responses, including errors, stay private.

use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, HOST, ORIGIN, X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use liberty_core::ClientAddress;

use tower_http::request_id::RequestId;

use super::Console;
use crate::admission::body_memory::{BodyMemory, BodyMemoryFull};
use crate::extract::caused_by;

/// Keep JSON errors opaque, including unknown password field names.
pub(super) fn rejected_json(error: &JsonRejection) -> StatusCode {
    if caused_by::<BodyMemoryFull>(error) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        error.status()
    }
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a HeaderValue> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn allowed(state: &Console, req: &Request) -> bool {
    let headers = req.headers();
    let host = state.host.as_str();
    let exact = |name: &str, value: &str| {
        single(headers, name).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(value.as_bytes()))
    };
    let authority = req.uri().authority();
    (authority.is_some() || headers.contains_key(HOST))
        && authority.is_none_or(|a| a == &state.host)
        && (!headers.contains_key(HOST) || exact(HOST.as_str(), host))
        && !headers.contains_key(AUTHORIZATION)
        && exact("sec-fetch-site", "same-origin")
        && exact("x-liberty-console", "1")
        && (exact(ORIGIN.as_str(), &state.origin)
            || (req.method() == Method::GET && !headers.contains_key(ORIGIN)))
}

pub(super) async fn guard(State(state): State<Arc<Console>>, req: Request, next: Next) -> Response {
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .cloned();
    let id = req.extensions().get::<RequestId>().cloned();
    let mut response = if !allowed(&state, &req) {
        StatusCode::FORBIDDEN.into_response()
    } else if let Ok(_permit) = state.slots.try_acquire() {
        let peer = req.extensions().get::<ClientAddress>().copied();
        let memory = BodyMemory::for_request(&state.bodies, peer);
        let req = req.map(|body| memory.meter(body));
        match tokio::time::timeout(state.timeout, next.run(req)).await {
            Ok(response) => response,
            Err(elapsed) => {
                tracing::debug!(%elapsed, "console request timed out");
                StatusCode::REQUEST_TIMEOUT.into_response()
            }
        }
    } else {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    };
    let status = response.status();
    if status.is_server_error() {
        let kind = response
            .extensions()
            .get::<super::commands::FailureKind>()
            .map_or_else(
                || crate::telemetry::Outcome::of(status).as_str(),
                |failure| failure.0,
            );
        tracing::error!(
            http.route = route.as_ref().map(axum::extract::MatchedPath::as_str),
            http.response.status_code = i64::from(status.as_u16()),
            liberty.request.id = id.as_ref().map(|value| crate::telemetry::request_id::recorded(value.header_value())),
            error.type = kind,
            "console request failed"
        );
    }
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
    );
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

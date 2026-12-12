//! Request ids, the request span and the request instruments.
//!
//! Every request gets an `x-request-id` (kept when the client sent one,
//! else a new UUID), echoed on the response and recorded on its span. The
//! span is the HTTP server span of the semantic conventions: exported as
//! `{method} {http.route}` (`otel.name`) of kind server (`otel.kind`),
//! with `http.request.method`, `http.route`, `url.path`, `url.scheme`,
//! `http.response.status_code` and an error status on a server error
//! (`otel.status_code`). Its other field names are attribute keys of the
//! allowlist; the `otel.*` ones are read by the exporter, never exported
//! (`liberty_core::telemetry::SPAN_CONTROL_FIELDS`); the id follows
//! `telemetry::request_id`'s rule.
//!
//! The span is at `info` only when traces are exported, else at `debug`
//! ([`RequestSpans`]): two call sites chosen once here, so with the
//! default filter a request creates no span at all.
//!
//! The span records the route template (`/{version}/data/doc/{dataset}/{ids}`),
//! as `http.route` and as `url.path`, never the raw path or the query: a
//! path segment can be a secret (the dev login's, security review R5
//! round 2, N2), and GROQ text travels in the query. A request that
//! matches no route records no route. Every layer here, like every
//! `Router::layer`, runs after routing, so axum's `MatchedPath` is there.
//!
//! When telemetry records, this module also adds the request instruments
//! (`telemetry::request`): `record_http` beside the span, and
//! `record_tenant` around the admission bounds ([`tenants`]).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{MatchedPath, Request};
use axum::middleware::from_fn_with_state;
use axum::response::Response;
use http::HeaderName;
use tower::ServiceBuilder;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::{DefaultOnResponse, OnResponse as _, TraceLayer};
use tracing::{Level, Span};

use crate::serve::transport::ConnectionScheme;
use crate::state::AppState;
use crate::telemetry::request::{HttpRecording, method_name, record_http, record_tenant};
use crate::telemetry::{Outcome, RequestSpans, Telemetry, request_id};

/// The request id header.
const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// The request span at `$level`, a constant: each expansion is its own
/// call site with its own cached interest. Field values are evaluated only
/// when the span is enabled.
macro_rules! request_span {
    ($level:expr, $request:expr) => {{
        let route = $request
            .extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str);
        let method = method_name($request.method());
        tracing::span!(
            $level,
            "request",
            otel.name = %SpanName { method, route },
            otel.kind = "server",
            otel.status_code = tracing::field::Empty,
            http.request.method = method,
            http.route = route,
            url.path = route,
            url.scheme = $request
                .extensions()
                .get::<ConnectionScheme>()
                .map(|scheme| scheme.0.as_str()),
            http.response.status_code = tracing::field::Empty,
            liberty.request.id = $request
                .headers()
                .get(&REQUEST_ID)
                .map(request_id::recorded),
        )
    }};
}

/// Wraps `router` (outermost) with request ids, the request span at the
/// level the listener's telemetry asks for (continuing the caller's trace
/// through its propagation) and, when telemetry records,
/// `http.server.request.duration`.
pub(crate) fn apply<S>(router: Router<S>, telemetry: &Telemetry) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let propagation = Arc::clone(telemetry.propagation());
    let level = telemetry.request_spans();
    let trace = TraceLayer::new_for_http()
        .make_span_with(move |request: &Request| {
            let span = match level {
                RequestSpans::Info => request_span!(Level::INFO, request),
                RequestSpans::Debug => request_span!(Level::DEBUG, request),
            };
            propagation.continue_trace(request.headers(), &span);
            span
        })
        .on_response(record_status);
    let router = if telemetry.records() {
        router.layer(from_fn_with_state(
            Arc::new(HttpRecording::from(telemetry)),
            record_http,
        ))
    } else {
        router
    };
    router.layer(
        ServiceBuilder::new()
            .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
            .layer(trace)
            .layer(PropagateRequestIdLayer::new(REQUEST_ID)),
    )
}

/// Browser clients cannot choose identifiers carried into Console telemetry.
pub(crate) fn isolated(router: Router, telemetry: &Telemetry) -> Router {
    apply(router, telemetry).layer(axum::middleware::map_request(
        async |mut request: Request| {
            let headers = request.headers_mut();
            headers.remove(REQUEST_ID);
            headers.remove("traceparent");
            headers.remove("tracestate");
            request
        },
    ))
}

/// Wraps `router` (the admission bounds and everything inside them) with
/// the tenant instruments, when `state`'s telemetry records. Apply it
/// inside host resolution, which names the project, and inside CORS, which
/// answers preflights that must not count.
pub(crate) fn tenants<S>(router: Router<S>, state: &Arc<AppState>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    if state.telemetry.records() {
        router.layer(from_fn_with_state(Arc::clone(state), record_tenant))
    } else {
        router
    }
}

/// Records the status on the request span (an error status for a server
/// error), then logs the response as before.
fn record_status(response: &Response, latency: Duration, span: &Span) {
    let status = response.status();
    // As an integer attribute: `u16` would be recorded as text.
    span.record("http.response.status_code", i64::from(status.as_u16()));
    if Outcome::of(status).is_server_error() {
        span.record("otel.status_code", "error");
    }
    DefaultOnResponse::new()
        .level(Level::INFO)
        .on_response(response, latency, span);
}

/// The exported span name (HTTP semconv): `{method} {route}`, the method
/// alone without a route, and `HTTP` for a method outside the standard
/// set.
struct SpanName<'a> {
    method: &'static str,
    route: Option<&'a str>,
}

impl fmt::Display for SpanName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let method = match self.method {
            "_OTHER" => "HTTP",
            method => method,
        };
        match self.route {
            Some(route) => write!(f, "{method} {route}"),
            None => f.write_str(method),
        }
    }
}

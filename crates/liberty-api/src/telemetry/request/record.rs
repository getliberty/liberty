//! The two request middlewares: [`record_http`] and [`record_tenant`]
//! (what each records: the parent module).

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::{HeaderMap, Method, header};
use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_core::{DatasetName, ProjectId};
use tokio::time::Instant;

use super::outcome::Outcome;
use super::route::RouteFacts;
use crate::host::HostTarget;
use crate::routes::EndpointFamily;
use crate::serve::transport::ConnectionScheme;
use crate::state::AppState;
use crate::telemetry::{
    Attribute, AttributeValue, Completion, RecordedSteps, RefusedBy, Telemetry, TenantAttribution,
    record_refusal, record_tenant_steps,
};

/// Shared by the content and Console listeners. Neither the tenant table
/// nor a complete content-server state is needed for HTTP instruments.
pub(crate) struct HttpRecording {
    active: Arc<super::ActiveRequests>,
    recorder: Arc<dyn crate::telemetry::Recorder>,
}

impl From<&Telemetry> for HttpRecording {
    fn from(telemetry: &Telemetry) -> Self {
        Self {
            active: Arc::clone(telemetry.active_requests()),
            recorder: telemetry.shared_recorder(),
        }
    }
}

/// Records the HTTP server instruments for the request `next` answers:
/// `http.server.request.duration`, the request and response body sizes
/// when known, and `http.server.active_requests` while it runs.
pub(crate) async fn record_http(
    State(state): State<Arc<HttpRecording>>,
    request: Request,
    next: Next,
) -> Response {
    let method = method_attribute(request.method());
    let route = RouteFacts::of(&request)
        .map(|route| route.template)
        .or_else(|| crate::console::matched_route(&request))
        .map(Attribute::route);
    let request_bytes = content_length(request.headers());
    let scheme = request.extensions().get::<ConnectionScheme>();
    let active = state
        .active
        .enter(request.method(), scheme.map(|scheme| &scheme.0));
    let started = Instant::now();
    let response = next.run(request).await;
    let seconds = started.elapsed().as_secs_f64();
    drop(active);
    let status = Attribute::status_code(response.status());
    let error = Outcome::of(response.status()).error_type();
    // HTTP semconv: no route for an unrouted request, no `error.type`
    // unless the server failed it.
    let attributes = [Some(method), route, Some(status), error];
    let mut buffer = [method; 4];
    let mut len = 0;
    for attribute in attributes.into_iter().flatten() {
        buffer[len] = attribute;
        len += 1;
    }
    let attributes = &buffer[..len];
    let recorder = state.recorder.as_ref();
    recorder.record(Histogram::HttpServerRequestDuration, seconds, attributes);
    if let Some(bytes) = request_bytes {
        recorder.record(Histogram::HttpServerRequestBodySize, bytes, attributes);
    }
    if let Some(bytes) = response_length(&response) {
        recorder.record(Histogram::HttpServerResponseBodySize, bytes, attributes);
    }
    if let Some(&RefusedBy(gate)) = response.extensions().get::<RefusedBy>() {
        record_refusal(recorder, gate);
    }
    response
}

/// A request body's size from its `Content-Length`, when it has a valid one.
fn content_length(headers: &HeaderMap) -> Option<f64> {
    let value = headers.get(header::CONTENT_LENGTH)?.to_str().ok()?;
    #[expect(clippy::cast_precision_loss, reason = "a size, exact below 2^53 bytes")]
    value.parse::<u64>().ok().map(|bytes| bytes as f64)
}

/// A response body's size when it is known before it is sent: the body's
/// exact size hint (a buffered body), never a stream's.
fn response_length(response: &Response) -> Option<f64> {
    use axum::body::HttpBody as _;

    #[expect(clippy::cast_precision_loss, reason = "a size, exact below 2^53 bytes")]
    response
        .body()
        .size_hint()
        .exact()
        .map(|bytes| bytes as f64)
}

/// Records the `liberty.tenant.*` request instruments for the request
/// `next` answers, when it is routed and names a project.
pub(crate) async fn record_tenant(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(tenant) = TenantRequest::of(&request, &state.telemetry) else {
        return next.run(request).await;
    };
    let started = Instant::now();
    let mut response = next.run(request).await;
    let seconds = started.elapsed().as_secs_f64();
    let telemetry = &state.telemetry;
    let status = response.status();
    let [project, dataset] = tenant
        .pair
        .attribution(telemetry, Completion::of(&response))
        .attributes();
    let family = Attribute {
        key: AttributeKey::LibertyEndpointFamily,
        value: AttributeValue::Static(tenant.family.as_str()),
    };
    let outcome = Outcome::of(status).attribute();
    let recorder = telemetry.recorder();
    recorder.add(
        Counter::TenantRequests,
        1,
        &[project, dataset, family, outcome],
    );
    recorder.record(
        Histogram::TenantRequestDuration,
        seconds,
        &[project, dataset],
    );
    if let Some(&RecordedSteps(steps)) = response.extensions().get::<RecordedSteps>() {
        record_tenant_steps(recorder, steps, [project, dataset]);
    }
    response.extensions_mut().insert(super::ResponseUsage::new(
        telemetry.shared_recorder(),
        [project, dataset],
    ));
    response
}

/// The standard methods `http.request.method` names (HTTP semconv); any
/// other is `_OTHER`.
pub(super) const KNOWN_METHODS: [Method; 9] = [
    Method::GET,
    Method::HEAD,
    Method::POST,
    Method::PUT,
    Method::DELETE,
    Method::CONNECT,
    Method::OPTIONS,
    Method::TRACE,
    Method::PATCH,
];

/// `http.request.method` (HTTP semconv): a standard method by name, any
/// other as `_OTHER`, so the value set is closed.
pub(crate) fn method_name(method: &Method) -> &'static str {
    KNOWN_METHODS
        .iter()
        .find(|known| *known == method)
        .map_or("_OTHER", |known| known.as_str())
}

fn method_attribute(method: &Method) -> Attribute {
    Attribute {
        key: AttributeKey::HttpRequestMethod,
        value: AttributeValue::Static(method_name(method)),
    }
}

/// A request on a tenant, as the tenant rule knows it before the response.
struct TenantRequest {
    family: EndpointFamily,
    pair: Pair,
}

/// The request's (project, dataset) pair before the response.
enum Pair {
    /// Admitted: named whatever the response.
    Admitted(TenantAttribution),
    /// Not admitted, with valid names: admitted if the response proves it
    /// and there is room.
    Candidate {
        project: ProjectId,
        dataset: Option<DatasetName>,
    },
    /// Not admitted, and a name is not valid: it can never be.
    Unresolved,
}

impl TenantRequest {
    /// The tenant of `request`; `None` when it matched no route or names
    /// no project. `O(path length)`; allocates only for a [`Pair::Candidate`].
    fn of(request: &Request, telemetry: &Telemetry) -> Option<Self> {
        let route = RouteFacts::of(request)?;
        let path = request.uri().path();
        let project = match route.project(path) {
            Some(project) => project,
            None => match request.extensions().get::<HostTarget>()? {
                HostTarget::Project(project) => project.as_str(),
                HostTarget::Global | HostTarget::Cdn => return None,
            },
        };
        let dataset = route.dataset(path);
        let pair = match telemetry.admitted(project, dataset) {
            Some(admitted) => Pair::Admitted(admitted),
            None => Pair::candidate(project, dataset),
        };
        Some(Self {
            family: route.family,
            pair,
        })
    }
}

impl Pair {
    /// A candidate of the names `project` and `dataset` as sent; a name
    /// that does not parse can never have been admitted, nor be.
    fn candidate(project: &str, dataset: Option<&str>) -> Self {
        let project = project.parse::<ProjectId>();
        let dataset = dataset.map(str::parse::<DatasetName>).transpose();
        match (project, dataset) {
            (Ok(project), Ok(dataset)) => Self::Candidate { project, dataset },
            // A name that breaks its rule: the handler answers the error;
            // the tenant rule only learns it names no admissible pair.
            (Err(_invalid), _) => Self::Unresolved,
            (_, Err(_invalid)) => Self::Unresolved,
        }
    }

    /// The attribution of the request, given how it completed.
    fn attribution(self, telemetry: &Telemetry, completion: Completion) -> TenantAttribution {
        match self {
            Self::Admitted(admitted) => admitted,
            Self::Candidate { project, dataset } => {
                telemetry.tenant(&project, dataset.as_ref(), completion)
            }
            Self::Unresolved => TenantAttribution::Unresolved,
        }
    }
}

/// The exact outcome labels counted as server failures in project telemetry.
pub fn server_error_outcomes() -> impl Iterator<Item = &'static str> {
    Outcome::SERVER_ERRORS.into_iter().map(Outcome::as_str)
}

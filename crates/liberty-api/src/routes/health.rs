//! `GET /health`: liveness, on any host (load balancers and probes call it
//! by IP address).

use std::sync::Arc;

use axum::Json;
use axum::routing::{MethodRouter, get};
use serde::Serialize;

use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The health check path; the host middleware lets it through on any host.
pub(crate) const HEALTH_PATH: &str = "/health";

/// The health endpoint.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[EndpointSpec::route(
    HEALTH_PATH,
    Scope::Unscoped,
    AuthNeed::Public,
    route,
)];

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

fn route() -> MethodRouter<Arc<AppState>> {
    get(|| async { Json(Health { status: "ok" }) })
}

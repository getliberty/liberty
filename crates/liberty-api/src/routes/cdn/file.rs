//! `GET /files/{project}/{dataset}/{file}`: a file as stored (`dl` makes
//! it a download).

use std::sync::Arc;

use axum::routing::{MethodRouter, get};

use super::response::serve;
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The file endpoint.
pub(super) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/files/{project}/{dataset}/{*file}",
    Scope::Cdn,
    AuthNeed::ReadAccess,
    route,
);

fn route() -> MethodRouter<Arc<AppState>> {
    get(serve)
}

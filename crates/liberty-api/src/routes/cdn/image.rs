//! `GET /images/{project}/{dataset}/{file}`: an image, as stored or
//! transformed by its query parameters.

use std::sync::Arc;

use axum::routing::{MethodRouter, get};

use super::response::serve;
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The image endpoint.
pub(super) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/images/{project}/{dataset}/{*file}",
    Scope::Cdn,
    AuthNeed::ReadAccess,
    route,
);

fn route() -> MethodRouter<Arc<AppState>> {
    get(serve)
}

//! The assets endpoint family's table: image and file uploads. The body
//! is streamed by the handler, which enforces the upload limits itself
//! ([`BodyLimit::Upload`]).

use std::sync::Arc;

use axum::routing::{MethodRouter, post};

use super::upload::upload;
use crate::framework::{AuthNeed, BodyLimit, EndpointSpec, Scope};
use crate::state::AppState;

/// The assets endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[EndpointSpec::route(
    "/{version}/assets/{kind}/{dataset}",
    Scope::Dataset,
    AuthNeed::Write,
    route,
)
.fallback_501()
.with_body(BodyLimit::Upload)];

/// Only `POST`: every other method answers the shared 501, as before the
/// endpoint was served.
fn route() -> MethodRouter<Arc<AppState>> {
    post(upload)
}

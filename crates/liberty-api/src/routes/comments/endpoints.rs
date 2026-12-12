//! The comments endpoint family.

use super::setup;
use crate::framework::{AuthNeed, EndpointSpec, Scope};

/// The comments endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[EndpointSpec::route(
    "/{version}/comments/{dataset}/setup",
    Scope::Dataset,
    AuthNeed::Write,
    setup::route,
)
.fallback_501()];

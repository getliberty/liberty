//! The project a request addresses through its host name.

use http::request::Parts;
use liberty_core::ProjectId;

use crate::error::{ApiError, RequiredExtension};
use crate::extract::from_parts_extractor;
use crate::host::HostTarget;

/// A resolved host, including global and CDN requests. A missing host
/// middleware layer is a wiring error, never a global request.
pub(crate) struct Host(pub HostTarget);

impl Host {
    pub(crate) fn from_parts(parts: &Parts) -> Result<&HostTarget, ApiError> {
        parts
            .extensions
            .get::<HostTarget>()
            .ok_or_else(|| ApiError::missing_layer("Host", RequiredExtension::Host))
    }
}

from_parts_extractor!(Host, |parts| Self::from_parts(parts).cloned().map(Self));

/// The project of a `<projectId>.<apiHost>` request. Rejects requests on
/// the global host with [`ApiError::ProjectRequired`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectHost(pub ProjectId);

impl ProjectHost {
    pub(super) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        Host::from_parts(parts).and_then(|host| {
            host.project()
                .cloned()
                .map(Self)
                .ok_or(ApiError::ProjectRequired)
        })
    }
}

from_parts_extractor!(ProjectHost, Self::from_parts);

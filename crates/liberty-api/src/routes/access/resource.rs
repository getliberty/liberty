//! The `{resourceType}/{resourceId}` an access route names.

use http::request::Parts;
use liberty_core::ProjectId;
use liberty_manage::permissions::Tenant;

use crate::error::{ApiError, NotFoundKind};
use crate::extract::from_parts_extractor;
use crate::extract::{param, validation};

/// The organization or project an access route names.
pub(super) struct ResourcePath(pub(super) Tenant);

from_parts_extractor!(ResourcePath, Self::parse);

impl ResourcePath {
    /// The project the path names; an organization is 404 (no route of
    /// this family serves one).
    pub(super) fn project(self) -> Result<ProjectId, ApiError> {
        match self.0 {
            Tenant::Project(project) => Ok(project),
            Tenant::Organization(_) => Err(ApiError::NotFound(NotFoundKind::Route)),
        }
    }

    fn parse(parts: &Parts) -> Result<Self, ApiError> {
        fn invalid(error: impl std::fmt::Display) -> ApiError {
            validation(format!("invalid resourceId: {error}"))
        }
        let kind = param(parts, "resourceType")?;
        let id = param(parts, "resourceId")?;
        let tenant = match kind.as_str() {
            "organization" => Tenant::Organization(id.parse().map_err(invalid)?),
            "project" => Tenant::Project(id.parse().map_err(invalid)?),
            _ => {
                return Err(validation(
                    "resourceType must be organization or project".to_owned(),
                ));
            }
        };
        Ok(Self(tenant))
    }
}

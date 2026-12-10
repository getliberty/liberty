//! The tenant a command acts on, from its input. The pipeline resolves it
//! against the principal's scope: a target outside it is `NotFound`, the
//! same as a missing one.

use std::fmt;

use liberty_core::{DatasetScope, OrganizationId, ProjectId};
use serde::{Serialize, Serializer};

/// What a command acts on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    /// The instance: organization create, keys, the audit log, and lists
    /// filtered to the principal's scope.
    Instance,
    /// One organization.
    Organization(OrganizationId),
    /// One project.
    Project(ProjectId),
    /// One dataset of a project.
    Dataset(DatasetScope),
}

impl fmt::Display for Target {
    /// The target's id: `instance`, an organization or project id, or
    /// `<project>/<dataset>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Instance => f.write_str("instance"),
            Self::Organization(organization) => organization.fmt(f),
            Self::Project(project) => project.fmt(f),
            Self::Dataset(scope) => write!(f, "{}/{}", scope.project, scope.dataset),
        }
    }
}

impl Serialize for Target {
    /// Its id, as [`Display`](fmt::Display) spells it.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

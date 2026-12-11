//! Combined `(project, dataset)` extractors producing [`DatasetScope`]
//! directly from the request head (either from the host project or the
//! `{project}` path segment).

use http::request::Parts;
use liberty_core::DatasetScope;

use super::path_segment::{DatasetName, ProjectPath};
use super::project_host::ProjectHost;
use crate::error::ApiError;
use crate::extract::from_parts_extractor;

/// A [`DatasetScope`] whose project comes from the request host
/// (`<project>.<apiHost>`) and whose dataset comes from `{dataset}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostDataset(pub DatasetScope);

impl HostDataset {
    pub(crate) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        let ProjectHost(project) = ProjectHost::from_parts(parts)?;
        let DatasetName(dataset) = DatasetName::from_parts(parts)?;
        Ok(Self(DatasetScope { project, dataset }))
    }
}

from_parts_extractor!(HostDataset, Self::from_parts);

/// A [`DatasetScope`] whose project comes from `{project}` in the route path
/// (already checked against any project host) and whose dataset comes from
/// `{dataset}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathDataset(pub DatasetScope);

impl PathDataset {
    pub(crate) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        let ProjectPath(project) = ProjectPath::from_parts(parts)?;
        let DatasetName(dataset) = DatasetName::from_parts(parts)?;
        Ok(Self(DatasetScope { project, dataset }))
    }
}

from_parts_extractor!(PathDataset, Self::from_parts);

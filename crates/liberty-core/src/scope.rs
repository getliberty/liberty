//! The tenant scope every store operation runs in.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::id::{DatasetName, ProjectId};

/// One dataset of one project. Every store method takes a scope, so an
/// unscoped read or write cannot be expressed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DatasetScope {
    /// The project that owns the dataset.
    pub project: ProjectId,
    /// The dataset within the project.
    pub dataset: DatasetName,
}

impl fmt::Display for DatasetScope {
    /// `<project>.<dataset>`, Sanity's resource id for a dataset.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.project, self.dataset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_as_the_dataset_resource_id() {
        let scope = DatasetScope {
            project: "e2eproj1".parse().unwrap(),
            dataset: "e2e".parse().unwrap(),
        };
        assert_eq!(scope.to_string(), "e2eproj1.e2e");
    }
}

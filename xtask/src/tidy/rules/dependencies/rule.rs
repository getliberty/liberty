//! `dependencies`: the crate DAG, I/O-free crates, gated features,
//! workspace-inherited dependencies and lints, over the model's cargo
//! metadata and manifests.

use super::edges::check_dependency_rule;
use super::manifest::check_workspace_deps;
use crate::tidy::Finding;
use crate::tidy::model::Model;
use crate::tidy::rules::{Reach, Requires, TidyRule};

/// `dependencies`.
pub(crate) struct Dependencies;

impl TidyRule for Dependencies {
    fn id(&self) -> &'static str {
        "dependencies"
    }

    fn reach(&self) -> Reach {
        Reach::Workspace
    }

    fn description(&self) -> &'static str {
        "dependencies follow the allowed-deps DAG and come from [workspace.dependencies]; members inherit the workspace lints"
    }

    fn requires(&self) -> Requires {
        Requires::CargoMetadata
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let cargo = model.cargo()?;
        let mut findings = check_dependency_rule(&cargo.metadata);
        findings.extend(check_workspace_deps(&cargo.metadata, &cargo.manifests));
        Ok(findings)
    }
}

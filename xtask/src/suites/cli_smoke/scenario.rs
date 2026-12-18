//! Strongly typed TOML scenario definitions (`conformance/cli-smoke/data.toml`),
//! validation and template variable expansion.

use std::collections::BTreeSet;

use anyhow::{Context as _, ensure};
use camino::Utf8Path;
use liberty_core::{DatasetName, ProjectId};
use serde::{Deserialize, Serialize};

use super::SUITE_ID;
use super::capture::{self, Capture};
use super::check::{Check, validate_check};
use crate::devenv::Identity;
use crate::harness::Catalog;
use crate::report::{CaseId, SuiteId};

/// Where the `cli-smoke` scenario data lives, relative to the workspace root.
pub(super) const SCENARIOS_PATH: &str = "conformance/cli-smoke/data.toml";

/// The root of `conformance/cli-smoke/data.toml`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScenarioFile {
    pub(super) scenario: Vec<Scenario>,
}

/// Scenarios with different credentials run against separate databases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Profile {
    #[default]
    DevToken,
    MemberSession,
    DeveloperSession,
    /// A project administrator who also administers the default
    /// organization: what `projects create` needs.
    OrganizationAdminSession,
}

/// One end-to-end CLI workflow made of sequential steps.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scenario {
    pub(super) id: String,
    pub(super) description: String,
    #[serde(default)]
    pub(super) authentication: Profile,
    #[serde(default)]
    pub(super) datasets: Vec<DatasetName>,
    #[serde(default)]
    pub(super) workspaces: Vec<StudioWorkspace>,
    pub(super) step: Vec<Step>,
}

/// A named Studio workspace. Workspaces may share a dataset.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StudioWorkspace {
    name: String,
    dataset: DatasetName,
}

/// A standalone argument naming the step's temporary NDJSON input.
pub(super) const DOCUMENTS: &str = "{{documents}}";

/// One CLI invocation and its assertions.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub(super) id: String,
    pub(super) args: Vec<String>,
    pub(super) exit: ExpectExit,
    #[serde(default)]
    pub(super) documents: Vec<serde_json::Map<String, serde_json::Value>>,
    #[serde(default)]
    pub(super) check: Vec<Check>,
    /// Values its JSON stdout yields for later steps (`capture`).
    #[serde(default)]
    pub(super) capture: Vec<Capture>,
    /// Runs it with this `SANITY_AUTH_TOKEN` (expanded) instead of the
    /// profile's: a token an earlier step created.
    #[serde(default, rename = "auth-token")]
    pub(super) auth_token: Option<String>,
}

/// Expected process exit status for a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum ExpectExit {
    Zero,
    NonZero,
}

/// Template substitutions available in `args` and check paths.
pub(super) struct TemplateVars<'a> {
    pub(super) project: &'a str,
    pub(super) dataset: &'a str,
    pub(super) workspace: &'a Utf8Path,
    pub(super) artifacts: &'a Utf8Path,
}

impl TemplateVars<'_> {
    /// Expands `{{project}}`, `{{dataset}}`, `{{workspace}}`, and `{{artifacts}}`.
    pub(super) fn expand(&self, input: &str) -> String {
        input
            .replace("{{project}}", self.project)
            .replace("{{dataset}}", self.dataset)
            .replace("{{workspace}}", self.workspace.as_str())
            .replace("{{artifacts}}", self.artifacts.as_str())
    }
}

impl ScenarioFile {
    /// Loads and validates `conformance/cli-smoke/data.toml` under `workspace_root`.
    pub(super) fn load(workspace_root: &Utf8Path) -> anyhow::Result<Self> {
        let path = workspace_root.join(SCENARIOS_PATH);
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
        Self::parse(&text).with_context(|| format!("validating {path}"))
    }

    /// Parses and validates a scenario TOML document.
    pub(super) fn parse(text: &str) -> anyhow::Result<Self> {
        let file: Self = toml::from_str(text).context("parsing cli-smoke scenario TOML")?;
        file.validate()?;
        Ok(file)
    }

    /// Every case id in file order (`cli-smoke:<scenario>::<step>`).
    pub(super) fn case_ids(&self) -> Vec<CaseId> {
        self.scenario
            .iter()
            .flat_map(|scenario| {
                scenario
                    .step
                    .iter()
                    .map(move |step| step_case_id(&scenario.id, &step.id))
            })
            .collect()
    }

    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            !self.scenario.is_empty(),
            "must declare at least one scenario"
        );
        let mut seen_scenarios = BTreeSet::new();
        for scenario in &self.scenario {
            validate_slug(&scenario.id, "scenario id")?;
            ensure!(
                seen_scenarios.insert(scenario.id.as_str()),
                "duplicate scenario id `{}`",
                scenario.id
            );
            ensure!(
                !scenario.description.trim().is_empty(),
                "scenario `{}` needs a non-empty description",
                scenario.id
            );
            let mut names = BTreeSet::new();
            for workspace in &scenario.workspaces {
                validate_slug(&workspace.name, "workspace name")?;
                ensure!(
                    names.insert(&workspace.name),
                    "duplicate workspace `{}` in scenario `{}`",
                    workspace.name,
                    scenario.id
                );
            }
            validate_steps(scenario)?;
        }
        Ok(())
    }
}

fn validate_steps(scenario: &Scenario) -> anyhow::Result<()> {
    ensure!(
        !scenario.step.is_empty(),
        "scenario `{}` must declare at least one step",
        scenario.id
    );
    let mut seen_steps = BTreeSet::new();
    for step in &scenario.step {
        validate_slug(&step.id, "step id")?;
        ensure!(
            seen_steps.insert(step.id.as_str()),
            "duplicate step id `{}` in scenario `{}`",
            step.id,
            scenario.id
        );
        ensure!(
            !step.args.is_empty(),
            "step `{}::{}` must declare at least one CLI argument",
            scenario.id,
            step.id
        );
        ensure!(
            step.args.iter().any(|arg| arg == DOCUMENTS) != step.documents.is_empty(),
            "step `{}::{}` must pair {DOCUMENTS} with its input documents",
            scenario.id,
            step.id
        );
        for check in &step.check {
            validate_check(check, &scenario.id, &step.id)?;
        }
    }
    capture::validate(scenario)
}

fn validate_slug(id: &str, kind: &str) -> anyhow::Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "invalid {kind} `{id}`: expected non-empty kebab-case (a-z, 0-9, '-')"
    );
    Ok(())
}

/// Builds the canonical case id `cli-smoke:<scenario>::<step>`.
pub(super) fn step_case_id(scenario_id: &str, step_id: &str) -> CaseId {
    CaseId::new(SuiteId::new(SUITE_ID), format!("{scenario_id}::{step_id}"))
}

/// Builds the Liberty catalog containing `identity`'s default dataset plus
/// every dataset declared by `scenarios`.
pub(super) fn build_catalog(
    identity: &Identity,
    scenarios: &[&Scenario],
) -> anyhow::Result<Catalog> {
    let project: ProjectId = identity
        .project
        .parse()
        .with_context(|| format!("invalid dev project id `{}`", identity.project))?;
    let mut datasets = BTreeSet::new();
    datasets.insert(
        identity
            .dataset
            .parse::<DatasetName>()
            .with_context(|| format!("invalid dev dataset `{}`", identity.dataset))?,
    );
    for scenario in scenarios {
        datasets.extend(scenario.datasets.iter().cloned());
        datasets.extend(scenario.workspaces.iter().map(|ws| ws.dataset.clone()));
    }
    Ok(Catalog::from([(project, datasets)]))
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{Profile, ScenarioFile, TemplateVars, step_case_id};
    use crate::workspace;

    #[test]
    fn scenario_toml_parses_and_validates() {
        let root = workspace::root().expect("workspace root");
        let file = ScenarioFile::load(&root).expect("conformance/cli-smoke/data.toml validates");
        assert!(
            file.scenario.len() >= 5,
            "expected all smoke scenarios, got {}",
            file.scenario.len()
        );
        let profile = |id| {
            file.scenario
                .iter()
                .find(|scenario| scenario.id == id)
                .map(|scenario| scenario.authentication)
        };
        assert_eq!(profile("members"), Some(Profile::MemberSession));
        assert_eq!(profile("schemas"), Some(Profile::DevToken));
        assert_eq!(
            profile("workspace-schemas"),
            Some(Profile::DeveloperSession)
        );
        assert_eq!(profile("documents"), Some(Profile::DevToken));
        assert_eq!(
            profile("project-create"),
            Some(Profile::OrganizationAdminSession)
        );
        let ids: Vec<&str> = file.scenario.iter().map(|s| s.id.as_str()).collect();
        for required in [
            "documents",
            "exec",
            "export-import-roundtrip",
            "asset-roundtrip",
            "migration",
            "negative-unplanned",
            "schemas",
            "workspace-schemas",
        ] {
            assert!(ids.contains(&required), "missing scenario `{required}`");
        }
    }

    #[test]
    fn workspace_names_are_unique_even_across_datasets() {
        let config = r#"
            [[scenario]]
            id = "shared"
            description = "ambiguous workspace selector"
            workspaces = [
                {name = "writer", dataset = "first"},
                {name = "writer", dataset = "second"},
            ]
            [[scenario.step]]
            id = "deploy"
            args = ["schemas", "deploy", "--workspace", "writer"]
            exit = "zero"
        "#;
        let error = ScenarioFile::parse(config).expect_err("ambiguous workspace");
        assert!(error.to_string().contains("duplicate workspace `writer`"));
    }

    #[test]
    fn case_ids_follow_cli_smoke_convention() {
        let root = workspace::root().expect("workspace root");
        let file = ScenarioFile::load(&root).expect("load scenarios");
        let ids = file.case_ids();
        assert_ne!(ids.len(), 0);
        for id in &ids {
            assert_eq!(id.suite().as_str(), "cli-smoke");
            let local = id.local();
            let (scenario, step) = local
                .split_once("::")
                .expect("local id uses <scenario>::<step>");
            assert!(!scenario.is_empty() && !step.is_empty(), "{id}");
            assert_eq!(*id, step_case_id(scenario, step));
        }

        let bad_json = r#"
            [[scenario]]
            id = "bad"
            description = "invalid json"
            [[scenario.step]]
            id = "one"
            args = ["documents", "get", "x"]
            exit = "zero"
            [[scenario.step.check]]
            kind = "json-equals"
            expected = "{not json"
        "#;
        assert!(ScenarioFile::parse(bad_json).is_err());

        let vars = TemplateVars {
            project: "proj1",
            dataset: "ds1",
            workspace: Utf8Path::new("/w"),
            artifacts: Utf8Path::new("/a"),
        };
        assert_eq!(
            vars.expand("{{project}}/{{dataset}}/{{workspace}}/{{artifacts}}"),
            "proj1/ds1//w//a"
        );
    }
}

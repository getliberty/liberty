//! The rule registry: the [`TidyRule`] trait and [`ALL`], the one table of
//! rules a run checks. A new rule is a file under `rules/` implementing
//! [`TidyRule`], a row here, and the [`crate::tidy::Rule`] variants it
//! reports.

use super::audits::AuditRows;
use super::capability::CapabilityHolders;
use super::dependencies::Dependencies;
use super::docs::{DocCommands, PlanStatus};
use super::errors::ErrorSwallow;
use super::expectations::ExpectationLists;
use super::facts::FactEcho;
use super::gaming::{Patterns, SuiteLeak, TestSwitch, TestsCfg};
use super::js_catch::JsCatch;
use super::layout::{
    Attributes, FileSize, FnLength, ModuleMap, ModuleTree, Placeholder, TableOfContents,
};
use super::near_duplicate::NearDuplicate;
use super::parse::RustParse;
use super::public_api::PublicApi;
use super::telemetry_allowlist::TelemetryAllowlist;
use super::workspace::{ClippyConfigs, MutantsBaseline, RootLayout, SchemaSnapshot};
use crate::tidy::Finding;
use crate::tidy::model::Model;

/// What a rule needs beyond the sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Requires {
    /// The model's files only.
    Sources,
    /// `cargo metadata` and the member manifests: skipped by `--fast`.
    CargoMetadata,
}

/// Which findings of a rule a run over some paths ([`crate::tidy::model::Filter::Paths`]) keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Findings about the files the run reads: the others are dropped (the
    /// rule saw only the admitted files).
    Files,
    /// Findings anywhere: the rule reads workspace-wide data (manifests,
    /// configs, expectations, the tree's shape) that the filter does not
    /// narrow, so a change can cause a finding in a file it did not touch,
    /// e.g. a dangling reference after a deletion. Cheap by construction.
    Workspace,
}

/// One tidy rule: it reads the [`Model`] (never the disk) and reports
/// findings.
pub(crate) trait TidyRule: Sync {
    /// A short kebab-case name.
    fn id(&self) -> &'static str;

    /// What the rule enforces, in one sentence.
    fn description(&self) -> &'static str;

    /// What the rule needs; [`Requires::Sources`] unless overridden.
    fn requires(&self) -> Requires {
        Requires::Sources
    }

    /// Which of its findings a run over some paths keeps; [`Reach::Files`]
    /// unless overridden.
    fn reach(&self) -> Reach {
        Reach::Files
    }

    /// The rule's findings over `model`.
    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>>;
}

/// Every rule, in the order they run.
pub(crate) const ALL: &[&dyn TidyRule] = &[
    &Dependencies,
    &ClippyConfigs,
    &ExpectationLists,
    &MutantsBaseline,
    &RootLayout,
    &SchemaSnapshot,
    &ModuleTree,
    &FileSize,
    &FnLength,
    &TableOfContents,
    &ModuleMap,
    &Placeholder,
    &Attributes,
    &RustParse,
    &PublicApi,
    &CapabilityHolders,
    &TelemetryAllowlist,
    &SuiteLeak,
    &TestSwitch,
    &TestsCfg,
    &ErrorSwallow,
    &JsCatch,
    &Patterns,
    &FactEcho,
    &NearDuplicate,
    &AuditRows,
    &DocCommands,
    &PlanStatus,
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::ALL;

    #[test]
    fn rule_ids_are_unique_kebab_case_and_described() {
        let ids: BTreeSet<&str> = ALL.iter().map(|rule| rule.id()).collect();
        assert_eq!(ids.len(), ALL.len());
        for rule in ALL {
            let id = rule.id();
            assert!(
                id.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "{id}"
            );
            assert!(!rule.description().is_empty(), "{id}");
        }
    }
}

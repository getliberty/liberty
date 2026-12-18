//! The plan of the checkout at `root` against a base revision, printed.

use std::collections::BTreeSet;
use std::io::Write as _;

use camino::Utf8Path;

use super::changes::changed_files;
use super::graph::Graph;
use super::plan::{Plan, Scope, describe, plan};
use crate::report::SuiteId;
use crate::suites;
use crate::tidy::{GitRev, selection_base_warned};
use crate::verify::{lint, unit};

/// The plan for what `root` changed against `base` (default:
/// [`crate::tidy::selection_base`]: the merge-base with the branch's integration upstream,
/// else with main), with the base and every decision printed.
pub(crate) fn load(root: &Utf8Path, base: Option<&GitRev>) -> anyhow::Result<Plan> {
    let (base, chosen) = if let Some(base) = base {
        (base.clone(), format!("{base} (--base)"))
    } else {
        let base = selection_base_warned(root)?;
        let chosen = base.to_string();
        (base.rev, chosen)
    };
    let files = changed_files(root, &base)?;
    let plan = plan(files, &Graph::load(root)?, suites::ALL);
    let mut out = std::io::stdout().lock();
    writeln!(out, "verify --affected against {chosen}:")?;
    for line in describe(&plan) {
        writeln!(out, "  {line}")?;
    }
    Ok(plan)
}

impl Plan {
    /// The scope of a scoped plan; `None` when it runs everything.
    pub(crate) fn scope(&self) -> Option<&Scope> {
        match self {
            Self::Everything { .. } => None,
            Self::Scoped(scope) => Some(scope),
        }
    }
}

impl Scope {
    /// The suites the plan runs: lint always, unit when a crate is
    /// affected, and the selected registered suites.
    pub(crate) fn suite_ids(&self) -> BTreeSet<SuiteId> {
        let mut ids = BTreeSet::from([SuiteId::new(lint::SUITE)]);
        if !self.crates.is_empty() {
            ids.insert(SuiteId::new(unit::SUITE));
        }
        ids.extend(self.suites.keys().cloned());
        ids
    }
}

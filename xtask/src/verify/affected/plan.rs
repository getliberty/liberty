//! From changed files to what runs: the crates, the suites, and why.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::graph::Graph;
use super::paths::{Impact, XTASK, impact};
use crate::report::SuiteId;
use crate::suites::Registered;

/// What `verify --affected` runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// The whole ladder: `path` asked for it, for `reason`.
    Everything { path: String, reason: &'static str },
    /// Only what the changed files reach.
    Scoped(Scope),
}

/// The part of the workspace a diff reaches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scope {
    /// Changed files, relative to the workspace root (for tidy and typos).
    pub(crate) files: Vec<String>,
    /// Affected crates (changed ones and their dependents).
    pub(crate) crates: BTreeMap<String, Affected>,
    /// Registered suites to run, by id, each with why.
    pub(crate) suites: BTreeMap<SuiteId, Reason>,
    /// Whether tidy runs over the whole tree instead of the changed files
    /// (the tidy baseline changed).
    pub(crate) full_tidy: bool,
}

/// An affected crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Affected {
    /// Why it is affected: changed, or depends on an affected crate.
    pub(crate) why: Reason,
    /// Its directory, relative to the workspace root.
    pub(crate) dir: String,
    /// Whether it has a library target (doc tests need one).
    pub(crate) has_lib: bool,
}

/// Why a crate or a suite is in the plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// A file of the crate changed.
    Changed { path: String },
    /// The crate depends on the affected crate `through`.
    DependsOn { through: String },
    /// The suite exercises the affected crate `name`.
    Exercises { name: &'static str },
    /// A file of the suite's runner changed.
    Runner { path: String },
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed { path } => write!(f, "changed ({path})"),
            Self::DependsOn { through } => write!(f, "depends on {through}"),
            Self::Exercises { name } => write!(f, "exercises {name}, which is affected"),
            Self::Runner { path } => write!(f, "its runner changed ({path})"),
        }
    }
}

impl Scope {
    /// The affected crates, sorted.
    pub(crate) fn crate_names(&self) -> Vec<&str> {
        self.crates.keys().map(String::as_str).collect()
    }

    /// The affected crates with a library target, sorted.
    pub(crate) fn doc_crates(&self) -> Vec<&str> {
        self.crates
            .iter()
            .filter(|(_, c)| c.has_lib)
            .map(|(name, _)| name.as_str())
            .collect()
    }

    /// Whether `path` lies in an affected crate.
    pub(crate) fn covers(&self, path: &str) -> bool {
        self.crates.values().any(|c| {
            path.strip_prefix(c.dir.as_str())
                .is_some_and(|r| r.starts_with('/'))
        })
    }
}

/// The plan for `files` in the workspace `graph` with the registered `suites`.
pub(super) fn plan(files: Vec<String>, graph: &Graph, suites: &[Registered]) -> Plan {
    let mut changed: BTreeMap<String, Reason> = BTreeMap::new();
    let mut runners: BTreeMap<SuiteId, Reason> = BTreeMap::new();
    let mut full_tidy = false;
    for path in &files {
        match impact(path, graph, suites) {
            Impact::Everything(reason) => {
                return Plan::Everything {
                    path: path.clone(),
                    reason,
                };
            }
            Impact::Runner(registered) => {
                let why = Reason::Runner { path: path.clone() };
                runners
                    .entry(SuiteId::new(registered.suite.id()))
                    .or_insert(why);
                // The runner is xtask code: its tests run too.
                let why = Reason::Changed { path: path.clone() };
                changed.entry(XTASK.to_owned()).or_insert(why);
            }
            Impact::Crate(member) => {
                let why = Reason::Changed { path: path.clone() };
                changed.entry(member.name.clone()).or_insert(why);
            }
            Impact::Docs => {}
            Impact::TidyBaseline => full_tidy = true,
        }
    }
    let names: BTreeSet<String> = changed.keys().cloned().collect();
    let mut reasons = changed;
    for (dependent, through) in graph.dependents(&names) {
        reasons.insert(dependent, Reason::DependsOn { through });
    }
    let crates: BTreeMap<String, Affected> = reasons
        .into_iter()
        .filter_map(|(name, why)| {
            let member = graph.member(&name)?;
            let (dir, has_lib) = (member.dir.clone(), member.has_lib);
            Some((name, Affected { why, dir, has_lib }))
        })
        .collect();
    let selected = exercised(suites, &crates, runners);
    Plan::Scoped(Scope {
        files,
        crates,
        suites: selected,
        full_tidy,
    })
}

/// `selected` (the suites whose runner changed) plus every suite in `suites`
/// that exercises one of the affected `crates`.
fn exercised(
    suites: &[Registered],
    crates: &BTreeMap<String, Affected>,
    mut selected: BTreeMap<SuiteId, Reason>,
) -> BTreeMap<SuiteId, Reason> {
    for registered in suites {
        if let Some(name) = registered
            .exercises
            .iter()
            .find(|n| crates.contains_key(**n))
        {
            selected
                .entry(SuiteId::new(registered.suite.id()))
                .or_insert(Reason::Exercises { name });
        }
    }
    selected
}

/// One line per decision, for the terminal.
pub(crate) fn describe(plan: &Plan) -> Vec<String> {
    match plan {
        Plan::Everything { path, reason } => {
            vec![format!("runs everything: {path}: {reason}")]
        }
        Plan::Scoped(scope) => {
            let mut lines = vec![format!("{} changed file(s)", scope.files.len())];
            lines.extend(
                scope
                    .crates
                    .iter()
                    .map(|(name, c)| format!("crate {name}: {}", c.why)),
            );
            lines.extend(
                scope
                    .suites
                    .iter()
                    .map(|(id, why)| format!("suite {id}: {why}")),
            );
            if scope.full_tidy {
                lines.push("the tidy baseline changed: tidy runs over the whole tree".into());
            }
            if scope.crates.is_empty() {
                lines.push(
                    "no crate affected: lint runs tidy and typos only; unit is skipped".into(),
                );
            }
            if scope.suites.is_empty() {
                lines.push(
                    "no registered suite exercises an affected crate: conformance is skipped"
                        .into(),
                );
            }
            lines
        }
    }
}

//! The registry of upstream suites (with what each one exercises, for
//! `verify --affected`), and fetching a suite's pinned checkout.

use anyhow::Context as _;
use camino::Utf8Path;

use super::{
    ClientIntegration, ClientUnit, Discovery, GroqSuite, ImageUrl, RunContext, StudioE2e, Suite,
};
use crate::report::CaseId;
use crate::upstream::{self, FetchReport, Pin};

/// A registered upstream suite and what a change must touch to select it
/// in `verify --affected`.
#[derive(Clone, Copy)]
pub struct Registered {
    pub suite: &'static dyn Suite,
    /// The workspace crates whose code the suite runs: a change to one of
    /// them, or to any crate they depend on, selects the suite.
    pub exercises: &'static [&'static str],
    /// The directory of its runner; a change below it selects the suite.
    pub runner: &'static str,
}

/// Every upstream suite, in ladder order: the one table of suites, also
/// read by `verify --affected`. `conformance/upstream.toml` pins exactly
/// these ([`crate::upstream::SuiteLock::check_registered`]).
pub const ALL: &[Registered] = &[
    Registered {
        suite: &GroqSuite,
        exercises: &["liberty-groq"],
        runner: "xtask/src/suites/groq_suite",
    },
    Registered {
        suite: &ImageUrl,
        exercises: &["liberty-image"],
        runner: "xtask/src/suites/image_url",
    },
    Registered {
        suite: &ClientUnit,
        exercises: &["liberty-server"],
        runner: "xtask/src/suites/client_unit",
    },
    Registered {
        suite: &ClientIntegration,
        exercises: &["liberty-server"],
        runner: "xtask/src/suites/client_integration",
    },
    Registered {
        suite: &StudioE2e,
        exercises: &["liberty-server"],
        runner: "xtask/src/suites/studio_e2e",
    },
];

/// The suites of [`ALL`], in order.
pub fn suites() -> impl Iterator<Item = &'static dyn Suite> {
    ALL.iter().map(|registered| registered.suite)
}

/// The ids of [`ALL`].
pub fn ids() -> Vec<&'static str> {
    suites().map(Suite::id).collect()
}

/// The registered suite `id`.
pub fn find(id: &str) -> Option<&'static dyn Suite> {
    suites().find(|suite| suite.id() == id)
}

/// The cases of the registered `suite` in its pinned checkout.
pub fn pinned_cases(suite: &dyn Suite, ctx: &RunContext) -> anyhow::Result<Vec<CaseId>> {
    pinned(suite, suite.discover(ctx)?)?
        .with_context(|| format!("`{}` is not a registered upstream suite", suite.id()))
}

/// The pinned cases in `discovery` by `suite`: a suite of [`ALL`] must
/// discover them before it runs (fail closed); `None` for an own-code suite
/// that discovers its cases at run time.
pub fn pinned(suite: &dyn Suite, discovery: Discovery) -> anyhow::Result<Option<Vec<CaseId>>> {
    match discovery {
        Discovery::Pinned(cases) => Ok(Some(cases)),
        Discovery::AtRun if find(suite.id()).is_some() => anyhow::bail!(
            "`{}` is registered as an upstream suite but discovers its cases only at run time",
            suite.id()
        ),
        Discovery::AtRun => Ok(None),
    }
}

/// Fetches `suite` at `pin` into `dir` with the generic fetcher of the pin's
/// kind, then lets the suite complete the checkout.
pub fn fetch_checkout(suite: &dyn Suite, pin: &Pin, dir: &Utf8Path) -> anyhow::Result<FetchReport> {
    upstream::fetch(pin, dir)?;
    suite.complete_checkout(dir)
}

#[cfg(test)]
mod tests {
    use crate::upstream::SuiteLock;
    use crate::workspace;

    #[test]
    fn the_lock_pins_exactly_the_registered_suites() {
        let lock = SuiteLock::load(&workspace::root().expect("root")).expect("lock");
        lock.check_registered(&super::ids())
            .expect("lock matches suites::ALL");
        assert!(super::find("groq-suite").is_some() && super::find("unit").is_none());
    }

    #[test]
    fn every_suite_names_an_existing_runner_and_workspace_crates() {
        let root = workspace::root().expect("root");
        let metadata = workspace::metadata(&root).expect("metadata");
        for registered in super::ALL {
            let id = registered.suite.id();
            assert!(
                root.join(registered.runner).is_dir(),
                "{id}: {}",
                registered.runner
            );
            for name in registered.exercises {
                assert!(
                    metadata
                        .workspace_packages()
                        .iter()
                        .any(|p| p.name.as_str() == *name),
                    "{id} exercises `{name}`, which is not a workspace crate"
                );
            }
        }
    }
}

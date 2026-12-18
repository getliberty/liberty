//! The one contract every suite of the ladder implements, the context it
//! runs in and what a run produces.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::{Filter, Jobs};
use crate::report::{CaseId, CaseResult, CaseTiming, Stage};
use crate::upstream::{FetchReport, Pin, SuiteLock, checkout_dir};
use crate::workspace;

/// What a suite needs to run its cases.
#[derive(Clone, Debug)]
pub struct RunContext {
    pub workspace_root: Utf8PathBuf,
    pub vendor_dir: Utf8PathBuf,
    /// How many cases an in-process suite runs at once.
    pub jobs: Jobs,
}

impl RunContext {
    /// The context in the workspace at `root`: its vendor directory, one
    /// job per available core.
    pub fn new(root: &Utf8Path) -> anyhow::Result<Self> {
        Ok(Self {
            workspace_root: root.to_path_buf(),
            vendor_dir: workspace::vendor_dir(root)?,
            jobs: Jobs::available()?,
        })
    }

    /// The pin of suite `id` in the workspace's lock.
    pub fn pin(&self, id: &str) -> anyhow::Result<Pin> {
        SuiteLock::load(&self.workspace_root)?.pin(id).cloned()
    }

    /// The checkout of suite `id` at its pinned revision.
    ///
    /// Canonicalises the path when it exists so symlinked `vendor/` directories
    /// match the real paths Node, Vitest, and Playwright report.
    pub fn checkout(&self, id: &str) -> anyhow::Result<Utf8PathBuf> {
        let dir = checkout_dir(&self.vendor_dir, id, &self.pin(id)?.rev);
        match dir.canonicalize_utf8() {
            Ok(real) => Ok(real),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(dir),
            Err(error) => Err(error).with_context(|| format!("resolving {dir}")),
        }
    }
}

/// The cases a suite has, before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Discovery {
    /// Exactly these cases, read from the pinned checkout: a run may report
    /// no other, and an unfiltered run must report each.
    Pinned(Vec<CaseId>),
    /// Cases exist only once the suite runs (the own-code suites `lint`
    /// and `unit`).
    AtRun,
}

/// What one run of a suite produced.
#[derive(Clone, Debug, Default)]
pub struct SuiteRun {
    pub results: Vec<CaseResult>,
    /// Tests the suite did not run by design, e.g. environment-gated ones.
    pub ignored: Vec<String>,
    /// Hosts of the real service the suite tried to reach and the
    /// interception harness refused, without a policy that expects it
    /// (`intercept::HostPolicy`), sorted; empty for in-process suites.
    pub refused_hosts: Vec<String>,
    /// How long each case ran, for the runners that time their cases.
    pub timings: Vec<CaseTiming>,
}

impl From<Vec<CaseResult>> for SuiteRun {
    fn from(results: Vec<CaseResult>) -> Self {
        Self {
            results,
            ..Self::default()
        }
    }
}

/// A suite of the ladder: an upstream suite run unmodified against Liberty
/// (registered in [`super::ALL`] and pinned in `conformance/upstream.toml`),
/// or one of the own-code suites.
pub trait Suite: Sync {
    /// Stable id, as given to `--suite`: the suite of every case id it
    /// reports, and its key in `conformance/upstream.toml`.
    fn id(&self) -> &'static str;
    /// The ladder stage its results count towards.
    fn stage(&self) -> Stage;
    /// Whether a [`Filter`] applies; a suite that always runs whole says no.
    fn filterable(&self) -> bool {
        true
    }
    /// The cases the suite has.
    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery>;
    /// Runs the cases `filter` selects (a live stage starts its own
    /// in-process Liberty, `crate::harness`), with the suite's
    /// [`Self::discover`]: the one way to run a suite, so a suite whose
    /// discovery and run read the same file reads it once.
    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)>;
    /// The expectation reason (`milestone: …`) of each of `failing`, in
    /// order, when the suite knows which milestone makes each case pass
    /// (seeding an initial list); `None` when it does not, and the seeder
    /// names one reason for all. A case the suite cannot place is an error.
    fn seed_reasons(
        &self,
        _ctx: &RunContext,
        _failing: &[CaseId],
    ) -> anyhow::Result<Option<Vec<String>>> {
        Ok(None)
    }
    /// Completes a freshly fetched checkout at `dir` with what the generic
    /// fetch does not cover (e.g. datasets the suite references by URL).
    fn complete_checkout(&self, _dir: &Utf8Path) -> anyhow::Result<FetchReport> {
        Ok(FetchReport::default())
    }
}

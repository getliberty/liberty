//! The [`Suite`] implementation of the GROQ test suite.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::dataset::datasets_dir;
use super::entry::Suite as SuiteFile;
use super::fetch;
use super::run::{SOURCE_ID, Settings, case_id, run_suite};
use crate::report::Stage;
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};
use crate::upstream::{FetchReport, SuiteLock};

/// The official GROQ test suite, run in the `conformance` stage against
/// `liberty-groq`, judged against the `groq_version` of its pin.
#[derive(Clone, Copy, Debug)]
pub struct GroqSuite;

impl GroqSuite {
    /// The environment that points the suite tests of `liberty-groq`
    /// (`tests/it/suite_load.rs`) at the pinned checkout: the suite file and
    /// the directory of its fetched datasets.
    pub fn test_env(ctx: &RunContext) -> anyhow::Result<[(&'static str, Utf8PathBuf); 2]> {
        let dir = ctx.checkout(SOURCE_ID)?;
        Ok([
            ("LIBERTY_GROQ_SUITE", dir.join(SuiteFile::FILE)),
            ("LIBERTY_GROQ_SUITE_DATASETS", datasets_dir(&dir)),
        ])
    }

    /// The query of every test in the pinned checkout (the seeds of the
    /// `groq_parse` fuzz target).
    pub fn queries(ctx: &RunContext) -> anyhow::Result<Vec<String>> {
        let (_, suite) = load(ctx)?;
        Ok(suite.tests.into_iter().map(|test| test.query).collect())
    }
}

impl Suite for GroqSuite {
    fn id(&self) -> &'static str {
        SOURCE_ID
    }

    fn stage(&self) -> Stage {
        Stage::Conformance
    }

    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery> {
        let (_, suite) = load(ctx)?;
        Ok(discovery(&suite))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let settings = Settings {
            target: target(ctx)?,
            jobs: ctx.jobs,
            budget: self
                .stage()
                .case_budget()
                .with_context(|| format!("stage `{}` has no case budget", self.stage()))?,
        };
        let (dir, suite) = load(ctx)?;
        let discovery = discovery(&suite);
        Ok((discovery, run_suite(suite, &dir, filter, &settings)?))
    }

    fn complete_checkout(&self, dir: &Utf8Path) -> anyhow::Result<FetchReport> {
        Ok(FetchReport {
            warnings: fetch::datasets(dir)?,
        })
    }
}

/// The pinned checkout and its parsed suite file.
fn load(ctx: &RunContext) -> anyhow::Result<(Utf8PathBuf, SuiteFile)> {
    let dir = ctx.checkout(SOURCE_ID)?;
    let suite = SuiteFile::load(&dir.join(SuiteFile::FILE))?;
    Ok((dir, suite))
}

fn discovery(suite: &SuiteFile) -> Discovery {
    Discovery::Pinned(suite.tests.iter().map(case_id).collect())
}

/// The GROQ version the pin judges the cases against.
fn target(ctx: &RunContext) -> anyhow::Result<semver::Version> {
    ctx.pin(SOURCE_ID)?.groq_version.with_context(|| {
        format!(
            "`{SOURCE_ID}` has no `groq_version` in {}; pin the GROQ version its cases are judged against",
            SuiteLock::PATH
        )
    })
}

//! The [`Suite`] implementation of `cli-smoke`.

use super::runner::run;
use super::scenario::ScenarioFile;
use crate::report::Stage;
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};

/// The suite id for `cargo xtask verify --stage e2e --suite cli-smoke`.
pub(super) const SUITE_ID: &str = "cli-smoke";

/// Liberty-owned smoke scenarios driving the pinned `@sanity/cli` binary.
#[derive(Clone, Copy, Debug)]
pub struct CliSmoke;

impl Suite for CliSmoke {
    fn id(&self) -> &'static str {
        SUITE_ID
    }

    fn stage(&self) -> Stage {
        Stage::E2e
    }

    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery> {
        let file = ScenarioFile::load(&ctx.workspace_root)?;
        Ok(Discovery::Pinned(file.case_ids()))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let file = ScenarioFile::load(&ctx.workspace_root)?;
        let discovery = Discovery::Pinned(file.case_ids());
        let suite_run = run(ctx, &file, filter)?;
        Ok((discovery, suite_run))
    }
}

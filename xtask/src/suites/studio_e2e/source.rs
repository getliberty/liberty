//! The [`Suite`] implementation of the Studio e2e suite. Its checkout is the
//! pinned commit of `sanity-io/sanity`, fetched by the generic `git-rev`
//! fetcher into `vendor/studio-e2e/<commit>/`.

use super::results::cases::SOURCE_ID;
use super::run;
use crate::report::Stage;
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};

/// Sanity's Studio e2e Playwright suite, run unmodified in the `e2e` stage
/// against Liberty through the interception harness.
#[derive(Clone, Copy, Debug)]
pub struct StudioE2e;

impl Suite for StudioE2e {
    fn id(&self) -> &'static str {
        SOURCE_ID
    }

    fn stage(&self) -> Stage {
        Stage::E2e
    }

    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery> {
        let cases = run::discover(&ctx.checkout(SOURCE_ID)?)?;
        Ok(Discovery::Pinned(
            cases.into_iter().map(|case| case.id).collect(),
        ))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let run = run::run(ctx, run::Workload::Upstream(filter))?;
        Ok((self.discover(ctx)?, run))
    }
}

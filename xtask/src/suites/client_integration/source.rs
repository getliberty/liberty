//! The [`Suite`] implementation of `client-integration`.

use std::collections::BTreeMap;

use super::groups::milestone;
use super::run::{discover, run};
use crate::report::{CaseId, Stage};
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};

/// The suite id, as in `conformance/upstream.toml`.
pub(super) const SUITE_ID: &str = "client-integration";

/// `@sanity/client`'s live integration tests against Liberty.
#[derive(Clone, Copy, Debug)]
pub struct ClientIntegration;

impl Suite for ClientIntegration {
    fn id(&self) -> &'static str {
        SUITE_ID
    }

    fn stage(&self) -> Stage {
        Stage::ClientIntegration
    }

    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery> {
        let cases = discover(&ctx.checkout(SUITE_ID)?)?;
        Ok(Discovery::Pinned(cases.into_iter().map(|c| c.id).collect()))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let cases = discover(&ctx.checkout(SUITE_ID)?)?;
        let run = run(ctx, &cases, filter)?;
        let discovery = Discovery::Pinned(cases.into_iter().map(|c| c.id).collect());
        Ok((discovery, run))
    }

    fn seed_reasons(
        &self,
        ctx: &RunContext,
        failing: &[CaseId],
    ) -> anyhow::Result<Option<Vec<String>>> {
        let cases = discover(&ctx.checkout(SUITE_ID)?)?;
        let by_id: BTreeMap<&CaseId, _> = cases.iter().map(|c| (&c.id, c)).collect();
        failing
            .iter()
            .map(|id| {
                let case = by_id
                    .get(id)
                    .ok_or_else(|| anyhow::anyhow!("{id} is not a listed integration test"))?;
                Ok(milestone(&case.file, &case.name)?.reason())
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .map(Some)
    }
}

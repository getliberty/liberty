//! The [`Suite`] implementation of `client-unit`: every recorded request to
//! an API endpoint is a case; requests to other hosts and to paths no API
//! serves are listed as ignored.

use std::collections::{BTreeMap, BTreeSet};

use super::not_compared;
use super::record::fixture::{self, Fixture, Recording};
use super::record::{SUITE_ID, recording};
use super::replay::{Replayed, plan, replay};
use super::route::{Routed, route};
use super::unpassable::hosted_refusal;
use crate::expectations::unpassable_reason;
use crate::report::{CaseId, Stage};
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};

/// `@sanity/client`'s mocked tests' requests, replayed against Liberty.
#[derive(Clone, Copy, Debug)]
pub struct ClientUnit;

impl Suite for ClientUnit {
    fn id(&self) -> &'static str {
        SUITE_ID
    }

    fn stage(&self) -> Stage {
        Stage::Contract
    }

    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery> {
        Ok(discovery(&read(ctx)?))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let recording = read(ctx)?;
        let discovery = discovery(&recording);
        let run = run(ctx, &recording, filter)?;
        Ok((discovery, run))
    }

    fn seed_reasons(
        &self,
        ctx: &RunContext,
        failing: &[CaseId],
    ) -> anyhow::Result<Option<Vec<String>>> {
        let recording = read(ctx)?;
        let by_id: BTreeMap<&CaseId, &Fixture> =
            recording.fixtures.iter().map(|f| (&f.id, f)).collect();
        let mut reasons = Vec::with_capacity(failing.len());
        for id in failing {
            let fixture = by_id
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("{id} is not a recorded request"))?;
            if let Some(oracle) = hosted_refusal(fixture)? {
                reasons.push(unpassable_reason(oracle));
                continue;
            }
            match route(fixture) {
                Routed::Route(route) => reasons.push(route.feature.milestone().reason()),
                Routed::Unknown(why) => anyhow::bail!(
                    "{id}: {why}; add its row to client_unit/route.rs and the feature's milestone to milestone.rs"
                ),
                Routed::NotAnEndpoint => {
                    anyhow::bail!("{id} addresses no API endpoint, so it is no case")
                }
            }
        }
        Ok(Some(reasons))
    }
}

fn read(ctx: &RunContext) -> anyhow::Result<Recording> {
    let checkout = ctx.checkout(SUITE_ID)?;
    let path = recording(&checkout, ctx.pin(SUITE_ID)?.rev.as_str())?;
    fixture::read(&path, &checkout)
}

fn discovery(recording: &Recording) -> Discovery {
    Discovery::Pinned(
        recording
            .fixtures
            .iter()
            .filter(|fixture| route(fixture) != Routed::NotAnEndpoint)
            .map(|fixture| fixture.id.clone())
            .collect(),
    )
}

/// Replays every test with a selected request (whole, so the state its
/// earlier requests build is there) and reports the selected requests.
fn run(ctx: &RunContext, recording: &Recording, filter: &Filter) -> anyhow::Result<SuiteRun> {
    let mut ignored: Vec<String> = recording
        .foreign
        .iter()
        .map(|f| format!("{} > {}: {} ({})", f.file, f.test, f.url, f.why))
        .collect();
    let selected: BTreeSet<CaseId> = recording
        .fixtures
        .iter()
        .filter(|f| filter.selects(&f.id, &f.test))
        .map(|f| f.id.clone())
        .collect();
    let tests: BTreeSet<(&str, &str)> = recording
        .fixtures
        .iter()
        .filter(|f| selected.contains(&f.id))
        .map(|f| (f.file.as_str(), f.test.as_str()))
        .collect();
    let mut replayed = Vec::new();
    for fixture in &recording.fixtures {
        if !tests.contains(&(fixture.file.as_str(), fixture.test.as_str())) {
            continue;
        }
        match route(fixture) {
            Routed::NotAnEndpoint => {
                ignored.push(format!(
                    "{}: {} {} (no API endpoint)",
                    fixture.id, fixture.method, fixture.path
                ));
            }
            routed => replayed.push((fixture.clone(), routed)),
        }
    }
    ignored.sort();
    let replayed = if replayed.is_empty() {
        Replayed::default()
    } else {
        replay(&ctx.workspace_root, plan(replayed)?)?
    };
    not_compared::report(&replayed.not_compared, &selected)?;
    Ok(SuiteRun {
        results: replayed
            .results
            .into_iter()
            .filter(|result| selected.contains(&result.id))
            .collect(),
        ignored,
        refused_hosts: Vec::new(),
        timings: replayed
            .timings
            .into_iter()
            .filter(|timing| selected.contains(&timing.id))
            .collect(),
    })
}

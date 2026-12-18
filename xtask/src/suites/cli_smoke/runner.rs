//! Runs `cli-smoke` scenarios against an in-process Liberty server behind
//! the local TLS proxy and Node DNS interception harness.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::time::Instant;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use liberty_auth::SessionToken;
use liberty_manage::{OrganizationRole, ProjectRole};
use tokio::sync::watch;

use super::SUITE_ID;
use super::capture::Captured;
use super::scenario::{Profile, Scenario, ScenarioFile, TemplateVars, build_catalog, step_case_id};
use super::step::judged_step;
use super::workspace::{self, CliWorkspace, RunDirs};
use crate::devenv::{DevEnv, Identity};
use crate::harness::{self, ServerSpec};
use crate::intercept::{Refusals, node_env, served_suffixes};
use crate::process::interrupt_scope;
use crate::report::{CaseResult, CaseTiming, Outcome};
use crate::suites::client_unit::vitest::artifacts;
use crate::suites::studio_e2e::{Options, start_proxy};
use crate::suites::{Filter, RunContext, SuiteRun};

/// Runs every scenario in `file` that has at least one step matching `filter`.
pub(super) fn run(
    ctx: &RunContext,
    file: &ScenarioFile,
    filter: &Filter,
) -> anyhow::Result<SuiteRun> {
    let mut groups = BTreeMap::<Profile, Vec<&Scenario>>::new();
    for scenario in &file.scenario {
        if scenario_has_match(scenario, filter) {
            groups
                .entry(scenario.authentication)
                .or_default()
                .push(scenario);
        }
    }
    let mut suite = SuiteRun::default();
    for (profile, selected) in groups {
        // The TLS proxy owns its port until its runtime shuts down.
        let runtime = tokio::runtime::Runtime::new().context("starting the Tokio runtime")?;
        let run = runtime.block_on(session(ctx, &selected, filter, profile))?;
        suite.results.extend(run.results);
        suite.timings.extend(run.timings);
        suite.ignored.extend(run.ignored);
        suite.refused_hosts.extend(run.refused_hosts);
    }
    suite.refused_hosts.sort_unstable();
    suite.refused_hosts.dedup();
    Ok(suite)
}

fn scenario_has_match(scenario: &Scenario, filter: &Filter) -> bool {
    scenario.step.iter().any(|step| {
        let id = step_case_id(&scenario.id, &step.id);
        filter.selects(&id, &step.id)
    })
}

/// The artifact directory and the credentials of `profile`; only the
/// members profile signs in `peers` as well.
fn credentials(
    profile: Profile,
    root: Utf8PathBuf,
    peers: &[(ProjectRole, SessionToken)],
) -> (Utf8PathBuf, harness::Authentication<'_>) {
    let session = |role, organization, peers| harness::Authentication::Session {
        role,
        organization,
        browser: None,
        peers,
    };
    let (directory, authentication) = match profile {
        Profile::DevToken => return (root, harness::Authentication::DevToken),
        Profile::MemberSession => ("members", session(ProjectRole::Administrator, None, peers)),
        Profile::DeveloperSession => ("developer", session(ProjectRole::Developer, None, &[])),
        Profile::OrganizationAdminSession => (
            "organization-admin",
            session(
                ProjectRole::Administrator,
                Some(OrganizationRole::Administrator),
                &[],
            ),
        ),
    };
    (root.join(directory), authentication)
}

async fn session(
    ctx: &RunContext,
    selected: &[&Scenario],
    filter: &Filter,
    profile: Profile,
) -> anyhow::Result<SuiteRun> {
    let peers = [(ProjectRole::Viewer, SessionToken::generate())];
    let (root, authentication) = credentials(profile, artifacts(SUITE_ID)?, &peers);
    let dirs = workspace::prepare_run_dirs(root)?;
    let identity = DevEnv::load()?.identity;
    // Fail fast if the vendored studio-e2e checkout is missing before starting Postgres.
    let ws = workspace::prepare(ctx, &dirs.root.join("workspace"), &identity)?;
    let catalog = build_catalog(&identity, selected)?;
    let suffixes = served_suffixes();
    let spec = ServerSpec::client(&suffixes, &catalog, authentication);
    let liberty = harness::start(&ctx.workspace_root, spec).await?;
    let ran = with_server(&dirs, &ws, &identity, &liberty, selected, filter).await;
    liberty.stop_after(ran).await
}

async fn with_server(
    dirs: &RunDirs,
    ws: &CliWorkspace,
    identity: &Identity,
    liberty: &harness::Server,
    selected: &[&Scenario],
    filter: &Filter,
) -> anyhow::Result<SuiteRun> {
    let proxy_port = Options::from_env()?.proxy_port;
    let refused_log = dirs.root.join("refused-hosts.log");
    std::fs::write(&refused_log, "").with_context(|| format!("resetting {refused_log}"))?;
    let node = node_env(proxy_port, &refused_log, &[])?;
    let proxy = start_proxy(&node.ca, proxy_port, liberty, &dirs.root, None).await?;
    let env = workspace::cli_env(&liberty.token, dirs, node.vars);

    let vars = TemplateVars {
        project: &identity.project,
        dataset: &identity.dataset,
        workspace: &ws.dir,
        artifacts: &dirs.out,
    };
    let session_ctx = SessionCtx {
        ws,
        log_dir: &dirs.root,
        env: &env,
        vars: &vars,
    };

    let ran = run_scenarios(selected, filter, &session_ctx).await;
    // Always inspect host refusals, even if a scenario returned an infrastructure error.
    let refusals = Refusals::of_run(&refused_log, &proxy)?;
    writeln!(
        std::io::stderr(),
        "cli-smoke: refused hosts: {}",
        refusals.summary()
    )?;
    let (results, timings) = match ran {
        Ok(outcomes) => outcomes,
        Err(error) if !refusals.unexpected.is_empty() => {
            return Err(error.context(format!("refused hosts: {}", refusals.summary())));
        }
        Err(error) => return Err(error),
    };
    Ok(SuiteRun {
        results,
        ignored: Vec::new(),
        refused_hosts: refusals.unexpected,
        timings,
    })
}

async fn run_scenarios(
    selected: &[&Scenario],
    filter: &Filter,
    session_ctx: &SessionCtx<'_>,
) -> anyhow::Result<(Vec<CaseResult>, Vec<CaseTiming>)> {
    let (_scope, mut interrupt) = interrupt_scope()?;
    let mut results = Vec::new();
    let mut timings = Vec::new();
    for scenario in selected {
        workspace::write_studio_config(session_ctx.vars, &scenario.workspaces)?;
        run_scenario(
            scenario,
            filter,
            session_ctx,
            &mut interrupt,
            &mut results,
            &mut timings,
        )
        .await?;
    }
    Ok((results, timings))
}

/// What every step of a run shares.
pub(super) struct SessionCtx<'a> {
    pub(super) ws: &'a CliWorkspace,
    pub(super) log_dir: &'a Utf8Path,
    pub(super) env: &'a [(&'static str, String)],
    pub(super) vars: &'a TemplateVars<'a>,
}

async fn run_scenario(
    scenario: &Scenario,
    filter: &Filter,
    session_ctx: &SessionCtx<'_>,
    interrupt: &mut watch::Receiver<bool>,
    results: &mut Vec<CaseResult>,
    timings: &mut Vec<CaseTiming>,
) -> anyhow::Result<()> {
    let last_needed = scenario
        .step
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, step)| {
            let id = step_case_id(&scenario.id, &step.id);
            filter.selects(&id, &step.id).then_some(idx)
        });
    let Some(last_idx) = last_needed else {
        return Ok(());
    };
    let mut prior_failed: Option<String> = None;
    let mut captured = Captured::default();
    for step in &scenario.step[..=last_idx] {
        let id = step_case_id(&scenario.id, &step.id);
        let started = Instant::now();
        let outcome = if let Some(failed_step) = &prior_failed {
            Outcome::Fail {
                expected: None,
                actual: None,
                diff: format!("prerequisite step `{failed_step}` failed"),
            }
        } else {
            judged_step(&scenario.id, step, session_ctx, &mut captured, interrupt).await?
        };
        if !matches!(outcome, Outcome::Pass) && prior_failed.is_none() {
            prior_failed = Some(step.id.clone());
        }
        timings.push(CaseTiming::new(id.clone(), started.elapsed()));
        results.push(CaseResult::new(id, step.id.clone(), outcome));
    }
    Ok(())
}

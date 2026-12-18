//! Listing and running the integration tests: Liberty in process (the
//! `harness` server, answering for Sanity's API hosts too), the TLS
//! proxy and Node DNS shim of the interception harness in front of it, and
//! vitest with the suite's `SANITY_INTEGRATION_*` pointing at the dev
//! identity. Only loopback is ever reached: any other Sanity-owned host is
//! refused and reported.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::time::Duration;

use anyhow::{Context as _, bail};
use camino::Utf8Path;

use super::SUITE_ID;
use super::cases::{self, Case};
use crate::devenv::DevEnv;
use crate::fs::remove_if_present;
use crate::harness::{self, ServerSpec, identity_catalog};
use crate::intercept::{Proxying, Refusals, node_env, served_suffixes};
use crate::suites::client_unit::vitest::{Ended, Vitest, artifacts};
use crate::suites::studio_e2e::{Options, start_proxy};
use crate::suites::{Filter, RunContext, SuiteRun};

/// The vitest config of the integration tests, in the checkout.
const CONFIG: &str = "vitest.integration.config.ts";
const LIST_TIMEOUT: Duration = Duration::from_mins(2);
const RUN_TIMEOUT: Duration = Duration::from_mins(10);
/// Per test; vitest's default in this config is 60 s.
const TEST_TIMEOUT_MS: &str = "15000";

/// The suite's cases in the checkout at `checkout`. Listing loads the test
/// files, so it runs under the Node DNS shim too: a host reached while
/// loading is refused, and an error.
pub(super) fn discover(checkout: &Utf8Path) -> anyhow::Result<Vec<Case>> {
    let dir = artifacts(SUITE_ID)?;
    let output = dir.join("list.json");
    let log = dir.join("list.log");
    let refused_log = dir.join("list-refused-hosts.log");
    std::fs::write(&refused_log, "").with_context(|| format!("resetting {refused_log}"))?;
    let node = node_env(Options::from_env()?.proxy_port, &refused_log, &[])?;
    let vitest = Vitest {
        checkout,
        args: vec![
            "list".into(),
            "--config".into(),
            CONFIG.into(),
            format!("--json={output}"),
        ],
        env: node.vars,
        proxying: Proxying::Never,
        log: log.clone(),
        timeout: LIST_TIMEOUT,
    };
    match vitest.run()? {
        Ended::Passed => {}
        Ended::Failed(status) => bail!("`vitest list` exited with {status}; see {log}"),
        Ended::TimedOut => bail!("`vitest list` took over {LIST_TIMEOUT:?}; see {log}"),
    }
    // As in a run, only a refusal without a policy that expects it fails.
    let refused = Refusals::logged(&refused_log)?;
    if !refused.unexpected.is_empty() {
        bail!(
            "listing the integration tests tried to reach {}, which the interception harness \
             refused; see {log}",
            refused.summary()
        );
    }
    let json = std::fs::read_to_string(&output).with_context(|| format!("reading {output}"))?;
    cases::listed(&json, checkout)
}

/// Runs the cases of `discovered` that `filter` selects.
pub(super) fn run(
    ctx: &RunContext,
    discovered: &[Case],
    filter: &Filter,
) -> anyhow::Result<SuiteRun> {
    let selected: Vec<Case> = discovered
        .iter()
        .filter(|case| filter.selects(&case.id, &case.name))
        .cloned()
        .collect();
    if selected.is_empty() {
        return Ok(SuiteRun::default());
    }
    let runtime = tokio::runtime::Runtime::new().context("starting the Tokio runtime")?;
    runtime.block_on(session(ctx, &selected, filter))
}

async fn session(ctx: &RunContext, selected: &[Case], filter: &Filter) -> anyhow::Result<SuiteRun> {
    let checkout = ctx.checkout(SUITE_ID)?;
    let dir = artifacts(SUITE_ID)?;
    let catalog = identity_catalog(&DevEnv::load()?.identity)?;
    let suffixes = served_suffixes();
    let spec = ServerSpec::client(&suffixes, &catalog, harness::Authentication::DevToken);
    let liberty = harness::start(&ctx.workspace_root, spec).await?;
    let ran = with_server(&checkout, &dir, &liberty, selected, filter).await;
    liberty.stop_after(ran).await
}

async fn with_server(
    checkout: &Utf8Path,
    dir: &Utf8Path,
    liberty: &harness::Server,
    selected: &[Case],
    filter: &Filter,
) -> anyhow::Result<SuiteRun> {
    let proxy_port = Options::from_env()?.proxy_port;
    let refused_log = dir.join("refused-hosts.log");
    std::fs::write(&refused_log, "").with_context(|| format!("resetting {refused_log}"))?;
    let node = node_env(proxy_port, &refused_log, &[])?;
    let proxy = start_proxy(&node.ca, proxy_port, liberty, dir, None).await?;

    let identity = DevEnv::load()?.identity;
    let mut env = vec![
        ("SANITY_INTEGRATION_TOKEN", liberty.token.clone()),
        ("SANITY_INTEGRATION_ORG_TOKEN", liberty.token.clone()),
        ("SANITY_INTEGRATION_PROJECT_ID", identity.project),
        ("SANITY_INTEGRATION_DATASET", identity.dataset),
    ];
    env.extend(node.vars);
    let report = dir.join("report.json");
    remove_if_present(&report)?;
    let log = dir.join("vitest.log");
    let vitest = Vitest {
        checkout,
        args: vitest_args(&report, selected, filter),
        env,
        proxying: Proxying::Never,
        log: log.clone(),
        timeout: RUN_TIMEOUT,
    };
    let ended = vitest.run_async().await?;
    let missing = match &ended {
        Ended::Passed | Ended::Failed(_) => format!("vitest reported no result for it; see {log}"),
        Ended::TimedOut => format!("the run was stopped after {RUN_TIMEOUT:?}; see {log}"),
    };
    let json = match std::fs::read_to_string(&report) {
        Ok(json) => Some(json),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("reading {report}")),
    };
    let (results, timings) = cases::results(selected, json.as_deref(), checkout, &missing)?;

    // Refused-inert hosts are expected (reported here); the others fail the stage.
    let refusals = Refusals::of_run(&refused_log, &proxy)?;
    writeln!(
        std::io::stderr(),
        "client-integration: refused hosts: {}",
        refusals.summary()
    )?;
    Ok(SuiteRun {
        results,
        ignored: Vec::new(),
        refused_hosts: refusals.unexpected,
        timings,
    })
}

fn vitest_args(report: &Utf8Path, selected: &[Case], filter: &Filter) -> Vec<String> {
    let mut args = vec![
        "run".to_owned(),
        "--config".to_owned(),
        CONFIG.to_owned(),
        "--reporter=json".to_owned(),
        format!("--outputFile={report}"),
        format!("--test-timeout={TEST_TIMEOUT_MS}"),
    ];
    if !filter.is_all() {
        let files: BTreeSet<&str> = selected.iter().map(|case| case.file.as_str()).collect();
        args.extend(files.into_iter().map(str::to_owned));
    }
    args
}

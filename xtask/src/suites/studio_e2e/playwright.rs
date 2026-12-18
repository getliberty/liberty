//! The two Playwright invocations of a session, through this checkout's
//! overlay config: listing the cases, and running the selected ones into the
//! referee's results.

use std::{collections::BTreeSet, io::Write as _, time::Duration};

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use tokio::{process::Command, sync::watch};

use super::harness::{Harness, Options};
use super::results::cases::{self, Case};
use super::results::report::{JsonReport, ReportError};
use super::steps::{log_to, node_bin, run_step};
use crate::fs::remove_if_present;
use crate::intercept::{e2e_artifacts_dir, e2e_results_path};
use crate::process::{Exit, run_bounded};
use crate::report::{CaseResult, CaseTiming};
use crate::suites::Filter;

/// Upper bound for `playwright test --list`.
const LIST_TIMEOUT: Duration = Duration::from_secs(300);

/// The e2e workspace package inside the checkout.
pub(super) fn e2e_dir(checkout: &Utf8Path) -> Utf8PathBuf {
    checkout.join("e2e")
}

/// The Playwright CLI installed in the e2e package.
pub(super) fn cli(e2e: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    node_bin(e2e, "playwright")
}

/// Lists every case with `playwright test --list --reporter=json`, into the
/// harness session's listing.
pub(super) async fn list(
    e2e: &Utf8Path,
    harness: &Harness,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<Vec<Case>> {
    let artifacts = e2e_artifacts_dir()?;
    std::fs::create_dir_all(&artifacts).with_context(|| format!("creating {artifacts}"))?;
    let listing = harness.session.listing(&artifacts);
    remove_if_present(&listing)?;
    let log = harness.session.listing_log(&artifacts);
    let mut command = command(e2e, harness, &log)?;
    let overlay = harness.session.overlay_file()?;
    command
        .args(["test", "--config", &overlay, "--list", "--reporter=json"])
        .env("PLAYWRIGHT_JSON_OUTPUT_FILE", listing.as_str());
    let what = "listing the Studio e2e tests";
    run_step(command, LIST_TIMEOUT, interrupt, what, &log).await?;
    let report = JsonReport::read(&listing)?
        .with_context(|| format!("playwright --list wrote no {listing}; see {log}"))?;
    if let Some(errors) = report.error_text() {
        anyhow::bail!("listing the Studio e2e tests reported errors:\n{errors}");
    }
    Ok(cases::discovered(&report))
}

/// Runs the `selected` cases (all of them when `filter` selects all) and
/// merges Playwright's report into one result per selected case and its timing.
pub(super) async fn test(
    e2e: &Utf8Path,
    harness: &Harness,
    options: &Options,
    selected: &[Case],
    filter: &Filter,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<(Vec<CaseResult>, Vec<CaseTiming>)> {
    let results_path = e2e_results_path()?;
    remove_if_present(&results_path)?;
    let log = e2e_artifacts_dir()?.join("playwright.log");
    let mut command = command(e2e, harness, &log)?;
    command.args(["test", "--config", &harness.session.overlay_file()?]);
    command.arg(format!("--workers={}", options.workers));
    command.arg(format!("--retries={}", options.retries));
    if !filter.is_all() {
        let files: BTreeSet<&str> = selected.iter().map(|case| case.file.as_str()).collect();
        command.args(files.iter().map(|file| format!("tests/{file}")));
    }
    let exit = run_bounded(command, options.timeout, interrupt).await?;

    let mut report = JsonReport::read(&results_path)?;
    let runner_error = runner_error(&exit, report.is_some(), options.timeout, &log);
    if matches!(exit, Exit::TimedOut) {
        writeln!(std::io::stderr(), "studio-e2e: {runner_error}")?;
    }
    if let (Exit::TimedOut, Some(report)) = (&exit, report.as_mut())
        && !report.errors.is_empty()
    {
        // Errors of a run cut short are a consequence of the cut: say so first.
        report
            .errors
            .insert(0, ReportError::new(runner_error.clone()));
    }
    let (mut results, mut timings) = cases::merge(selected, report.as_ref(), &runner_error);
    if !filter.is_all() {
        let wanted: BTreeSet<_> = selected.iter().map(|case| &case.id).collect();
        results.retain(|result| wanted.contains(&result.id));
        timings.retain(|timing| wanted.contains(&timing.id));
    }
    Ok((results, timings))
}

/// Why a case without a Playwright result has none.
fn runner_error(exit: &Exit, reported: bool, timeout: Duration, log: &Utf8Path) -> String {
    let minutes = timeout.as_secs() / 60;
    match (exit, reported) {
        // Playwright writes the results as it exits: it finished, but a
        // process of its group kept running until the time limit.
        (Exit::TimedOut, true) => format!(
            "the Studio e2e process group was still running after Playwright exited, \
             and was stopped after {minutes} minutes; see {log}"
        ),
        (Exit::TimedOut, false) => format!(
            "the Studio e2e run was stopped after {minutes} minutes before this test ran; see {log}"
        ),
        (Exit::Finished(status), _) => {
            format!("playwright exited with {status} before this test ran; see {log}")
        }
    }
}

/// `playwright` in `e2e` with the harness environment, output to `log`.
pub(super) fn command(
    e2e: &Utf8Path,
    harness: &Harness,
    log: &Utf8Path,
) -> anyhow::Result<Command> {
    let mut command = crate::process::child(cli(e2e)?);
    harness.apply(&mut command);
    command
        .current_dir(e2e)
        .env_remove("PLAYWRIGHT_JSON_OUTPUT_NAME");
    log_to(&mut command, log)?;
    Ok(command)
}

//! `cargo xtask expectations`: manages the per-suite expectation lists.

use std::io::Write as _;

use super::{Expectation, Expectations, Expected, check_reason};
use crate::report::{CaseId, CaseResult, Outcome};
use crate::suites::{self, Filter, RunContext};
use crate::verify::checked_run;
use crate::workspace;

/// Arguments of `cargo xtask expectations`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// List every case of a suite that does not pass now. Refuses when the
    /// suite already has a list: lists only shrink, except on an upstream bump.
    Init(InitArgs),
}

#[derive(Debug, clap::Args)]
struct InitArgs {
    /// The upstream suite to run, e.g. `groq-suite`.
    #[arg(long)]
    suite: String,
    /// The reason recorded for every failing case, e.g. `milestone: M1`,
    /// for a suite that cannot place its cases itself; skipped cases keep
    /// the suite's skip reason.
    #[arg(long)]
    reason: Option<String>,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    match args.command {
        Command::Init(InitArgs { suite, reason }) => init(&suite, reason.as_deref()),
    }
}

fn init(suite: &str, reason: Option<&str>) -> anyhow::Result<()> {
    if let Some(reason) = reason {
        anyhow::ensure!(!reason.trim().is_empty(), "--reason must not be empty");
        check_reason(Expected::Fail, reason).map_err(|e| anyhow::anyhow!("--reason: {e}"))?;
    }
    let registered = suites::ids();
    anyhow::ensure!(
        registered.contains(&suite),
        "`{suite}` is not a registered upstream suite; only those have expectations (registered: [{}])",
        registered.join(", ")
    );
    let root = workspace::root()?;
    let dir = root.join(Expectations::DIR);
    let path = dir.join(Expectations::file_name(suite));
    anyhow::ensure!(
        !path.exists(),
        "{path} already exists; expectations are written once and then only shrink"
    );
    let runner =
        suites::find(suite).ok_or_else(|| anyhow::anyhow!("no runner for suite `{suite}`"))?;

    let ctx = RunContext::new(&root)?;
    let results = checked_run(runner, &ctx, &Filter::all())?.results;
    check_initial_results(suite, &results)?;
    let failing: Vec<CaseId> = results
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Fail { .. }))
        .map(|r| r.id.clone())
        .collect();
    let mut reasons =
        fail_reasons(runner.seed_reasons(&ctx, &failing)?, reason, &failing)?.into_iter();
    let mut cases = std::collections::BTreeMap::new();
    for r in results {
        let (status, reason) = match r.outcome {
            // `Error`s and `Timeout`s were refused above.
            Outcome::Pass | Outcome::Flaky | Outcome::Error { .. } | Outcome::Timeout { .. } => {
                continue;
            }
            Outcome::Fail { .. } => (
                Expected::Fail,
                reasons
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no reason for {}", r.id))?,
            ),
            // A skip records the suite's own reason for skipping.
            Outcome::Skip { reason } => (Expected::Skip, reason),
        };
        cases.insert(r.id, Expectation { status, reason });
    }
    let listed = Expectations { cases };
    listed.save_suite(&dir, suite)?;
    writeln!(
        std::io::stdout().lock(),
        "listed {} non-passing case(s) in {path}",
        listed.cases.len()
    )?;
    Ok(())
}

/// One reason per failing case: the suite's own (then `--reason` must be
/// absent: one source per fact), or `--reason` for every case.
fn fail_reasons(
    from_suite: Option<Vec<String>>,
    given: Option<&str>,
    failing: &[CaseId],
) -> anyhow::Result<Vec<String>> {
    let reasons = match (from_suite, given) {
        (Some(_), Some(_)) => {
            anyhow::bail!("this suite names each case's milestone itself; drop --reason")
        }
        (Some(reasons), None) => reasons,
        (None, Some(reason)) => vec![reason.to_owned(); failing.len()],
        (None, None) => anyhow::bail!(
            "this suite cannot place its cases in milestones; pass --reason `milestone: M<n>`"
        ),
    };
    anyhow::ensure!(
        reasons.len() == failing.len(),
        "{} reason(s) for {} failing case(s)",
        reasons.len(),
        failing.len()
    );
    for (id, reason) in failing.iter().zip(&reasons) {
        check_reason(Expected::Fail, reason).map_err(|e| anyhow::anyhow!("{id}: {e}"))?;
    }
    Ok(reasons)
}

/// Results fit to seed a list: all of `suite`, none an infrastructure `Error`.
fn check_initial_results(suite: &str, results: &[CaseResult]) -> anyhow::Result<()> {
    if let Some(stray) = results.iter().find(|r| r.id.suite().as_str() != suite) {
        anyhow::bail!("`{suite}` reported case {} outside its suite", stray.id);
    }
    let errors: Vec<String> = results
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Error { .. } | Outcome::Timeout { .. }))
        .map(|r| format!("{}: {}", r.id, r.outcome.summary()))
        .collect();
    anyhow::ensure!(
        errors.is_empty(),
        "{} case(s) errored, so the run says nothing about them; fix the infrastructure first:\n{}",
        errors.len(),
        errors.join("\n")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check_initial_results, fail_reasons, init};
    use crate::report::{CaseId, CaseResult, Outcome};

    #[test]
    fn init_refuses_a_run_with_errors() {
        let id: CaseId = "groq-suite:a".parse().unwrap();
        let message = "download failed".to_owned();
        let errored = [CaseResult::new(id, "a", Outcome::Error { message })];
        let error = check_initial_results("groq-suite", &errored).unwrap_err();
        assert!(error.to_string().contains("errored"), "{error}");
    }

    #[test]
    fn reasons_come_from_the_suite_or_the_flag_never_both() {
        let ids: Vec<CaseId> = vec!["client-unit:a".parse().unwrap()];
        let own = Some(vec!["milestone: Later".to_owned()]);
        assert_eq!(
            fail_reasons(own.clone(), None, &ids).unwrap(),
            ["milestone: Later"]
        );
        assert!(fail_reasons(own, Some("milestone: M1"), &ids).is_err());
        assert!(fail_reasons(None, None, &ids).is_err());
        assert_eq!(
            fail_reasons(None, Some("milestone: M2"), &ids).unwrap(),
            ["milestone: M2"]
        );
        let bad = Some(vec!["soon".to_owned()]);
        assert!(fail_reasons(bad, None, &ids).is_err());
    }

    #[test]
    fn init_refuses_own_code_suites() {
        for suite in ["lint", "unit"] {
            let error = init(suite, Some("milestone: M1")).unwrap_err();
            assert!(error.to_string().contains("not a registered"), "{error}");
        }
    }
}

//! One `cli-smoke` step: the pinned `sanity` CLI run once with the step's
//! arguments (and its own token, when it names one), bounded by
//! [`STEP_TIMEOUT`], its stdout and stderr logged under the run directory,
//! judged, and its captures recorded when it passes.

use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use tokio::sync::watch;

use super::capture::Captured;
use super::runner::SessionCtx;
use super::scenario::Step;
use super::verdict::{StepOutput, evaluate_step};
use super::workspace;
use crate::process::{Exit, run_bounded};
use crate::report::Outcome;

/// Wall-clock bound for a single CLI command step.
const STEP_TIMEOUT: Duration = Duration::from_mins(2);

/// Runs `step` of scenario `scenario_id` and judges it; a passing step's
/// captures are recorded in `captured` (a value it lacks fails it).
pub(super) async fn judged_step(
    scenario_id: &str,
    step: &Step,
    session_ctx: &SessionCtx<'_>,
    captured: &mut Captured,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<Outcome> {
    let output = run_cli_step(scenario_id, step, session_ctx, captured, interrupt).await?;
    let outcome = evaluate_step(step, &output, session_ctx.vars)?;
    if !matches!(outcome, Outcome::Pass) {
        return Ok(outcome);
    }
    Ok(match captured.record(step, &output.stdout) {
        Ok(()) => Outcome::Pass,
        Err(diff) => Outcome::Fail {
            expected: None,
            actual: None,
            diff,
        },
    })
}

/// The run's environment, with `step`'s own token when it names one.
fn step_env(
    step: &Step,
    session_ctx: &SessionCtx<'_>,
    captured: &Captured,
) -> Vec<(&'static str, String)> {
    let mut env = session_ctx.env.to_vec();
    if let Some(token) = &step.auth_token {
        let token = captured.expand(&session_ctx.vars.expand(token));
        for (name, value) in &mut env {
            if *name == "SANITY_AUTH_TOKEN" {
                value.clone_from(&token);
            }
        }
    }
    env
}

async fn run_cli_step(
    scenario_id: &str,
    step: &Step,
    session_ctx: &SessionCtx<'_>,
    captured: &Captured,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<StepOutput> {
    let stdout_path = session_ctx
        .log_dir
        .join(format!("{scenario_id}__{}.stdout.log", step.id));
    let stderr_path = session_ctx
        .log_dir
        .join(format!("{scenario_id}__{}.stderr.log", step.id));
    let stdout_file =
        std::fs::File::create(&stdout_path).with_context(|| format!("creating {stdout_path}"))?;
    let stderr_file =
        std::fs::File::create(&stderr_path).with_context(|| format!("creating {stderr_path}"))?;
    let args: Vec<String> = workspace::step_args(session_ctx.vars, scenario_id, step)?
        .iter()
        .map(|arg| captured.expand(arg))
        .collect();
    let env = step_env(step, session_ctx, captured);
    let mut command =
        workspace::sanity_command(&session_ctx.ws.sanity_bin, &session_ctx.ws.dir, &env, &args);
    command
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    let started = Instant::now();
    let exit = run_bounded(command, STEP_TIMEOUT, interrupt).await?;
    let elapsed = started.elapsed();
    let (exit_code, timed_out) = match exit {
        Exit::Finished(status) => (status.code(), false),
        Exit::TimedOut => (None, true),
    };
    let stdout =
        std::fs::read_to_string(&stdout_path).with_context(|| format!("reading {stdout_path}"))?;
    let stderr =
        std::fs::read_to_string(&stderr_path).with_context(|| format!("reading {stderr_path}"))?;
    Ok(StepOutput {
        exit_code,
        timed_out,
        elapsed,
        timeout: STEP_TIMEOUT,
        stdout,
        stderr,
    })
}

//! Repetitions of one load step (WPD §12.7: 3; report the median run and
//! the worst). Each repetition runs on a fresh database. A repetition
//! whose numbers are invalid (parity, tailer gaps, sequencer errors,
//! request errors, alerts, unplanned takeovers) fails the benchmark; with
//! `--certify`, one on a machine that was not quiet before, during or after
//! is discarded and run again, up to twice the requested count.

use anyhow::{Result, bail};

use super::super::env::{Ctx, Env};
use super::super::step::{Step, StepResult, run_step};
use crate::report::{Headline, out, print_repeats};
use crate::server::{BenchServer, Phase, QuietRun, Verdict, require_quiet};
use crate::setup::SchemaSpec;

/// The valid repetitions of a step (at least one).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Runs {
    /// The run gates are judged on: the median by G5 p99 (WPD §12.7).
    pub(crate) median: Headline,
    /// The worst run by G5 p99 (reported beside the median).
    pub(crate) worst: Headline,
    pub(crate) count: usize,
}

impl Runs {
    fn of(mut all: Vec<Headline>) -> Result<Self> {
        all.sort_by(|a, b| a.g5_p99.total_cmp(&b.g5_p99));
        let (Some(&median), Some(&worst)) = (all.get(all.len() / 2), all.last()) else {
            bail!("no valid run to report");
        };
        Ok(Self {
            median,
            worst,
            count: all.len(),
        })
    }
}

/// Runs `step` `--repeat` times on fresh databases of `spec`.
pub(crate) async fn repeated(ctx: &Ctx, spec: SchemaSpec, step: &Step) -> Result<Runs> {
    let quiet = BenchServer::load()?.quiet;
    let wanted = ctx.args.repeat.max(1);
    let mut all = Vec::new();
    let mut attempts = 0;
    while all.len() < wanted {
        attempts += 1;
        if attempts > 2 * wanted {
            bail!(
                "{}: only {} of {wanted} runs were quiet enough to keep",
                step.title,
                all.len()
            );
        }
        if ctx.args.certify {
            require_quiet(&quiet, Phase::Before).await?;
        }
        let env = Env::prepare(ctx, spec).await?;
        let gate = ctx.args.certify.then(QuietRun::start);
        let result = run_step(ctx, &env, step).await;
        env.finish(ctx).await?;
        let result: StepResult = result?;
        result.require_valid(&step.title)?;
        if let Some(gate) = gate {
            let (verdict, seen) = gate.finish(&quiet).await?;
            out(&format!("quiet gate: {seen}"));
            if let Verdict::Busy(why) = verdict {
                out(&format!(
                    "DISCARDED run {attempts} of {}: {why}",
                    step.title
                ));
                continue;
            }
        }
        all.push(result.headline);
    }
    let runs = Runs::of(all)?;
    if runs.count > 1 {
        print_repeats(&step.title, &runs.median, &runs.worst, runs.count);
    }
    Ok(runs)
}

/// Runs `run` once under the quiet gate when `--certify` (quiet before,
/// foreign CPU during, load after); a busy machine fails it (run again).
pub(crate) async fn certified_once<T>(
    ctx: &Ctx,
    what: &str,
    run: impl Future<Output = Result<T>>,
) -> Result<T> {
    if !ctx.args.certify {
        return run.await;
    }
    let quiet = BenchServer::load()?.quiet;
    require_quiet(&quiet, Phase::Before).await?;
    let gate = QuietRun::start();
    let value = run.await?;
    let (verdict, seen) = gate.finish(&quiet).await?;
    out(&format!("quiet gate: {seen}"));
    if let Verdict::Busy(why) = verdict {
        bail!("{what} ran on a busy machine ({why}): its timings are not valid; run it again");
    }
    Ok(value)
}

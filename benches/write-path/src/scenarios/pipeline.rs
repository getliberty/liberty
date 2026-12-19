//! The load benchmarks: B1 (D* commit knee, per layout), B2 (D*
//! pipeline), B8 (A, a rate sweep: its capacity), B10 (G9: a long snapshot
//! against the same load without one), B11 (asynchronous sequencer, also
//! under a server restart), and the WPD §8 gate presets with their
//! verdicts. Every step runs through `repeat`.

use anyhow::{Result, bail};

use super::env::Ctx;
use super::protocol::gates::{judge, judge_g9, preset};
use super::protocol::repeat::{Runs, repeated};
use super::step::Step;
use crate::cli::{B1_RATES, DocIdsIndex, Gate, WritePath};
use crate::layout::Layout;
use crate::report::{Headline, Verdict, out, progress, verdict_table};
use crate::setup::SchemaSpec;

/// G9's window (WPD §8: G2 with a 30-minute snapshot, judged at minute 30).
const G9_MINUTES: u64 = 35;

/// The schema of a load scenario on `path` with `datasets` datasets.
pub(crate) fn schema(ctx: &Ctx, path: WritePath, datasets: usize) -> SchemaSpec {
    SchemaSpec {
        layout: ctx.args.layout,
        path,
        doc_ids_index: DocIdsIndex::Gin,
        datasets,
    }
}

/// A rate sweep's rates: two light ones with `--smoke`, WPD's set when
/// none are given, else the given ones.
pub(crate) fn sweep_rates(ctx: &Ctx, rates: &[f64]) -> Vec<f64> {
    if ctx.args.smoke {
        vec![20.0, 50.0]
    } else if rates.is_empty() {
        B1_RATES.to_vec()
    } else {
        rates.to_vec()
    }
}

/// The share of the offered rate a sustained rate must achieve (harness
/// threshold; WPD's G2 uses the same 99%).
pub(crate) const CAPACITY_ACHIEVED: f64 = 0.99;

/// The highest offered rate a sweep sustained: its median run achieved
/// ≥ `CAPACITY_ACHIEVED` of the offer and shed nothing.
fn capacity(sweep: &[(f64, Runs)]) -> Option<f64> {
    sweep
        .iter()
        .filter(|(rate, runs)| {
            runs.median.achieved >= CAPACITY_ACHIEVED * rate && runs.median.shed == 0
        })
        .map(|(rate, _)| *rate)
        .reduce(f64::max)
}

async fn sweep(ctx: &Ctx, spec: SchemaSpec, rates: &[f64], base: &Step) -> Result<Option<f64>> {
    let mut results = Vec::new();
    for &rate in rates {
        let step = Step {
            title: format!("{} at {rate} tx/s", base.title),
            rate,
            ..base.clone()
        };
        results.push((rate, repeated(ctx, spec, &step).await?));
    }
    let cap = capacity(&results);
    out(&format!(
        "\n{}: capacity (highest rate with ≥ 99% achieved, nothing shed) = {}",
        base.title,
        cap.map_or_else(|| "none of the rates".to_owned(), |c| format!("{c} tx/s"))
    ));
    Ok(cap)
}

/// B1: `commit_txn` without sequencer or tailers, per layout, over
/// `rates`; the default layout's knee is D*'s capacity (G7).
pub(crate) async fn b1(ctx: &Ctx, rates: &[f64]) -> Result<Option<f64>> {
    out("\n## B1: D* commit_txn knee (no sequencer), per layout\n");
    let mut cap = None;
    for layout in Layout::ALL {
        let base = Step {
            sequencer: false,
            tailers: false,
            ..Step::pipeline(&format!("B1 {layout:?}"), 0.0)
        };
        let spec = SchemaSpec {
            layout,
            ..schema(ctx, WritePath::DStar, ctx.args.datasets)
        };
        let knee = sweep(ctx, spec, &sweep_rates(ctx, rates), &base).await?;
        if layout == ctx.args.layout {
            cap = knee;
        }
    }
    Ok(cap)
}

/// B8: fallback A over `rates`; its capacity (G7's `CAP_A`).
pub(crate) async fn b8(ctx: &Ctx, rates: &[f64]) -> Result<Option<f64>> {
    out("\n## B8: single writer A, rate sweep\n");
    let base = Step::pipeline("B8 A", 0.0);
    sweep(
        ctx,
        schema(ctx, WritePath::SingleWriter, ctx.args.datasets),
        &sweep_rates(ctx, rates),
        &base,
    )
    .await
}

/// B2: the D* pipeline at `--rate`.
pub(crate) async fn b2(ctx: &Ctx) -> Result<()> {
    let step = Step::pipeline("B2: D* pipeline", ctx.args.rate);
    out(&format!("\n## {}\n", step.title));
    repeated(ctx, schema(ctx, WritePath::DStar, ctx.args.datasets), &step).await?;
    Ok(())
}

/// B10 (G9): G2's preset load for `G9_MINUTES` (or `snapshot_secs`, a
/// reduced exploratory arm) with a REPEATABLE READ snapshot open, against
/// the same load without one.
pub(crate) async fn b10(ctx: &Ctx, snapshot_secs: Option<u64>) -> Result<Verdict> {
    out("\n## B10: G9, D* with a REPEATABLE READ snapshot open\n");
    if ctx.args.certify && snapshot_secs.is_some() {
        bail!(
            "B10: --snapshot-secs is exploratory; certification holds the snapshot {G9_MINUTES} min"
        );
    }
    let (rate, datasets) = gate_load(ctx, Gate::G2, None)?;
    let secs = snapshot_secs.unwrap_or(G9_MINUTES * 60);
    let duration = (!ctx.args.smoke).then(|| std::time::Duration::from_secs(secs));
    let spec = schema(ctx, WritePath::DStar, datasets);
    let without = repeated(
        ctx,
        spec,
        &Step::pipeline("B10 reference: no snapshot", rate),
    )
    .await?;
    let with = Step {
        hold_snapshot: true,
        duration,
        ..Step::pipeline("B10: snapshot held open", rate)
    };
    let with = repeated(ctx, spec, &with).await?;
    let verdict = judge_g9(&with.median, &without.median);
    verdict_table("gate", &[("G9 (median runs)", verdict.clone())]);
    Ok(verdict)
}

/// A gate's verdict on the median run, and that run.
#[derive(Debug, Clone)]
pub(crate) struct GateRun {
    pub(crate) verdict: Verdict,
    pub(crate) median: Headline,
}

impl GateRun {
    pub(crate) fn passed(&self) -> bool {
        matches!(self.verdict, Verdict::Pass(_))
    }
}

/// B11: B2 with the sequencer at `synchronous_commit = off`, then the same
/// under a server restart halfway (rule 3: B11 must pass G8). The G5 run.
pub(crate) async fn b11(ctx: &Ctx) -> Result<GateRun> {
    out("\n## B11: D* sequencer at synchronous_commit=off, at G5's preset\n");
    let (rate, datasets) = gate_load(ctx, Gate::G5, None)?;
    let mut gctx = ctx.clone();
    gctx.args.datasets = datasets;
    let ctx = &gctx;
    let spec = schema(ctx, WritePath::DStar, datasets);
    let plain = Step {
        async_sequencer: true,
        ..Step::pipeline("B11: asynchronous sequencer (G5 preset)", rate)
    };
    let runs = repeated(ctx, spec, &plain).await?;
    let g5 = GateRun {
        verdict: judge(Gate::G5, &runs.median),
        median: runs.median,
    };
    verdict_table("gate", &[("G5 with B11 (median)", g5.verdict.clone())]);
    if ctx.restart.is_none() {
        if ctx.args.certify {
            bail!("B11: the restart variant needs a server the bench may restart");
        }
        out(
            "B11 restart variant: NOT RUN (no way to restart this server; a dedicated bench server restarts itself)",
        );
        return Ok(g5);
    }
    let restart = Step {
        restart_at_half: true,
        async_sequencer: true,
        ..Step::pipeline(
            "B11: asynchronous sequencer, server restarted halfway (G8)",
            rate,
        )
    };
    repeated(ctx, spec, &restart).await?;
    Ok(g5)
}

/// Smoke runs cap a preset's rate (they only show the harness works).
const SMOKE_MAX_RATE: f64 = 50.0;

/// The rate and dataset count of `gate`'s preset (capped under `--smoke`).
fn gate_load(ctx: &Ctx, gate: Gate, capacity: Option<f64>) -> Result<(f64, usize)> {
    let Some((rate, datasets)) = preset(gate, capacity) else {
        bail!("G7 needs the measured capacity (--capacity, or `all` derives it from B1/B8)")
    };
    let rate = if ctx.args.smoke {
        rate.min(SMOKE_MAX_RATE)
    } else {
        rate
    };
    Ok((rate, datasets))
}

/// A WPD §8 gate preset on `path`; its verdict on the median run.
pub(crate) async fn gate(
    ctx: &Ctx,
    gate: Gate,
    path: WritePath,
    capacity: Option<f64>,
) -> Result<GateRun> {
    let (rate, datasets) = gate_load(ctx, gate, capacity)?;
    let mut gctx = ctx.clone();
    gctx.args.datasets = datasets;
    if gate == Gate::G6 {
        gctx.args.hot_docs = Some(1);
        gctx.args.if_revision_ratio = 0.5;
    }
    let step = Step {
        checkpoint_at_half: gate == Gate::G2,
        ..Step::pipeline(&format!("{gate:?} on {path:?}"), rate)
    };
    out(&format!("\n## Gate {gate:?} on {path:?}\n"));
    progress(&format!(
        "gate {gate:?}: {rate} tx/s, {datasets} dataset(s)"
    ));
    let runs = repeated(&gctx, schema(&gctx, path, datasets), &step).await?;
    let verdict = judge(gate, &runs.median);
    verdict_table(
        "gate",
        &[
            (&*format!("{gate:?} on {path:?} (median)"), verdict.clone()),
            (
                &*format!("{gate:?} on {path:?} (worst)"),
                judge(gate, &runs.worst),
            ),
        ],
    );
    Ok(GateRun {
        verdict,
        median: runs.median,
    })
}

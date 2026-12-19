//! `all`: the certifying protocol of WPD §12 in its order (B1 → B2 → B5,
//! B8 → B12, the gates for both paths, B10, B11), then B6, B7, B13, the
//! read workloads and the §13 claims, and finally the decision rules of
//! §12 applied to the gate verdicts. A benchmark that fails stops nothing
//! else, but the run fails at the end and the decision says which inputs
//! are missing.

use std::collections::BTreeMap;

use anyhow::{Result, bail};

use super::super::env::Ctx;
use super::super::faults::G8;
use super::super::pipeline::{GateRun, b1, b2, b8, b10, b11, gate};
use super::super::{failover, faults, history, notify, reads, wal_cost};
use super::caveats::caveats;
use crate::claims::claims;
use crate::cli::{Gate, WritePath};
use crate::report::{Verdict, out, progress};
use crate::server::BenchServer;

/// The gates rule 3 needs D* to pass, in §12 order.
const GATES: [Gate; 6] = [Gate::G5, Gate::G5c, Gate::G2, Gate::G3, Gate::G6, Gate::G7];

/// What the decision reads.
#[derive(Debug, Default)]
struct Evidence {
    /// B5 (D*): G8.
    g8: Option<G8>,
    /// B10: G9.
    g9: Option<Verdict>,
    gates: BTreeMap<(WritePath, Gate), GateRun>,
    /// B11: D*'s G5 with the asynchronous sequencer (its G8 run passed
    /// when present: an invalid run fails the benchmark).
    b11: Option<GateRun>,
}

/// Runs everything; fails if any benchmark failed.
pub(crate) async fn all(ctx: &Ctx) -> Result<()> {
    let mut failed = Vec::new();
    let mut ev = Evidence::default();
    let mut note = |name: &str, result: Result<()>| {
        if let Err(error) = result {
            out(&format!("\n**{name} FAILED: {error:#}**"));
            failed.push(name.to_owned());
        }
    };
    progress("== claims");
    note("claims", claims(ctx).await);
    progress("== B1");
    let cap_d = match b1(ctx, &[]).await {
        Ok(cap) => cap,
        Err(error) => {
            note("B1", Err(error));
            None
        }
    };
    progress("== B2");
    note("B2", b2(ctx).await);
    progress("== B5");
    let g8 = faults::g8(ctx).await;
    match &g8 {
        G8::Pass => {}
        G8::Fail(why) => note("B5", Err(anyhow::anyhow!("G8 failed: {why}"))),
        G8::Undecided(why) => note("B5", Err(anyhow::anyhow!("G8 undecided: {why}"))),
    }
    ev.g8 = Some(g8);
    progress("== B8");
    let cap_a = match b8(ctx, &[]).await {
        Ok(cap) => cap,
        Err(error) => {
            note("B8", Err(error));
            None
        }
    };
    progress("== B12");
    note("B12", failover::b12(ctx).await);
    for (path, cap) in [(WritePath::DStar, cap_d), (WritePath::SingleWriter, cap_a)] {
        for g in GATES {
            progress(&format!("== gate {g:?} on {path:?}"));
            match gate(ctx, g, path, cap).await {
                Ok(run) => {
                    ev.gates.insert((path, g), run);
                }
                Err(error) => note(&format!("gate {g:?} on {path:?}"), Err(error)),
            }
        }
    }
    progress("== B10");
    match b10(ctx, None).await {
        Ok(verdict) => ev.g9 = Some(verdict),
        Err(error) => note("B10", Err(error)),
    }
    progress("== B11");
    match b11(ctx).await {
        Ok(run) => ev.b11 = Some(run),
        Err(error) => note("B11", Err(error)),
    }
    progress("== B6");
    note("B6", notify::b6(ctx).await);
    progress("== B7");
    note("B7", wal_cost::b7(ctx).await);
    progress("== B13");
    note("B13", history::b13(ctx).await);
    progress("== reads");
    note("reads", reads::reads(ctx).await);
    out(&decide(&ev));
    out(&caveats(ctx.platform.as_ref(), &BenchServer::load()?));
    if failed.is_empty() {
        Ok(())
    } else {
        bail!("failed: {}", failed.join(", "))
    }
}

fn passed(ev: &Evidence, path: WritePath, g: Gate) -> Option<bool> {
    ev.gates.get(&(path, g)).map(GateRun::passed)
}

fn g5_p99(ev: &Evidence, path: WritePath) -> Option<f64> {
    ev.gates.get(&(path, Gate::G5)).map(|r| r.median.g5_p99)
}

/// A's G5 p99 lower than `d`'s by more than 25% and more than 5 ms.
fn a_clearly_faster(a: f64, d: f64) -> bool {
    d - a > 0.25 * d && d - a > 5.0
}

/// WPD §12's decision rules, in order, on `ev`; the text says which rule
/// decided and on what, or which inputs are missing.
fn decide(ev: &Evidence) -> String {
    use WritePath::{DStar, SingleWriter};
    let head = "\n## Decision (WPD §12 rules, median runs)\n\n";
    match &ev.g8 {
        None => return format!("{head}undecided: B5 (G8) did not run"),
        Some(G8::Undecided(why)) => {
            return format!(
                "{head}undecided: B5 could not judge G8 ({why}); the run is invalid, rerun B5"
            );
        }
        Some(G8::Fail(why)) => return format!("{head}rule 1: D* failed G8 ({why}) → **A**"),
        Some(G8::Pass) => {}
    }
    match &ev.g9 {
        None => return format!("{head}undecided: B10 (G9) did not run"),
        Some(Verdict::Fail(why)) => {
            return format!(
                "{head}rule 2: D* failed G9 ({why}) → **A**, unless the §11.2 fix repairs it in one iteration (owner)"
            );
        }
        Some(_) => {}
    }
    let dstar: Vec<Option<bool>> = GATES.iter().map(|&g| passed(ev, DStar, g)).collect();
    if dstar.iter().any(Option::is_none) {
        return format!("{head}undecided: a D* gate did not run ({dstar:?} for {GATES:?})");
    }
    let (Some(d5), Some(a5)) = (g5_p99(ev, DStar), g5_p99(ev, SingleWriter)) else {
        return format!("{head}undecided: G5 did not run on both paths");
    };
    if dstar.iter().all(|p| *p == Some(true)) {
        if !a_clearly_faster(a5, d5) {
            return format!(
                "{head}rule 3: D* passes every gate; A's G5 p99 {a5:.2} ms is not lower than D*'s {d5:.2} by > 25% and > 5 ms → **D***"
            );
        }
        return match &ev.b11 {
            Some(b11) if !a_clearly_faster(a5, b11.median.g5_p99) => format!(
                "{head}rule 3: A's G5 p99 {a5:.2} beats D*'s {d5:.2}; D* with B11 ({:.2}, passed G8) closes the gap → **D***",
                b11.median.g5_p99
            ),
            Some(b11) => format!(
                "{head}rule 3: A's G5 p99 {a5:.2} beats D*'s {d5:.2}, and B11 ({:.2}) does not close the gap → **A**",
                b11.median.g5_p99
            ),
            None => {
                format!("{head}rule 3: A is clearly faster on G5 and B11 did not run → undecided")
            }
        };
    }
    let d_g5 =
        passed(ev, DStar, Gate::G5) == Some(true) && passed(ev, DStar, Gate::G5c) == Some(true);
    let a_g5 = passed(ev, SingleWriter, Gate::G5) == Some(true)
        && passed(ev, SingleWriter, Gate::G5c) == Some(true);
    if !d_g5 && a_g5 {
        return format!("{head}rule 4: D* fails G5 or G5c and A passes both → **A**");
    }
    if passed(ev, DStar, Gate::G5) == Some(false)
        && passed(ev, SingleWriter, Gate::G5) == Some(false)
    {
        return format!(
            "{head}rule 5: both fail G5 (this host's fsync dominates) → re-run on the reference Linux NVMe host; meanwhile build on **D***"
        );
    }
    format!("{head}no rule applies (D* gates {dstar:?} for {GATES:?}): the owner decides")
}

#[cfg(test)]
mod tests {
    use super::{Evidence, GATES, decide};
    use crate::cli::WritePath;
    use crate::report::{Headline, Verdict};
    use crate::scenarios::faults::G8;
    use crate::scenarios::pipeline::GateRun;

    fn run(pass: bool, g5_p99: f64) -> GateRun {
        GateRun {
            verdict: if pass {
                Verdict::Pass(String::new())
            } else {
                Verdict::Fail(String::new())
            },
            median: Headline {
                g5_p99,
                ..Headline::default()
            },
        }
    }

    fn evidence(d_pass: bool, d5: f64, a5: f64) -> Evidence {
        let mut ev = Evidence {
            g8: Some(G8::Pass),
            g9: Some(Verdict::Pass(String::new())),
            ..Evidence::default()
        };
        for g in GATES {
            ev.gates.insert((WritePath::DStar, g), run(d_pass, d5));
            ev.gates.insert((WritePath::SingleWriter, g), run(true, a5));
        }
        ev
    }

    #[test]
    fn the_rules_apply_in_order() {
        assert!(decide(&evidence(true, 20.0, 18.0)).contains("rule 3"));
        assert!(decide(&evidence(true, 20.0, 18.0)).contains("**D***"));
        assert!(decide(&evidence(false, 40.0, 18.0)).contains("rule 4"));
        let mut broken = evidence(true, 20.0, 18.0);
        broken.g8 = Some(G8::Fail("parity".to_owned()));
        assert!(decide(&broken).contains("rule 1"));
        let mut bloated = evidence(true, 20.0, 18.0);
        bloated.g9 = Some(Verdict::Fail("x".to_owned()));
        assert!(decide(&bloated).contains("rule 2"));
    }

    #[test]
    fn a_harness_error_in_b5_never_decides_for_a() {
        let mut ev = evidence(true, 20.0, 18.0);
        ev.g8 = Some(G8::Undecided("connection refused".to_owned()));
        let text = decide(&ev);
        assert!(text.contains("undecided"), "{text}");
        assert!(
            !text.contains("**A**") && !text.contains("rule 1"),
            "{text}"
        );
        ev.g8 = None;
        assert!(decide(&ev).contains("undecided"));
    }

    #[test]
    fn a_clearly_faster_a_needs_b11_to_keep_d_star() {
        let mut ev = evidence(true, 30.0, 10.0);
        assert!(decide(&ev).contains("undecided"));
        ev.b11 = Some(run(true, 12.0));
        assert!(decide(&ev).contains("**D***"));
        ev.b11 = Some(run(true, 25.0));
        assert!(decide(&ev).contains("**A**"));
    }
}

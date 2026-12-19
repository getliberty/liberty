//! The gates of WPD §8 as pass/fail rules over a run's `Headline`, with
//! §12's laptop normalisation (`f99` = the `pg_stat_io` WAL fsync mean × 3)
//! and G9. Every verdict names its inputs, so the decision document can
//! show why a gate passed.

use crate::cli::Gate;
use crate::report::{Headline, Verdict};

/// G5c and G9 "no drift": the last measured minute's G5 p99 may exceed the
/// first minute's by this factor plus `DRIFT_SLACK_MS`. WPD names no
/// number; this is the harness's reading, stated in every verdict.
pub(crate) const DRIFT_FACTOR: f64 = 1.25;
/// See [`DRIFT_FACTOR`].
pub(crate) const DRIFT_SLACK_MS: f64 = 2.0;
/// G7 "admitted p99 bounded": the last minute's ack p99 may exceed the
/// first minute's by this factor (a queue that grows fails it).
pub(crate) const BOUNDED_FACTOR: f64 = 2.0;
/// G7 recovery: the backlog must clear within this many seconds after the
/// overload ends (WPD §8: recovery ≤ 10 s).
pub(crate) const RECOVERY_SECS: f64 = 10.0;

/// The preset of a gate: offered rate (tx/s over all datasets) and datasets.
pub(crate) fn preset(gate: Gate, capacity: Option<f64>) -> Option<(f64, usize)> {
    Some(match gate {
        Gate::G5 => (200.0, 1),
        Gate::G5c | Gate::G2 => (500.0, 1),
        Gate::G3 => (8.0 * 250.0, 8),
        Gate::G6 => (50.0, 1),
        Gate::G7 => (2.0 * capacity?, 1),
    })
}

/// The latency bound `max(base, k·f99 + c)` (§12), and how it was found.
fn normalised(base: f64, k: f64, c: f64, f99: Option<f64>) -> (f64, String) {
    match f99 {
        Some(f) => {
            let laptop = k * f + c;
            (
                base.max(laptop),
                format!("max({base}, {k}·f99 {f:.2} + {c} = {laptop:.2})"),
            )
        }
        None => (
            base,
            format!("{base} (no f99: pg_stat_io fsync time missing)"),
        ),
    }
}

fn no_drift(first: f64, last: f64) -> (bool, String) {
    let bound = first * DRIFT_FACTOR + DRIFT_SLACK_MS;
    (
        last <= bound,
        format!(
            "last-minute G5 p99 {last:.2} ≤ {DRIFT_FACTOR}·first {first:.2} + {DRIFT_SLACK_MS} = {bound:.2}"
        ),
    )
}

fn verdict(pass: bool, inputs: &[String]) -> Verdict {
    let text = inputs.join("; ");
    if pass {
        Verdict::Pass(text)
    } else {
        Verdict::Fail(text)
    }
}

/// `gate`'s verdict on run `h`.
pub(crate) fn judge(gate: Gate, h: &Headline) -> Verdict {
    match gate {
        Gate::G5 => {
            let (bound, how) = normalised(30.0, 4.0, 10.0, h.f99);
            verdict(
                h.g5_p50 <= 8.0 && h.g5_p99 <= bound,
                &[
                    format!("G5 p50 {:.2} ≤ 8", h.g5_p50),
                    format!("G5 p99 {:.2} ≤ {how}", h.g5_p99),
                ],
            )
        }
        Gate::G5c => {
            let (bound, how) = normalised(50.0, 6.0, 15.0, h.f99);
            let (steady, drift) = no_drift(h.g5_first_p99, h.g5_last_p99);
            verdict(
                h.g5_p99 <= bound && steady,
                &[format!("G5 p99 {:.2} ≤ {how}", h.g5_p99), drift],
            )
        }
        Gate::G2 => verdict(
            h.achieved >= 0.99 * h.offered && h.ack_p99 <= 20.0 && h.checkpoints >= 1,
            &[
                format!("achieved {:.1} ≥ 99% of {:.0}", h.achieved, h.offered),
                format!("ack p99 {:.2} ≤ 20", h.ack_p99),
                format!("checkpoints in the run {} ≥ 1", h.checkpoints),
            ],
        ),
        Gate::G3 => verdict(h.g5_p99 <= 50.0, &[format!("G5 p99 {:.2} ≤ 50", h.g5_p99)]),
        Gate::G6 => verdict(
            h.g5_p99 <= 50.0 && h.wrong_409 == 0,
            &[
                format!("G5 p99 {:.2} ≤ 50", h.g5_p99),
                format!("wrong 409s {} = 0", h.wrong_409),
            ],
        ),
        Gate::G7 => {
            let bound = h.ack_first_p99 * BOUNDED_FACTOR;
            verdict(
                h.ack_last_p99 <= bound && h.drain_secs <= RECOVERY_SECS,
                &[
                    format!(
                        "admitted: last-minute ack p99 {:.2} ≤ {BOUNDED_FACTOR}·first {:.2}",
                        h.ack_last_p99, h.ack_first_p99
                    ),
                    format!("shed {}", h.shed),
                    format!(
                        "recovery (backlog cleared after the overload) {:.2} s ≤ {RECOVERY_SECS}",
                        h.drain_secs
                    ),
                ],
            )
        }
    }
}

/// G9 (B10): with the snapshot open, the last minute's G5 p99 ≤ 2× the
/// same load's without it, and the sequencer call p99 ≤ 20 ms.
pub(crate) fn judge_g9(with_snapshot: &Headline, without: &Headline) -> Verdict {
    let bound = 2.0 * without.g5_p99;
    verdict(
        with_snapshot.g5_last_p99 <= bound && with_snapshot.cycle_p99 <= 20.0,
        &[
            format!(
                "last-minute G5 p99 {:.2} ≤ 2 × no-snapshot {:.2}",
                with_snapshot.g5_last_p99, without.g5_p99
            ),
            format!("sequencer call p99 {:.2} ≤ 20", with_snapshot.cycle_p99),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::{judge, judge_g9};
    use crate::cli::Gate;
    use crate::report::{Headline, Verdict};

    fn passed(v: &Verdict) -> bool {
        matches!(v, Verdict::Pass(_))
    }

    #[test]
    fn g5_uses_the_laptop_bound_only_when_it_is_larger() {
        let h = Headline {
            g5_p50: 5.0,
            g5_p99: 35.0,
            ..Headline::default()
        };
        assert!(!passed(&judge(Gate::G5, &h)), "35 > 30, no f99");
        let slow_disk = Headline {
            f99: Some(7.0),
            ..h
        };
        assert!(passed(&judge(Gate::G5, &slow_disk)), "35 ≤ 4·7 + 10 = 38");
        let fast_disk = Headline {
            f99: Some(1.0),
            ..h
        };
        assert!(!passed(&judge(Gate::G5, &fast_disk)), "bound stays 30");
    }

    #[test]
    fn g2_needs_throughput_ack_and_a_checkpoint() {
        let h = Headline {
            offered: 500.0,
            achieved: 498.0,
            ack_p99: 12.0,
            checkpoints: 1,
            ..Headline::default()
        };
        assert!(passed(&judge(Gate::G2, &h)));
        assert!(!passed(&judge(
            Gate::G2,
            &Headline {
                checkpoints: 0,
                ..h
            }
        )));
        assert!(!passed(&judge(
            Gate::G2,
            &Headline {
                achieved: 480.0,
                ..h
            }
        )));
    }

    #[test]
    fn g5c_fails_on_drift_and_g7_on_a_slow_recovery() {
        let h = Headline {
            g5_p99: 20.0,
            g5_first_p99: 10.0,
            g5_last_p99: 30.0,
            ..Headline::default()
        };
        assert!(!passed(&judge(Gate::G5c, &h)));
        let g7 = Headline {
            ack_first_p99: 10.0,
            ack_last_p99: 12.0,
            drain_secs: 11.0,
            ..Headline::default()
        };
        assert!(!passed(&judge(Gate::G7, &g7)));
        assert!(passed(&judge(
            Gate::G7,
            &Headline {
                drain_secs: 1.0,
                ..g7
            }
        )));
    }

    #[test]
    fn g9_compares_with_the_same_load_without_a_snapshot() {
        let without = Headline {
            g5_p99: 10.0,
            ..Headline::default()
        };
        let with = Headline {
            g5_last_p99: 19.0,
            cycle_p99: 5.0,
            ..Headline::default()
        };
        assert!(passed(&judge_g9(&with, &without)));
        assert!(!passed(&judge_g9(
            &Headline {
                g5_last_p99: 21.0,
                ..with
            },
            &without
        )));
    }
}

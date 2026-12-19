//! When a run's numbers are not valid (review I4): every signal that the
//! system misbehaved during the run fails it, not just a failed parity
//! check. A planned fault (a node kill, a server restart) excuses only
//! what that fault must cause: a lease takeover, pending-age alerts,
//! events a killed node's tailer never saw, and (restart only) request and
//! sequencer connection errors. A chain assertion (OL900) and a tailer gap
//! are never excused.

use std::collections::BTreeMap;

use super::spec::Step;
use crate::check::Parity;

/// The signals of one run.
#[derive(Debug)]
pub(crate) struct Signals<'a> {
    pub(crate) step: &'a Step,
    pub(crate) parity: Option<&'a Parity>,
    pub(crate) tail_gaps: u64,
    pub(crate) sequencer_errors: &'a BTreeMap<String, u64>,
    pub(crate) pending_alerts: u64,
    pub(crate) request_errors: &'a BTreeMap<String, u64>,
    pub(crate) unobserved: u64,
    /// A: final lease epoch per dataset (each started at 1).
    pub(crate) epochs: &'a [(i32, i64)],
}

/// The SQLSTATE of a broken revision chain in the sequencer.
const CHAIN_BROKEN: &str = "OL900";

impl Signals<'_> {
    /// Every reason the run is invalid (empty: valid).
    pub(crate) fn invalid(&self) -> Vec<String> {
        let mut out = Vec::new();
        let fault = self.step.planned_fault();
        let restart = self.step.restart_at_half;
        if let Some(parity) = self.parity
            && !parity.passed()
        {
            out.push(parity.line());
        }
        if self.tail_gaps > 0 {
            out.push(format!("{} tailer gaps", self.tail_gaps));
        }
        let chain: u64 = self
            .sequencer_errors
            .iter()
            .filter(|(e, _)| e.contains(CHAIN_BROKEN))
            .map(|(_, n)| n)
            .sum();
        if chain > 0 {
            out.push(format!(
                "{chain} sequencer chain assertions ({CHAIN_BROKEN})"
            ));
        }
        if !restart && chain == 0 && !self.sequencer_errors.is_empty() {
            out.push(format!("sequencer errors {:?}", self.sequencer_errors));
        }
        if !restart && !self.request_errors.is_empty() {
            out.push(format!("request errors {:?}", self.request_errors));
        }
        if !fault && self.pending_alerts > 0 {
            out.push(format!(
                "{} pending-age alerts (a transaction waited > 2 s for its seq)",
                self.pending_alerts
            ));
        }
        if !fault && self.step.tailers && self.unobserved > 0 {
            out.push(format!(
                "{} committed transactions never reached another node's tailer",
                self.unobserved
            ));
        }
        let takeovers: i64 = self.epochs.iter().map(|(_, e)| e - 1).sum();
        if !fault && takeovers > 0 {
            out.push(format!(
                "{takeovers} lease takeovers without a planned failover (final epochs {:?})",
                self.epochs
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::Signals;
    use crate::scenarios::step::Step;

    fn signals<'a>(
        step: &'a Step,
        errors: &'a BTreeMap<String, u64>,
        epochs: &'a [(i32, i64)],
    ) -> Signals<'a> {
        Signals {
            step,
            parity: None,
            tail_gaps: 0,
            sequencer_errors: errors,
            pending_alerts: 0,
            request_errors: errors,
            unobserved: 0,
            epochs,
        }
    }

    #[test]
    fn a_takeover_invalidates_a_run_without_a_planned_failover() {
        let none = BTreeMap::new();
        let plain = Step::pipeline("B8", 10.0);
        assert_eq!(
            signals(&plain, &none, &[(1, 1)]).invalid(),
            Vec::<String>::new()
        );
        assert_eq!(signals(&plain, &none, &[(1, 2)]).invalid().len(), 1);
        let failover = Step {
            kill_at_half: true,
            ..plain
        };
        assert_eq!(
            signals(&failover, &none, &[(1, 2)]).invalid(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_chain_assertion_is_never_excused() {
        let chain = BTreeMap::from([("OL900: chain broken".to_owned(), 1)]);
        let restart = Step {
            restart_at_half: true,
            ..Step::pipeline("B11", 10.0)
        };
        let mut s = signals(&restart, &chain, &[]);
        s.request_errors = &chain;
        let invalid = s.invalid();
        assert_eq!(invalid.len(), 1, "{invalid:?}");
        assert!(invalid[0].contains("OL900"));
    }

    #[test]
    fn tailer_gaps_and_alerts_invalidate() {
        let none = BTreeMap::new();
        let step = Step::pipeline("B2", 10.0);
        let mut s = signals(&step, &none, &[]);
        s.tail_gaps = 1;
        s.pending_alerts = 3;
        assert_eq!(s.invalid().len(), 2);
    }
}

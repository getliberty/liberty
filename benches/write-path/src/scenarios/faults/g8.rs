//! G8 as B5 decides it (WPD §8, §12 rule 1): a typed outcome, so a
//! harness error leaves the decision open and can never read as "D*
//! failed".

use anyhow::Result;

use crate::scenarios::step::StepResult;

/// G8's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum G8 {
    /// Every probe passed and the load step's parity check passed.
    Pass,
    /// A probe failed or the parity check failed: D* lost or doubled work.
    Fail(String),
    /// B5 could not judge (an error, or a run invalid for another reason):
    /// the decision stays open and the run is invalid.
    Undecided(String),
}

impl G8 {
    /// From the probes' failure count and the load step's result.
    pub(crate) fn judge(failed_probes: usize, load: &Result<StepResult>) -> Self {
        if failed_probes > 0 {
            return Self::Fail(format!("{failed_probes} fault probe(s) failed"));
        }
        match load {
            Err(error) => Self::Undecided(format!("{error:#}")),
            Ok(result) => match (&result.parity_failure, result.invalid.is_empty()) {
                (Some(parity), _) => Self::Fail(parity.clone()),
                (None, true) => Self::Pass,
                (None, false) => Self::Undecided(result.invalid.join("; ")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::G8;
    use crate::report::Headline;
    use crate::scenarios::step::StepResult;

    fn result(parity_failure: Option<&str>, invalid: &[&str]) -> StepResult {
        StepResult {
            headline: Headline::default(),
            invalid: invalid.iter().map(|s| (*s).to_owned()).collect(),
            epochs: Vec::new(),
            parity_failure: parity_failure.map(str::to_owned),
        }
    }

    #[test]
    fn only_probes_and_parity_fail_g8_everything_else_is_undecided() {
        assert_eq!(G8::judge(0, &Ok(result(None, &[]))), G8::Pass);
        assert!(matches!(G8::judge(1, &Ok(result(None, &[]))), G8::Fail(_)));
        assert!(matches!(
            G8::judge(0, &Ok(result(Some("parity FAIL"), &["parity FAIL"]))),
            G8::Fail(_)
        ));
        assert!(matches!(
            G8::judge(0, &Ok(result(None, &["3 pending-age alerts"]))),
            G8::Undecided(_)
        ));
        assert!(matches!(
            G8::judge(0, &Err(anyhow!("connection refused"))),
            G8::Undecided(_)
        ));
    }
}

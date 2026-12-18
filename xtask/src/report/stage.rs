//! The stages of the verification ladder.

use std::fmt;
use std::time::Duration;

use clap::ValueEnum as _;
use serde::{Deserialize, Serialize};

/// A stage of the ladder, serialized by its kebab-case name. The order only
/// sequences a run: cheap, local stages first.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// fmt, clippy, tidy, doc tests, cargo-deny, cargo-shear and typos.
    Lint,
    /// The workspace's own tests, via nextest.
    Unit,
    /// In-process upstream suites, e.g. the GROQ test suite.
    Conformance,
    Contract,
    Differential,
    ClientIntegration,
    E2e,
    Perf,
}

impl Stage {
    /// Every stage, in run order.
    pub fn all() -> &'static [Self] {
        Self::value_variants()
    }

    /// The highest stage a plain `cargo xtask verify` runs: the fast loop.
    pub const DEFAULT_UP_TO: Self = Self::Contract;

    /// What one in-process case of this stage may cost before the runner
    /// reports it as a `timeout` failure: the one home of these numbers.
    /// `None` for the stages whose runners bound their cases themselves
    /// (nextest, Playwright) or that run no cases yet.
    ///
    /// The verdict is the case thread's CPU time against `cpu`, so it does
    /// not move with the machine's load or `--jobs`; `wall` is only the
    /// backstop for a case that never ends (it cannot report its CPU time).
    /// The budget catches hangs and runaway work. It is not a performance
    /// target: speed is held by work-count tests in the crates. Fix a slow
    /// case; never raise the budget to get green.
    pub const fn case_budget(self) -> Option<CaseBudget> {
        match self {
            Self::Conformance => Some(CaseBudget::new(
                Duration::from_secs(30),
                Duration::from_secs(300),
            )),
            Self::Lint
            | Self::Unit
            | Self::Contract
            | Self::Differential
            | Self::ClientIntegration
            | Self::E2e
            | Self::Perf => None,
        }
    }

    /// The kebab-case name, as on the command line and in reports.
    pub fn name(self) -> String {
        self.to_possible_value()
            .map_or_else(String::new, |value| value.get_name().to_owned())
    }
}

/// What one case may cost ([`Stage::case_budget`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaseBudget {
    cpu: Duration,
    wall: Duration,
}

impl CaseBudget {
    /// `cpu` of the case thread's CPU time (the verdict), and `wall` of wall
    /// time before a case that has not ended counts as hung (the backstop;
    /// keep it a generous multiple of `cpu`).
    pub const fn new(cpu: Duration, wall: Duration) -> Self {
        Self { cpu, wall }
    }

    /// The CPU time a case may use.
    pub const fn cpu(self) -> Duration {
        self.cpu
    }

    /// The wall time after which a case that has not ended is hung.
    pub const fn wall(self) -> Duration {
        self.wall
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::Stage;

    #[test]
    fn stage_serializes_by_its_command_line_name() {
        for stage in Stage::all() {
            let json = serde_json::to_string(stage).unwrap();
            assert_eq!(json, format!("\"{stage}\""));
        }
        assert_eq!(Stage::ClientIntegration.name(), "client-integration");
        assert!(serde_json::from_str::<Stage>("\"layer-1\"").is_err());
    }
}

//! What one load step is (the knobs of WPD §9's matrix) and what it
//! produced.

use std::time::Duration;

use crate::report::Headline;

/// One load step. Each switch is an independent knob of WPD §9's matrix.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent scenario switches, named at every use"
)]
pub(crate) struct Step {
    pub(crate) title: String,
    pub(crate) rate: f64,
    pub(crate) sequencer: bool,
    pub(crate) async_sequencer: bool,
    pub(crate) enqueue: bool,
    pub(crate) tailers: bool,
    /// B10: hold a REPEATABLE READ snapshot open during the load.
    pub(crate) hold_snapshot: bool,
    /// Run the parity check afterwards (needs sequencing).
    pub(crate) check: bool,
    /// G2: issue one CHECKPOINT halfway through the measured window.
    pub(crate) checkpoint_at_half: bool,
    /// B5/B12: kill a node halfway (A: the owner of the first dataset;
    /// D*: node 1's sequencer, sweeper and tailer).
    pub(crate) kill_at_half: bool,
    /// B5/B11: restart the Postgres server halfway (`Ctx::restart`).
    pub(crate) restart_at_half: bool,
    /// The measured window, when not `--duration-secs` (G9: 35 min).
    pub(crate) duration: Option<Duration>,
}

impl Step {
    /// The full pipeline (writers, sequencers, tailers) at `rate`.
    pub(crate) fn pipeline(title: &str, rate: f64) -> Self {
        Self {
            title: title.to_owned(),
            rate,
            sequencer: true,
            async_sequencer: false,
            enqueue: true,
            tailers: true,
            hold_snapshot: false,
            check: true,
            checkpoint_at_half: false,
            kill_at_half: false,
            restart_at_half: false,
            duration: None,
        }
    }

    /// Whether the step injects a fault on purpose (then a lease takeover
    /// and a pending-age alert are expected, not invalidating).
    pub(crate) fn planned_fault(&self) -> bool {
        self.kill_at_half || self.restart_at_half
    }
}

/// What a step produced.
#[derive(Debug)]
pub(crate) struct StepResult {
    pub(crate) headline: Headline,
    /// Why the run's numbers are not valid (empty: valid). See
    /// `validity.rs`.
    pub(crate) invalid: Vec<String>,
    /// A: the final lease epoch per dataset.
    pub(crate) epochs: Vec<(i32, i64)>,
    /// The parity check's report when it ran and failed (G8).
    pub(crate) parity_failure: Option<String>,
}

impl StepResult {
    /// `Err` naming every reason when the run is not valid.
    pub(crate) fn require_valid(&self, title: &str) -> anyhow::Result<()> {
        if self.invalid.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(
                "{title}: the run has no valid numbers: {}",
                self.invalid.join("; ")
            )
        }
    }
}

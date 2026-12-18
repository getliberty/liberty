//! How many `verify` runs of this repository may do heavy work at once: the
//! one home of that number.

use std::num::NonZeroUsize;
use std::time::Duration;

use anyhow::Context as _;

/// The per-repository verify budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SlotPolicy {
    /// Verify runs that may hold a slot at once, across every checkout of
    /// the repository. Each run already uses every core (cargo jobs, nextest
    /// threads, the case pool), so more runs only add contention; two let
    /// one run's serial phases (linking, dataset loading, tidy) overlap the
    /// other's parallel ones.
    pub(crate) capacity: NonZeroUsize,
    /// How often a waiting run checks the slots again.
    pub(crate) poll: Duration,
}

/// Overrides [`SlotPolicy::capacity`], e.g. `1` on a laptop, more on a
/// large runner.
pub(crate) const CAPACITY_ENV: &str = "LIBERTY_VERIFY_SLOTS";

impl SlotPolicy {
    pub(crate) const DEFAULT: Self = Self {
        capacity: NonZeroUsize::new(2).expect("2 is not zero"),
        poll: crate::lock::POLL,
    };

    /// The policy, with [`CAPACITY_ENV`] applied when it is set.
    pub(crate) fn load() -> anyhow::Result<Self> {
        Self::parse(crate::process::env_var(CAPACITY_ENV)?.as_deref())
    }

    /// The policy with `capacity` (the variable's text) applied.
    pub(crate) fn parse(capacity: Option<&str>) -> anyhow::Result<Self> {
        let Some(text) = capacity else {
            return Ok(Self::DEFAULT);
        };
        let capacity = text.trim().parse::<NonZeroUsize>().with_context(|| {
            format!("${CAPACITY_ENV} is `{text}`; set it to a whole number of at least 1")
        })?;
        Ok(Self {
            capacity,
            ..Self::DEFAULT
        })
    }
}

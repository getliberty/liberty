//! Deterministic cost reports, for tests that prove linear behaviour without
//! a clock.

/// The work an operation did, in units it counts anyway: values built,
/// keys compared or hashed, elements cloned, views created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Work units; comparable between runs of the same operation only.
    pub work: usize,
}

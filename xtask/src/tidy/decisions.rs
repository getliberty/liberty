//! The home of the decision directory's path.

/// Where decisions live: every loosened baseline or registry names one
/// added there (`cargo xtask new decision <slug>`).
pub(super) const DECISIONS: &str = "docs/decisions/";

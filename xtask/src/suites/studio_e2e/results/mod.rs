//! Playwright's JSON report turned into the referee's cases: the typed
//! report, the one mapping from a Playwright verdict to an outcome, and the
//! cases a listing discovers and a run merges.
//!
//! - `cases`: turning Playwright reports into the referee's cases.
//! - `report`: typed view of Playwright's JSON reporter output (`--reporter=json`), for both
//!   `--list` runs and real runs.
//! - `status`: playwright's verdict for one test, and the single mapping from it to the referee's
//!   `Outcome`.

pub(super) mod cases;
pub(super) mod report;
mod status;

#[cfg(test)]
mod tests;

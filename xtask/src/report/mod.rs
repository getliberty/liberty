//! Reports: case results, their evaluation against the expectations, the JSON
//! reports under `<target>/verify/reports/`, and blessing.
//!
//! - `bless`: blessing: removing expectations whose cases pass now.
//! - `case`: case identity and results: what every suite reports.
//! - `coverage`: committed coverage snapshots.
//! - `evaluate`: judging one stage's results against the expectations (strict: an expectation that
//!   no longer holds fails the stage, as an unexpected pass).
//! - `fixtures`: test builders for report cases; every id belongs to suite `src`.
//! - `stage`: the stages of the verification ladder.
//! - `timing`: how long each case ran: `<target>/verify/reports/timings.json`.
//! - `trace`: a failing case's trace: the summary in the report, the spans beside it as OTLP JSON.
//! - `write`: the reports: `<target>/verify/reports/<stage>.json` plus `summary.json`, and the case
//!   durations in `timings.json` (see `timing`).

mod bless;
mod case;
mod coverage;
mod evaluate;
#[cfg(test)]
mod fixtures;
mod stage;
mod timing;
mod trace;
mod write;

pub use bless::bless;
pub use case::{CaseId, CaseResult, MissingSuite, Outcome, Overrun, RESERVED_LOCAL_IDS, SuiteId};
pub use coverage::{COVERAGE_DIR, write_coverage};
pub use evaluate::{StageReport, SuiteCounts, evaluate};
pub use stage::{CaseBudget, Stage};
pub(crate) use timing::deserialize_opt_millis;
pub use timing::{CaseTiming, SLOWEST, StageTimings, slowest};
pub use trace::{CaseTrace, SLOWEST_SPANS, SpanBrief, TraceId, TraceOutcome};
pub use write::{RunInfo, artifacts_dir, reports_dir, write_reports};

//! Expectations: the per-suite lists of cases that do not pass yet.
//!
//! - `command`: manages the per-suite expectation lists.
//! - `list`: expectations: `conformance/expectations/<suite>.toml`, one per registered upstream
//!   suite, each a list of `[[case]] id, status, reason`.
//! - `milestone`: the milestone vocabulary of `docs/roadmap.md`, typed.
//! - `unpassable`: the generated reason of a case the hosted API itself answers otherwise
//!   (`unpassable: <oracle fixture>`).
//! - `upstream_skip`: the generated reason of a case its upstream suite skipped.

mod command;
mod list;
mod milestone;
mod unpassable;
mod upstream_skip;

pub use command::{Args, run};
pub use list::{Expectation, Expectations, Expected, check_reason};
pub use milestone::{Milestone, NotAMilestone};
pub use unpassable::{unpassable_fixture, unpassable_reason};
pub use upstream_skip::{UPSTREAM_SKIP_PREFIX, is_upstream_skip, upstream_skip_reason};

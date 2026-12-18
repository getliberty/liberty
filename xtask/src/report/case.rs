//! Case identity and results: what every suite reports.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{CaseBudget, TraceOutcome};

/// A suite's stable id, e.g. `lint`, `unit` or `groq-suite`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SuiteId(String);

impl SuiteId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SuiteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A case's stable id: its suite plus an id local to that suite. Written
/// `suite:local`, e.g. `groq-suite:8aa1460a`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CaseId {
    suite: SuiteId,
    local: String,
}

impl CaseId {
    pub fn new(suite: SuiteId, local: impl Into<String>) -> Self {
        Self {
            suite,
            local: local.into(),
        }
    }

    pub fn suite(&self) -> &SuiteId {
        &self.suite
    }

    pub fn local(&self) -> &str {
        &self.local
    }

    /// The synthetic case of a runner that failed: `<suite>:runner-error`.
    pub fn runner_error(suite: &str) -> Self {
        Self::new(SuiteId::new(suite), RUNNER_ERROR)
    }

    /// The synthetic skip of a stage nothing runs yet: `<stage>:not-wired`.
    pub fn not_wired(stage: &str) -> Self {
        Self::new(SuiteId::new(stage), NOT_WIRED)
    }

    /// The synthetic case of a check the harness makes on a whole run (not
    /// on one upstream test): `<suite>:harness-check`.
    pub fn harness_check(suite: &str) -> Self {
        Self::new(SuiteId::new(suite), HARNESS_CHECK)
    }

    /// Whether this is a synthetic id the referee reports itself; such ids may
    /// never be listed in an expectations file.
    pub fn is_reserved(&self) -> bool {
        RESERVED_LOCAL_IDS.contains(&self.local.as_str())
    }
}

const RUNNER_ERROR: &str = "runner-error";
const NOT_WIRED: &str = "not-wired";
const HARNESS_CHECK: &str = "harness-check";

/// Local ids the referee reserves for its own synthetic cases.
pub const RESERVED_LOCAL_IDS: &[&str] = &[RUNNER_ERROR, NOT_WIRED, HARNESS_CHECK];

impl fmt::Display for CaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.suite, self.local)
    }
}

/// A case id without the `suite:` prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingSuite(pub String);

impl fmt::Display for MissingSuite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "case id `{}` is not of the form `suite:local`", self.0)
    }
}

impl std::error::Error for MissingSuite {}

impl FromStr for CaseId {
    type Err = MissingSuite;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.split_once(':') {
            Some((suite, local)) if !suite.is_empty() => Ok(Self::new(SuiteId::new(suite), local)),
            _ => Err(MissingSuite(text.to_owned())),
        }
    }
}

impl Serialize for CaseId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CaseId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// How a single case ended.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Pass,
    /// Passed on a retry: counts as a pass, but is reported.
    Flaky,
    Fail {
        expected: Option<serde_json::Value>,
        actual: Option<serde_json::Value>,
        diff: String,
    },
    /// The infrastructure failed, not the case: e.g. a download, a server
    /// start, or the runner itself.
    Error {
        message: String,
    },
    /// The case overran its stage's case budget
    /// ([`super::Stage::case_budget`]): a failure that no expectation
    /// covers, so a runaway or hung case always fails the stage.
    Timeout {
        /// Which clock ran out.
        overrun: Overrun,
        /// The CPU-time budget.
        cpu_limit_ms: u64,
        /// The wall-time backstop.
        wall_limit_ms: u64,
        /// The wall time the case had run when it was decided.
        wall_ms: u64,
    },
    Skip {
        reason: String,
    },
}

/// Which clock of a [`CaseBudget`] a timed-out case overran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "clock", rename_all = "kebab-case")]
pub enum Overrun {
    /// The case ended, having used `cpu_ms` of CPU time: over the budget.
    Cpu { cpu_ms: u64 },
    /// The case had not ended at the wall-time backstop (a hang); a thread
    /// still running cannot report its CPU time.
    Wall,
}

impl Outcome {
    /// A case that ended after `wall`, having used `cpu` (over `budget`).
    pub fn over_cpu(budget: CaseBudget, cpu: Duration, wall: Duration) -> Self {
        Self::timeout(
            budget,
            Overrun::Cpu {
                cpu_ms: millis(cpu),
            },
            wall,
        )
    }

    /// A case still running at `budget`'s wall-time backstop, after `wall`.
    pub fn hung(budget: CaseBudget, wall: Duration) -> Self {
        Self::timeout(budget, Overrun::Wall, wall)
    }

    fn timeout(budget: CaseBudget, overrun: Overrun, wall: Duration) -> Self {
        Self::Timeout {
            overrun,
            cpu_limit_ms: millis(budget.cpu()),
            wall_limit_ms: millis(budget.wall()),
            wall_ms: millis(wall),
        }
    }

    /// `Pass` or `Flaky`.
    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Pass | Self::Flaky)
    }

    /// The first line of a failure's diff or error message.
    pub fn summary(&self) -> Cow<'_, str> {
        match self {
            Self::Fail { diff: text, .. } | Self::Error { message: text } => {
                Cow::Borrowed(text.lines().next().unwrap_or_default())
            }
            Self::Timeout {
                overrun: Overrun::Cpu { cpu_ms },
                cpu_limit_ms,
                wall_ms,
                ..
            } => Cow::Owned(format!(
                "timed out: used {cpu_ms} ms of CPU time, over the case budget of {cpu_limit_ms} ms CPU ({wall_ms} ms wall time)"
            )),
            Self::Timeout {
                overrun: Overrun::Wall,
                cpu_limit_ms,
                wall_limit_ms,
                wall_ms,
            } => Cow::Owned(format!(
                "timed out: hung, no result after {wall_ms} ms wall time (hang backstop {wall_limit_ms} ms wall; case budget {cpu_limit_ms} ms CPU)"
            )),
            Self::Skip { reason } => Cow::Borrowed(reason),
            Self::Pass | Self::Flaky => Cow::Borrowed(""),
        }
    }
}

/// `duration` in whole milliseconds, saturating (no case runs 584 million
/// years).
fn millis(duration: Duration) -> u64 {
    duration
        .as_secs()
        .saturating_mul(1_000)
        .saturating_add(u64::from(duration.subsec_millis()))
}

/// The result of one case.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaseResult {
    pub id: CaseId,
    pub name: String,
    /// The case input (e.g. a GROQ query), when it has a textual one.
    pub input: Option<String>,
    pub outcome: Outcome,
    /// The crate most likely responsible for a failure.
    pub hint_crate: Option<String>,
    /// What the capture holds of the server's trace, for a failed case of a
    /// stage that captures traces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<TraceOutcome>,
}

impl CaseResult {
    /// A result with no input or crate hint.
    pub fn new(id: CaseId, name: impl Into<String>, outcome: Outcome) -> Self {
        Self {
            id,
            name: name.into(),
            input: None,
            outcome,
            hint_crate: None,
            trace: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CaseId, CaseResult, Outcome, SuiteId};

    #[test]
    fn case_id_round_trips_as_suite_colon_local() {
        let id = CaseId::new(SuiteId::new("unit"), "xtask::a::b");
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"unit:xtask::a::b\"");
        assert_eq!(serde_json::from_str::<CaseId>(&json).unwrap(), id);
        assert!("no-suite".parse::<CaseId>().is_err());
        assert!(":x".parse::<CaseId>().is_err());
    }

    #[test]
    fn synthetic_ids_are_reserved() {
        assert_eq!(CaseId::runner_error("g").to_string(), "g:runner-error");
        assert_eq!(CaseId::not_wired("e2e").to_string(), "e2e:not-wired");
        assert!(CaseId::runner_error("g").is_reserved());
        assert!(!CaseId::new(SuiteId::new("g"), "a").is_reserved());
    }

    #[test]
    fn outcome_serializes_with_status_tag() {
        let id = CaseId::new(SuiteId::new("x"), "1");
        let r = CaseResult::new(
            id,
            "n",
            Outcome::Error {
                message: "down".into(),
            },
        );
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["outcome"]["status"], "error");
        assert_eq!(json["id"], "x:1");
    }
}

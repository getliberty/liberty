//! Test builders for report cases; every id belongs to suite `src`.

use std::collections::BTreeSet;

use super::{CaseId, CaseResult, Outcome, SuiteId};
use crate::expectations::{Expectation, Expectations, Expected};

pub(super) fn id(local: &str) -> CaseId {
    CaseId::new(SuiteId::new("src"), local)
}

pub(super) fn case(local: &str, outcome: Outcome) -> CaseResult {
    CaseResult::new(id(local), local, outcome)
}

pub(super) fn fail(local: &str) -> CaseResult {
    case(
        local,
        Outcome::Fail {
            expected: None,
            actual: None,
            diff: "boom".into(),
        },
    )
}

pub(super) fn expectations(listed: &[(&str, Expected)]) -> Expectations {
    Expectations {
        cases: listed
            .iter()
            .map(|(local, status)| {
                let expectation = Expectation {
                    status: *status,
                    reason: "reason".into(),
                };
                (id(local), expectation)
            })
            .collect(),
    }
}

/// Suite `src` ran unfiltered.
pub(super) fn complete() -> BTreeSet<SuiteId> {
    [SuiteId::new("src")].into()
}

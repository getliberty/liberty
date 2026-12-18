//! The expectation files themselves: only registered upstream suites may have
//! one (a list for `lint` or `unit` would switch failures off), and entries for
//! cases a suite no longer has are stale.

use std::collections::BTreeSet;

use crate::expectations::Expectations;
use crate::report::CaseId;
use crate::tidy::model::{Checkout, list_path};
use crate::tidy::{Finding, Rule};

/// Reports every expectations file (by its suite, as the model lists them)
/// whose suite is not `known`.
pub(super) fn check_expectation_files(suites: &[String], known: &[&str]) -> Vec<Finding> {
    suites
        .iter()
        .filter(|suite| !known.contains(&suite.as_str()))
        .map(|suite| {
            Finding::error(
                list_path(suite),
                Rule::ExpectationsForbidden,
                format!(
                    "`{suite}` is not a registered upstream suite; own-code suites (lint, unit) never have expectations; registered: [{}]",
                    known.join(", ")
                ),
            )
        })
        .collect()
}

/// Warns about every listed case of `suite` that is not `discovered`.
fn stale(suite: &str, listed: &Expectations, discovered: &BTreeSet<CaseId>) -> Vec<Finding> {
    listed
        .cases
        .keys()
        .filter(|id| id.suite().as_str() == suite && !discovered.contains(id))
        .map(|id| {
            Finding::warning(
                list_path(suite),
                Rule::StaleExpectation,
                format!("{id} is not a case of the pinned `{suite}`; remove its entry"),
            )
        })
        .collect()
}

/// Reports every case of `listed` its suite's checkout no longer has (a
/// suite without a checkout is not judged).
pub(in crate::tidy) fn check_stale_expectations(
    listed: &Expectations,
    checkouts: &[Checkout],
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for checkout in checkouts {
        if let Some(discovered) = &checkout.cases {
            findings.extend(stale(checkout.suite, listed, discovered));
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::{check_expectation_files, stale};
    use crate::expectations::{Expectation, Expectations, Expected};
    use crate::report::CaseId;
    use crate::tidy::{Rule, Severity};

    #[test]
    fn rejects_files_of_own_code_and_unknown_suites() {
        let suites = ["groq-suite".to_owned(), "lint".to_owned()];
        let findings = check_expectation_files(&suites, &["groq-suite"]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::ExpectationsForbidden);
        assert_eq!(findings[0].path, "conformance/expectations/lint.toml");
    }

    #[test]
    fn undiscovered_listed_case_is_a_stale_warning() {
        let id = |s: &str| s.parse::<CaseId>().unwrap();
        let reason = "milestone: M1".to_owned();
        let listed = Expectations {
            cases: [
                ("groq-suite:a", Expected::Fail),
                ("groq-suite:gone", Expected::Skip),
            ]
            .into_iter()
            .map(|(s, status)| {
                (
                    id(s),
                    Expectation {
                        status,
                        reason: reason.clone(),
                    },
                )
            })
            .collect(),
        };
        let findings = stale("groq-suite", &listed, &[id("groq-suite:a")].into());
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].severity, Severity::Warning);
        assert!(findings[0].message.contains("groq-suite:gone"));
    }
}

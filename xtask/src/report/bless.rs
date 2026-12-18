//! Blessing: removing expectations whose cases pass now, and turning a
//! `fail` or `flaky` entry whose case the upstream suite now skips into a
//! `skip` entry with the run's own reason. It never adds an entry.

use std::collections::BTreeSet;

use super::{Outcome, StageReport, SuiteId};
use crate::expectations::{Expectation, Expectations, Expected};

/// Removes the entry of every unexpected pass from `expectations`, turns
/// the entry of every upstream skip into a `skip` with its reason, and
/// moves both to the reports' `blessed`. Returns the suites whose lists
/// changed.
pub fn bless(reports: &mut [StageReport], expectations: &mut Expectations) -> BTreeSet<SuiteId> {
    let mut changed = BTreeSet::new();
    for report in reports {
        for id in std::mem::take(&mut report.unexpected_passes) {
            changed.insert(id.suite().clone());
            expectations.cases.remove(&id);
            report.blessed.push(id);
        }
        for skipped in std::mem::take(&mut report.upstream_skips) {
            let Outcome::Skip { reason } = skipped.outcome else {
                continue;
            };
            let Some(entry) = expectations.cases.get_mut(&skipped.id) else {
                continue;
            };
            *entry = Expectation {
                status: Expected::Skip,
                reason,
            };
            changed.insert(skipped.id.suite().clone());
            report.blessed.push(skipped.id);
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{case, complete, expectations, fail};
    use super::bless;
    use crate::expectations::Expected;
    use crate::report::{Outcome, Stage, SuiteId, evaluate};

    #[test]
    fn bless_removes_only_entries_that_pass_now() {
        let mut listed = expectations(&[("b", Expected::Fail), ("c", Expected::Fail)]);
        let results = [
            case("b", Outcome::Pass),
            case("n", Outcome::Pass),
            fail("c"),
        ];
        let mut reports = [evaluate(Stage::Conformance, &results, &listed, &complete())];
        assert!(reports[0].is_failure());

        let changed = bless(&mut reports, &mut listed);
        assert_eq!(changed, [SuiteId::new("src")].into());
        assert_eq!(listed, expectations(&[("c", Expected::Fail)]));
        assert_eq!(reports[0].blessed, vec![super::super::fixtures::id("b")]);
        assert!(!reports[0].is_failure());
    }

    #[test]
    fn bless_turns_an_upstream_skip_into_a_skip_entry_with_its_reason() {
        let reason = crate::expectations::upstream_skip_reason(Some("needs a GPU"));
        let mut listed = expectations(&[("b", Expected::Fail)]);
        let results = [case(
            "b",
            Outcome::Skip {
                reason: reason.clone(),
            },
        )];
        let mut reports = [evaluate(Stage::E2e, &results, &listed, &complete())];
        assert!(reports[0].is_failure());

        assert_eq!(
            bless(&mut reports, &mut listed),
            [SuiteId::new("src")].into()
        );
        let entry = &listed.cases[&super::super::fixtures::id("b")];
        assert_eq!(
            (entry.status, entry.reason.as_str()),
            (Expected::Skip, reason.as_str())
        );
        assert!(!reports[0].is_failure());
    }

    #[test]
    fn bless_leaves_unexpected_failures_failing() {
        let mut listed = expectations(&[]);
        let mut reports = [evaluate(
            Stage::Conformance,
            &[fail("x")],
            &listed,
            &complete(),
        )];
        assert!(bless(&mut reports, &mut listed).is_empty());
        assert_eq!(listed, expectations(&[]));
        assert!(reports[0].is_failure());
    }
}

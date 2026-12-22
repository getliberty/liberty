//! The suites of the ladder (the own-code suites, then every registered
//! upstream suite) and the referee's check of an upstream suite's results
//! against its discovered cases.

use std::collections::BTreeSet;

use super::affected::Scope;
use super::lint::Lint;
use super::unit::{Shard, Unit};
use crate::report::{CaseId, CaseResult, Outcome};
use crate::suites::{self, CliSmoke, Filter, RunContext, StudioRoles, Suite, SuiteRun};
use crate::tidy::GitRev;

/// The own-code suites: `lint` (whose tidy compares against `base`), `unit`,
/// and the Liberty-owned CLI and Studio workflows.
pub(crate) fn own_suites(
    base: Option<GitRev>,
    scope: Option<&Scope>,
    shard: Option<Shard>,
) -> [Box<dyn Suite>; 4] {
    let lint = Lint {
        base,
        scope: scope.cloned(),
    };
    let unit = Unit {
        scope: scope.cloned(),
        shard,
    };
    [
        Box::new(lint),
        Box::new(unit),
        Box::new(CliSmoke),
        Box::new(StudioRoles),
    ]
}

/// Every suite of the ladder, own-code first, borrowing the own ones from `own`.
pub fn ladder(own: &[Box<dyn Suite>]) -> Vec<&dyn Suite> {
    own.iter()
        .map(AsRef::as_ref)
        .chain(suites::suites().map(|suite| -> &dyn Suite { suite }))
        .collect()
}

/// Runs `suite` and checks its results against its discovery: a result for
/// a case the pinned checkout does not have is an `Error`, an unfiltered run
/// must report every discovered case (listed `--cases-from` ids the run
/// lacks are the ladder's `listed`). A suite of [`suites::ALL`] that does
/// not discover its cases up front is an error (fail closed).
pub fn checked_run(
    suite: &dyn Suite,
    ctx: &RunContext,
    filter: &Filter,
) -> anyhow::Result<SuiteRun> {
    let (discovery, mut run) = suite.discover_and_run(ctx, filter)?;
    let Some(discovered) = suites::pinned(suite, discovery)? else {
        return Ok(run);
    };
    let known: BTreeSet<CaseId> = discovered.iter().cloned().collect();
    let results = reject_undiscovered(run.results, &known);
    run.results = if filter.is_all() {
        cover_discovered(results, discovered)
    } else {
        results
    };
    Ok(run)
}

/// Turns every result for a case that discovery does not know into an `Error`.
fn reject_undiscovered(
    mut results: Vec<CaseResult>,
    discovered: &BTreeSet<CaseId>,
) -> Vec<CaseResult> {
    for result in &mut results {
        if !discovered.contains(&result.id) {
            result.outcome = Outcome::Error {
                message: "not a discovered case of the pinned suite".to_owned(),
            };
        }
    }
    results
}

/// Adds an `Error` result for every discovered case that produced none.
fn cover_discovered(mut results: Vec<CaseResult>, discovered: Vec<CaseId>) -> Vec<CaseResult> {
    let reported: BTreeSet<CaseId> = results.iter().map(|r| r.id.clone()).collect();
    for id in discovered {
        if !reported.contains(&id) {
            let name = id.local().to_owned();
            let message = "discovered upstream, but the run produced no result".to_owned();
            results.push(CaseResult::new(id, name, Outcome::Error { message }));
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::{cover_discovered, reject_undiscovered};
    use crate::report::{CaseId, CaseResult, Outcome, SuiteId};
    use crate::suites::Discovery;

    fn id(local: &str) -> CaseId {
        CaseId::new(SuiteId::new("groq-suite"), local)
    }

    #[test]
    fn discovered_case_without_result_is_an_error() {
        let ran = vec![CaseResult::new(id("a"), "a", Outcome::Pass)];
        let results = cover_discovered(ran, vec![id("a"), id("b")]);
        assert_eq!(results.len(), 2);
        assert_eq!(results[1].id, id("b"));
        assert!(matches!(results[1].outcome, Outcome::Error { .. }));
    }

    #[test]
    fn result_for_an_undiscovered_case_is_an_error() {
        let ran = vec![
            CaseResult::new(id("a"), "a", Outcome::Pass),
            CaseResult::new(id("made-up"), "made-up", Outcome::Pass),
        ];
        let results = reject_undiscovered(ran, &[id("a")].into());
        assert!(matches!(results[0].outcome, Outcome::Pass));
        assert!(matches!(results[1].outcome, Outcome::Error { .. }));
    }

    #[test]
    fn a_registered_suite_must_discover_its_cases_up_front() {
        let groq = crate::suites::find("groq-suite").unwrap();
        let error = crate::suites::pinned(groq, Discovery::AtRun).unwrap_err();
        assert!(error.to_string().contains("only at run time"), "{error}");
        let own = super::own_suites(None, None, None);
        assert_eq!(
            crate::suites::pinned(own[1].as_ref(), Discovery::AtRun).unwrap(),
            None
        );
    }

    #[test]
    fn own_suites_come_first_and_lint_ignores_the_filter() {
        let own = super::own_suites(None, None, None);
        let suites = super::ladder(&own);
        let ids: Vec<_> = suites.iter().map(|s| s.id()).collect();
        assert_eq!(&ids[..4], ["lint", "unit", "cli-smoke", "studio-roles"]);
        assert_eq!(&ids[4..], crate::suites::ids());
        assert!(!suites[0].filterable() && suites[1..4].iter().all(|s| s.filterable()));
    }
}

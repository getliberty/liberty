//! The counter gates: how each workload fares over HTTP today, and the
//! budget and expectation checks CI fails on.

use anyhow::Result;

use super::counters::Cost;
use crate::http::Rejected;
use crate::workloads::{WORKLOADS, Workload};

/// How a workload fares over HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HttpState {
    /// Within its budget: timed like any other.
    Pushed(Cost),
    /// Over its row budget. Timed with the slow run count.
    FullScan(Cost),
    /// Within its row budget but sending more statements than budgeted
    /// (a query per row, not a scan): timed with the slow run count.
    ExtraStatements(Cost),
    /// The request is refused by the typed scan limit (400 at 1M
    /// documents): not timed.
    ScanLimit,
}

impl HttpState {
    /// Sorts a counted HTTP request. The typed scan-limit refusal is a
    /// state; any other error (a 500, a transport failure, counters that
    /// read zero) fails the run.
    pub(crate) fn classify(workload: &Workload, counted: Result<Cost>) -> Result<Self> {
        let budget = workload.budget;
        match counted {
            Ok(cost) => Ok(match budget.exceeded_by(cost.statements, cost.rows) {
                None => Self::Pushed(cost),
                Some(_) if cost.rows > budget.rows => Self::FullScan(cost),
                Some(_) => Self::ExtraStatements(cost),
            }),
            Err(error) => match error.downcast_ref::<Rejected>() {
                Some(rejected) if rejected.is_scan_limit() => Ok(Self::ScanLimit),
                _ => Err(error.context(format!("{} over HTTP", workload.id))),
            },
        }
    }

    pub(crate) fn describe(&self) -> &'static str {
        match self {
            Self::Pushed(_) => "pushed",
            Self::FullScan(_) => "every filtered row read",
            Self::ExtraStatements(_) => "extra statements (N+1)",
            Self::ScanLimit => "refused: scan limit (400)",
        }
    }

    /// The cost, when the request ran.
    pub(crate) fn cost(&self) -> Option<&Cost> {
        match self {
            Self::Pushed(cost) | Self::FullScan(cost) | Self::ExtraStatements(cost) => Some(cost),
            Self::ScanLimit => None,
        }
    }
}

/// Counter budgets (`docs/performance.md`, "liberty-store (M1 read path)")
/// apply to every indexed workload, both directly and over HTTP.
pub(crate) fn gates(counted: &[(Cost, HttpState)]) -> Vec<String> {
    let mut failures = Vec::new();
    for (workload, (store, state)) in WORKLOADS.iter().zip(counted) {
        let over = |cost: &Cost| workload.budget.exceeded_by(cost.statements, cost.rows);
        if let Some(over) = over(store) {
            failures.push(format!("{} (store plan): {over}", workload.id));
        }
        if !matches!(state, HttpState::Pushed(_)) {
            let detail = state
                .cost()
                .and_then(over)
                .map_or_else(String::new, |over| format!(": {over}"));
            failures.push(format!(
                "{} (http) is expected pushed but is {}{detail}",
                workload.id,
                state.describe()
            ));
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::{HttpState, gates};
    use crate::gate::counters::Cost;
    use crate::workloads::{WORKLOADS, Workload};

    fn within(workload: &Workload) -> Cost {
        Cost {
            statements: workload.budget.statements,
            rows: workload.budget.rows,
            ..Cost::default()
        }
    }

    fn today() -> Vec<(Cost, HttpState)> {
        WORKLOADS
            .iter()
            .map(|w| (within(w), HttpState::Pushed(within(w))))
            .collect()
    }

    #[test]
    fn budgets_met_and_expectations_held_pass() {
        assert_eq!(gates(&today()), Vec::<String>::new());
    }

    #[test]
    fn an_over_budget_store_cost_fails() {
        for (at, workload) in WORKLOADS.iter().enumerate() {
            let budget = workload.budget;
            let mut counted = today();
            counted[at].0.rows = budget.rows + 1;
            let failures = gates(&counted);
            assert_eq!(failures.len(), 1, "{}: {failures:?}", workload.id);
            assert!(failures[0].contains("store plan"), "{failures:?}");
            counted[at].0 = within(workload);
            counted[at].0.statements = budget.statements + 1;
            assert_eq!(gates(&counted).len(), 1, "{}", workload.id);
        }
    }

    #[test]
    fn every_workload_rejects_an_http_scan_regression() {
        for (at, workload) in WORKLOADS.iter().enumerate() {
            let many = Cost {
                rows: workload.budget.rows + 1,
                ..within(workload)
            };
            let mut counted = today();
            counted[at].1 = HttpState::classify(workload, Ok(many)).unwrap();
            let failures = gates(&counted);
            assert_eq!(failures.len(), 1, "{}: {failures:?}", workload.id);
            assert!(failures[0].contains("http"), "{failures:?}");
        }
    }

    #[test]
    fn a_workload_expected_pushed_that_is_not_fails() {
        let doc = WORKLOADS.iter().position(Workload::is_doc).unwrap();
        for state in [
            HttpState::FullScan(Cost {
                statements: 9,
                rows: 4_751,
                ..Cost::default()
            }),
            HttpState::ExtraStatements(Cost {
                statements: 51,
                rows: 1,
                ..Cost::default()
            }),
            HttpState::ScanLimit,
        ] {
            let mut counted = today();
            counted[doc].1 = state;
            let failures = gates(&counted);
            assert_eq!(failures.len(), 1, "{failures:?}");
            assert!(failures[0].contains("expected pushed"), "{failures:?}");
        }
    }

    #[test]
    fn rows_over_budget_is_a_full_scan_and_extra_statements_is_n_plus_one() {
        let query = WORKLOADS.iter().find(|w| !w.is_doc()).unwrap();
        let budget = query.budget;
        let over_rows = Cost {
            statements: budget.statements,
            rows: budget.rows + 1,
            ..Cost::default()
        };
        let over_statements = Cost {
            statements: budget.statements + 1,
            rows: budget.rows,
            ..Cost::default()
        };
        assert!(matches!(
            HttpState::classify(query, Ok(over_rows)).unwrap(),
            HttpState::FullScan(_)
        ));
        assert!(matches!(
            HttpState::classify(query, Ok(over_statements)).unwrap(),
            HttpState::ExtraStatements(_)
        ));
        assert!(matches!(
            HttpState::classify(query, Ok(within(query))).unwrap(),
            HttpState::Pushed(_)
        ));
    }

    #[test]
    fn an_error_other_than_the_scan_limit_fails_the_run() {
        let query = WORKLOADS.iter().find(|w| !w.is_doc()).unwrap();
        let error = HttpState::classify(query, Err(anyhow!("the statement counters read zero")))
            .unwrap_err();
        assert!(format!("{error:#}").contains("read zero"), "{error:#}");
    }
}

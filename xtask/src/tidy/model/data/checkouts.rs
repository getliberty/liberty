//! The upstream suite checkouts and the cases each pins, discovered once per
//! run for every rule that needs them (`expectations` for stale entries,
//! `suite-leak` for the ids product code may not name). Discovery reads and
//! parses whole suites, so it is the most expensive input of a run.

use std::collections::BTreeSet;

use camino::{Utf8Path, Utf8PathBuf};

use crate::report::CaseId;
use crate::suites::{self, RunContext};
use crate::upstream::SuiteLock;

/// One registered upstream suite and what its checkout pins.
pub(crate) struct Checkout {
    pub(crate) suite: &'static str,
    /// Where the checkout is (or would be).
    pub(crate) path: Utf8PathBuf,
    /// The pinned cases; `None` when there is no checkout.
    pub(crate) cases: Option<BTreeSet<CaseId>>,
}

/// Every registered suite's checkout, in [`suites::ALL`] order; empty when
/// the workspace pins no suites (nothing is checked out to compare with).
pub(in crate::tidy::model) fn discover(root: &Utf8Path) -> anyhow::Result<Vec<Checkout>> {
    if !root.join(SuiteLock::PATH).exists() {
        return Ok(Vec::new());
    }
    let ctx = RunContext::new(root)?;
    let mut checkouts = Vec::with_capacity(suites::ALL.len());
    for suite in suites::suites() {
        let path = ctx.checkout(suite.id())?;
        let cases = if path.exists() {
            Some(suites::pinned_cases(suite, &ctx)?.into_iter().collect())
        } else {
            None
        };
        checkouts.push(Checkout {
            suite: suite.id(),
            path,
            cases,
        });
    }
    Ok(checkouts)
}

//! `expectations`: which suites may have an expectations list, stale
//! entries, and lists that only shrink versus the base.

use super::files::{check_expectation_files, check_stale_expectations};
use super::monotonic::check_against_base;
use crate::suites;
use crate::tidy::Finding;
use crate::tidy::model::Model;
use crate::tidy::rules::{Reach, TidyRule};

/// `expectations`.
pub(crate) struct ExpectationLists;

impl TidyRule for ExpectationLists {
    fn id(&self) -> &'static str {
        "expectations"
    }

    fn reach(&self) -> Reach {
        Reach::Workspace
    }

    fn description(&self) -> &'static str {
        "expectations lists exist only for registered suites, hold no stale cases, and only shrink versus the base"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let lists = model.expectations()?;
        let mut findings = check_expectation_files(&lists.files, &suites::ids());
        findings.extend(check_stale_expectations(&lists.now, model.checkouts()?));
        findings.extend(check_against_base(model)?);
        Ok(findings)
    }
}

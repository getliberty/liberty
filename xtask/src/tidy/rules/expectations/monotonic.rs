//! Expectations only shrink, versus a base revision (by default
//! [`crate::tidy::integrity_base`]). A suite's list may grow only in the change that
//! bumps that suite's pin in `conformance/upstream.toml` (see [`super::pins`]),
//! and an integrator revert may restore what the reverted commit removed
//! (see [`super::revert`]).

use std::collections::BTreeSet;

use anyhow::Context as _;
use camino::Utf8Path;

use super::pins::{self, Pins};
use super::revert::restorable;
use crate::expectations::{Expectations, Expected, is_upstream_skip};
use crate::suites;
use crate::tidy::model::{Lock, Model};
use crate::tidy::{Finding, Rule};
use crate::upstream::SuiteLock;

/// Compares the working tree's expectations with the base's; a list missing
/// on either side is empty. Lists of `bumped` suites may change freely, and
/// an entry equal to one in `restorable` may come back.
pub(super) fn check_monotonic(
    base: &Expectations,
    work: &Expectations,
    bumped: &BTreeSet<String>,
    restorable: &Expectations,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (id, expectation) in &work.cases {
        let suite = id.suite().as_str();
        if bumped.contains(suite) {
            continue;
        }
        let problem = match base.cases.get(id) {
            None if restorable
                .cases
                .get(id)
                .is_some_and(|removed| removed.status == expectation.status) =>
            {
                continue;
            }
            None => format!("{id} was added"),
            // `--bless` turns a failure the upstream suite now skips into
            // a skip with the run's generated reason.
            Some(before)
                if matches!(before.status, Expected::Fail | Expected::Flaky)
                    && expectation.status == Expected::Skip
                    && is_upstream_skip(&expectation.reason) =>
            {
                continue;
            }
            Some(before) if before.status != expectation.status => format!(
                "{id} changed from {:?} to {:?}",
                before.status, expectation.status
            ),
            Some(_) => continue,
        };
        findings.push(Finding::error(
            Utf8Path::new(Expectations::DIR).join(Expectations::file_name(suite)),
            Rule::ExpectationsGrew,
            format!(
                "{problem}; expectations only shrink, except in the change that bumps `{suite}` in {}",
                SuiteLock::PATH
            ),
        ));
    }
    findings
}

/// Runs [`check_monotonic`] on the model's lists (the working tree's and
/// the base's) of the registered suites. The working tree's lock must exist
/// and parse strictly.
pub(super) fn check_against_base(model: &Model) -> anyhow::Result<Vec<Finding>> {
    let base = model.base.as_str();
    let problem = match model.lock()? {
        Lock::Valid(lock) => Ok(pins::of_lock(lock)),
        Lock::Missing => Err(format!("{} is missing", SuiteLock::PATH)),
        Lock::Invalid(error) => Err(error.clone()),
    };
    let work_pins = match problem {
        Ok(pins) => pins,
        Err(problem) => {
            return Ok(vec![Finding::error(
                SuiteLock::PATH,
                Rule::UpstreamManifest,
                format!("{problem}; the pins decide whether expectations may grow"),
            )]);
        }
    };
    let base_pins = match model.history.file_at(base, SuiteLock::PATH)? {
        Some(text) => pins::of_base(&text)
            .with_context(|| format!("parsing {} at {base}", SuiteLock::PATH))?,
        None => Pins::new(),
    };
    let lists = model.expectations()?;
    let bumped = pins::bumped_suites(&base_pins, &work_pins);
    let restorable = restorable(&model.history, base, &suites::ids())?;
    let mut findings = pins::repo_changes(&base_pins, &work_pins);
    findings.extend(check_monotonic(
        &lists.base,
        &lists.now,
        &bumped,
        &restorable,
    ));
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{check_against_base, check_monotonic};
    use crate::expectations::{Expectation, Expectations, Expected};
    use crate::tidy::Rule;
    use crate::tidy::git_fixture::Repo;
    use crate::tidy::integrity_base;
    use crate::tidy::model::{Filter, Model};
    use crate::tidy::{Finding, Scope};

    /// The findings of [`check_against_base`] for the workspace at `root`.
    fn against(root: &camino::Utf8Path, base: &str) -> Vec<Finding> {
        let model = Model::load(root, Scope::Fast, base.to_owned(), Filter::Everything).unwrap();
        check_against_base(&model).unwrap()
    }

    fn listed(entries: &[(&str, Expected)]) -> Expectations {
        Expectations {
            cases: entries
                .iter()
                .map(|(local, status)| {
                    let id = format!("groq-suite:{local}").parse().unwrap();
                    let reason = "milestone: M1".to_owned();
                    (
                        id,
                        Expectation {
                            status: *status,
                            reason,
                        },
                    )
                })
                .collect(),
        }
    }

    fn none() -> Expectations {
        Expectations::default()
    }

    #[test]
    fn shrinking_is_fine() {
        let base = listed(&[("b", Expected::Fail), ("c", Expected::Fail)]);
        let work = listed(&[("c", Expected::Fail)]);
        assert_eq!(
            check_monotonic(&base, &work, &BTreeSet::new(), &none()),
            vec![]
        );
    }

    #[test]
    fn tidy_rejects_grown_or_loosened_expectations() {
        let base = listed(&[("b", Expected::Fail)]);
        let work = listed(&[("b", Expected::Flaky), ("x", Expected::Fail)]);
        let findings = check_monotonic(&base, &work, &BTreeSet::new(), &none());
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings.iter().all(|f| f.rule == Rule::ExpectationsGrew));
        assert_eq!(findings[0].path, "conformance/expectations/groq-suite.toml");
        assert!(findings[1].message.contains("groq-suite:x was added"));
    }

    #[test]
    fn a_failure_may_become_a_generated_upstream_skip_only() {
        let base = listed(&[("b", Expected::Fail), ("c", Expected::Flaky)]);
        let mut work = listed(&[("b", Expected::Skip), ("c", Expected::Skip)]);
        let generated = crate::expectations::upstream_skip_reason(Some("needs a GPU"));
        for (id, entry) in &mut work.cases {
            entry.reason = if id.to_string().ends_with(":b") {
                generated.clone()
            } else {
                "hand-written".to_owned()
            };
        }
        let findings = check_monotonic(&base, &work, &BTreeSet::new(), &none());
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("groq-suite:c changed"));
    }

    #[test]
    fn growth_is_allowed_with_a_pin_bump() {
        let base = listed(&[("b", Expected::Fail)]);
        let work = listed(&[("b", Expected::Fail), ("x", Expected::Fail)]);
        let bumped = ["groq-suite".to_owned()].into();
        assert_eq!(check_monotonic(&base, &work, &bumped, &none()), vec![]);
    }

    #[test]
    fn a_revert_restores_only_what_it_removed_unchanged() {
        let base = listed(&[]);
        let removed = listed(&[("a", Expected::Fail)]);
        let same = listed(&[("a", Expected::Fail)]);
        assert_eq!(
            check_monotonic(&base, &same, &BTreeSet::new(), &removed),
            vec![]
        );
        let other = listed(&[("a", Expected::Flaky), ("b", Expected::Fail)]);
        let findings = check_monotonic(&base, &other, &BTreeSet::new(), &removed);
        assert_eq!(findings.len(), 2, "{findings:?}");
    }

    const LIST_B: &str =
        "[[case]]\nid = \"groq-suite:b\"\nstatus = \"fail\"\nreason = \"milestone: M1\"\n";
    const PIN_V1: &str = "[suites.groq-suite]\nrepo = \"sanity-io/groq-test-suite\"\nrev = \"v1\"\nsource = { kind = \"github-release-asset\", name = \"suite.ndjson\", sha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\" }\n";

    /// `main` lists `b`; branch `feature` adds `x` in a commit of its own.
    fn repo_with_grown_list() -> Repo {
        let repo = Repo::new("main");
        repo.write("conformance/upstream.toml", PIN_V1);
        repo.write("conformance/expectations/groq-suite.toml", LIST_B);
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        let grown = format!(
            "{LIST_B}[[case]]\nid = \"groq-suite:x\"\nstatus = \"fail\"\nreason = \"milestone: M1\"\n"
        );
        repo.write("conformance/expectations/groq-suite.toml", &grown);
        repo.commit();
        repo
    }

    #[test]
    fn committing_cannot_bypass_the_base_revision() {
        let repo = repo_with_grown_list();
        assert_eq!(against(repo.root(), "HEAD"), vec![]);
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let findings = against(repo.root(), &base);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::ExpectationsGrew);
    }

    /// A branch cannot narrow the integrity base through its own git config:
    /// an upstream that already holds the growth (a sibling made at `HEAD`)
    /// still leaves the growth caught.
    #[test]
    fn a_sibling_upstream_holding_the_growth_cannot_hide_it() {
        let repo = repo_with_grown_list();
        repo.git(&["branch", "sib", "HEAD"]);
        repo.git(&["branch", "--set-upstream-to=sib"]);
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let findings = against(repo.root(), &base);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::ExpectationsGrew);
    }

    /// An upstream that is the branch's own push target holds its growth too.
    #[test]
    fn a_self_upstream_cannot_hide_the_growth() {
        let repo = repo_with_grown_list();
        let head = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["update-ref", "refs/remotes/origin/feature", head.trim()]);
        repo.git(&["config", "branch.feature.remote", "origin"]);
        repo.git(&["config", "branch.feature.merge", "refs/heads/feature"]);
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let findings = against(repo.root(), &base);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::ExpectationsGrew);
    }

    #[test]
    fn bumping_the_pin_sanctions_growth() {
        let repo = repo_with_grown_list();
        repo.write("conformance/upstream.toml", &PIN_V1.replace("v1", "v2"));
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        assert_eq!(against(repo.root(), &base), vec![]);
    }

    #[test]
    fn changing_only_the_groq_version_sanctions_no_growth() {
        let repo = repo_with_grown_list();
        let retargeted = PIN_V1.replace("source =", "groq_version = \"1.3.0\"\nsource =");
        repo.write("conformance/upstream.toml", &retargeted);
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let findings = against(repo.root(), &base);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::ExpectationsGrew);
    }

    #[test]
    fn a_new_list_is_growth_unless_the_pin_is_bumped() {
        let repo = Repo::new("main");
        repo.write("conformance/upstream.toml", PIN_V1);
        repo.write("README.md", "x");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("conformance/expectations/groq-suite.toml", LIST_B);
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let findings = against(repo.root(), &base);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::ExpectationsGrew);

        repo.write("conformance/upstream.toml", &PIN_V1.replace("v1", "v2"));
        let findings = against(repo.root(), &base);
        assert_eq!(findings, vec![]);
    }

    #[test]
    fn a_gardener_revert_may_restore_what_its_commit_removed() {
        let repo = Repo::new("main");
        repo.write("conformance/upstream.toml", PIN_V1);
        repo.write("conformance/expectations/groq-suite.toml", LIST_B);
        repo.commit();
        repo.write("conformance/expectations/groq-suite.toml", "");
        let merge = repo.commit();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("conformance/expectations/groq-suite.toml", LIST_B);
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let findings = against(repo.root(), &base);
        assert_eq!(findings.len(), 1, "without the trailer: {findings:?}");

        repo.commit_with(&format!("revert: cluster\n\nGardener-Revert: {merge}\n"));
        let findings = against(repo.root(), &base);
        assert_eq!(findings, vec![]);
    }

    #[test]
    fn deleting_or_garbling_the_lock_unlocks_nothing() {
        let repo = repo_with_grown_list();
        let base = integrity_base(repo.root()).unwrap().rev.to_string();
        let unknown_key = PIN_V1.replace("v1", "v2") + "bump = true\n";
        let former = "[sources.groq-suite]\nrepo = \"x\"\nrev = \"v2\"\n";
        for garbage in [
            None,
            Some("not toml ["),
            Some(unknown_key.as_str()),
            Some(former),
        ] {
            let path = repo.root().join("conformance/upstream.toml");
            match garbage {
                None => std::fs::remove_file(&path).unwrap(),
                Some(text) => std::fs::write(&path, text).unwrap(),
            }
            let findings = against(repo.root(), &base);
            assert_eq!(findings.len(), 1, "{findings:?}");
            assert_eq!(findings[0].rule, Rule::UpstreamManifest);
        }
    }
}

//! What of a suite's pin decides whether its expectations may grow. The base
//! revision's lock is read leniently (it may predate the current format: the
//! `[sources.*]` tables, an `asset` key); the working tree's strictly.

use std::collections::BTreeMap;

use anyhow::Context as _;
use serde::Deserialize;

use crate::tidy::{Finding, Rule};
use crate::upstream::{Fetch, SuiteLock};

/// The parts of a pin a bump changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PinIdentity {
    pub(super) repo: String,
    /// What is fetched: the revision, and a release asset's name and
    /// sha256. Only a change of upstream content is a bump; `groq_version`
    /// is ours to set, so changing it alone never lets expectations grow
    /// (design spec §7.5: no changing a target version to get green).
    pub(super) target: (String, Option<String>, Option<String>),
}

pub(super) type Pins = BTreeMap<String, PinIdentity>;

/// The pins of a strictly parsed lock.
pub(super) fn of_lock(lock: &SuiteLock) -> Pins {
    lock.suites
        .iter()
        .map(|(id, pin)| {
            let (name, sha256) = match &pin.source {
                Fetch::GithubReleaseAsset { name, sha256 } => {
                    (Some(name.to_string()), Some(sha256.to_string()))
                }
                Fetch::GitRev => (None, None),
            };
            let identity = PinIdentity {
                repo: pin.repo.clone(),
                target: (pin.rev.to_string(), name, sha256),
            };
            (id.clone(), identity)
        })
        .collect()
}

/// The pins of the lock `text` at the base revision, in any format it had.
pub(super) fn of_base(text: &str) -> anyhow::Result<Pins> {
    #[derive(Deserialize)]
    struct Source {
        name: Option<String>,
        sha256: Option<String>,
    }
    #[derive(Deserialize)]
    struct Pin {
        repo: String,
        rev: String,
        asset: Option<String>,
        sha256: Option<String>,
        source: Option<Source>,
    }
    #[derive(Deserialize)]
    struct Lock {
        #[serde(alias = "sources")]
        suites: BTreeMap<String, Pin>,
    }
    let lock: Lock = toml::from_str(text).context("reading the pins")?;
    Ok(lock
        .suites
        .into_iter()
        .map(|(id, pin)| {
            let (name, sha256) = match pin.source {
                Some(source) => (source.name, source.sha256),
                None => (pin.asset, pin.sha256),
            };
            let identity = PinIdentity {
                repo: pin.repo,
                target: (pin.rev, name, sha256),
            };
            (id, identity)
        })
        .collect())
}

/// The suites whose pin is new, or whose target changed while its `repo`
/// stayed the same.
pub(super) fn bumped_suites(base: &Pins, work: &Pins) -> std::collections::BTreeSet<String> {
    work.iter()
        .filter(|(suite, pin)| {
            base.get(*suite)
                .is_none_or(|before| before.repo == pin.repo && before.target != pin.target)
        })
        .map(|(suite, _)| suite.clone())
        .collect()
}

/// An error for every suite whose `repo` changed: a different upstream is not
/// a version bump of the same suite.
pub(super) fn repo_changes(base: &Pins, work: &Pins) -> Vec<Finding> {
    work.iter()
        .filter_map(|(suite, pin)| {
            let before = base.get(suite).filter(|before| before.repo != pin.repo)?;
            Some(Finding::error(
                SuiteLock::PATH,
                Rule::UpstreamManifest,
                format!(
                    "the repo of `{suite}` changed from `{}` to `{}`; register a new suite instead",
                    before.repo, pin.repo
                ),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{bumped_suites, of_base, of_lock, repo_changes};
    use crate::tidy::Rule;
    use crate::upstream::SuiteLock;

    const PIN: &str = "[suites.groq-suite]\nrepo = \"sanity-io/groq-test-suite\"\nrev = \"v1\"\ngroq_version = \"1.2.0\"\nsource = { kind = \"github-release-asset\", name = \"suite.ndjson\", sha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\" }\n";

    fn work(text: &str) -> super::Pins {
        of_lock(&SuiteLock::parse(text).unwrap())
    }

    #[test]
    fn only_a_change_of_upstream_content_is_a_bump() {
        let base = of_base(PIN).unwrap();
        let groq: std::collections::BTreeSet<String> = ["groq-suite".to_owned()].into();
        assert!(bumped_suites(&base, &work(PIN)).is_empty());
        assert_eq!(bumped_suites(&base, &work(&PIN.replace("v1", "v2"))), groq);
        assert_eq!(
            bumped_suites(&base, &work(&PIN.replace("suite.ndjson", "other.ndjson"))),
            groq
        );
        assert_eq!(
            bumped_suites(&base, &work(&PIN.replace("e3b0c442", "00b0c442"))),
            groq,
            "a new digest is new content"
        );
        let fork = PIN
            .replace("sanity-io/groq-test-suite", "me/fork")
            .replace("v1", "v2");
        assert!(bumped_suites(&base, &work(&fork)).is_empty());
    }

    #[test]
    fn a_groq_version_change_alone_is_no_bump() {
        let base = of_base(PIN).unwrap();
        for version in ["1.3.0", "0.1.0"] {
            let now = work(&PIN.replace("1.2.0", version));
            assert!(bumped_suites(&base, &now).is_empty(), "{version}");
        }
        let without = work(&PIN.replace("groq_version = \"1.2.0\"\n", ""));
        assert!(bumped_suites(&base, &without).is_empty());
    }

    #[test]
    fn the_base_may_use_the_former_format() {
        let former = "[sources.groq-suite]\nrepo = \"sanity-io/groq-test-suite\"\nrev = \"v1\"\nasset = \"suite.ndjson\"\nsha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"\n";
        let base = of_base(former).unwrap();
        let now = work(&PIN.replace("groq_version = \"1.2.0\"\n", ""));
        assert!(bumped_suites(&base, &now).is_empty(), "same rev and asset");
    }

    #[test]
    fn changing_a_suites_repo_is_an_error() {
        let fork = PIN.replace("sanity-io/groq-test-suite", "me/fork");
        let findings = repo_changes(&of_base(PIN).unwrap(), &work(&fork));
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, Rule::UpstreamManifest);
        assert_eq!(repo_changes(&of_base(PIN).unwrap(), &work(PIN)), vec![]);
    }
}

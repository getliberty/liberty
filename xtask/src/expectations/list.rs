//! Expectations: `conformance/expectations/<suite>.toml`, one per registered
//! upstream suite, each a list of `[[case]] id, status, reason`. A case not
//! listed must pass; a listed case must end as its status says.

use std::collections::BTreeMap;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};

use super::{Milestone, unpassable_fixture};
use crate::report::{CaseId, Outcome};

/// What a listed case is expected to do instead of passing. Every status is
/// strict: a listed case that passes cleanly is an unexpected pass, and an
/// infrastructure `Error` or a `Timeout` (a hang) is never expected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expected {
    /// Fails.
    Fail,
    /// Is skipped.
    Skip,
    /// Fails, or passes only on a retry.
    Flaky,
}

impl Expected {
    /// Whether `outcome` is what this status expects.
    pub fn matches(self, outcome: &Outcome) -> bool {
        match self {
            Self::Fail => matches!(outcome, Outcome::Fail { .. }),
            Self::Skip => matches!(outcome, Outcome::Skip { .. }),
            Self::Flaky => matches!(outcome, Outcome::Flaky | Outcome::Fail { .. }),
        }
    }
}

/// Validates the reason for an expectation. A `fail` or `flaky` entry
/// names the milestone that makes it pass, exactly `milestone: M<n>`, or a
/// `fail` entry cites the oracle fixture that shows no server can pass it
/// (`unpassable: <fixture>`); a `skip` entry carries the upstream suite's own
/// skip reason. No reason may call a case out of scope.
pub fn check_reason(status: Expected, reason: &str) -> Result<(), String> {
    if reason.to_lowercase().contains("out of scope") {
        return Err(format!(
            "reason `{reason}`: nothing is out of scope; name the milestone (`milestone: M<n>`)"
        ));
    }
    match status {
        Expected::Fail if unpassable_fixture(reason).is_some() => {}
        Expected::Fail | Expected::Flaky => {
            if Milestone::from_reason(reason).is_none() {
                return Err(format!(
                    "reason `{reason}` of a `fail` or `flaky` entry must be `milestone: M<n>` or `milestone: Later` (a `fail` entry may be `unpassable: <oracle fixture>`)"
                ));
            }
        }
        Expected::Skip => {
            if reason.trim().is_empty() {
                return Err("a `skip` entry needs the upstream skip reason".to_owned());
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expectation {
    pub status: Expected,
    pub reason: String,
}

impl Expectation {
    /// The milestone that makes this case pass, for `fail` and `flaky`
    /// entries; `None` for a `skip` and for an unpassable `fail`.
    pub fn milestone(&self) -> Option<Milestone> {
        match self.status {
            Expected::Fail | Expected::Flaky => Milestone::from_reason(&self.reason),
            Expected::Skip => None,
        }
    }

    /// Whether no server can pass this case (`unpassable: <fixture>`).
    pub fn is_unpassable(&self) -> bool {
        self.status == Expected::Fail && unpassable_fixture(&self.reason).is_some()
    }
}

/// Every listed case across all suites.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expectations {
    pub cases: BTreeMap<CaseId, Expectation>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ListFile {
    #[serde(default)]
    case: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: CaseId,
    status: Expected,
    reason: String,
}

impl Expectations {
    /// Location of the lists relative to the workspace root.
    pub const DIR: &str = "conformance/expectations";

    /// The file holding `suite`'s list, relative to [`Self::DIR`].
    pub fn file_name(suite: &str) -> String {
        format!("{suite}.toml")
    }

    /// Parses the list of `suite`, which must be one of `known`. Every id must
    /// belong to that suite, be listed once, have a non-empty local id that is
    /// not reserved for the referee's synthetic cases, and come with a reason.
    pub fn parse(text: &str, suite: &str, known: &[&str]) -> anyhow::Result<Self> {
        anyhow::ensure!(
            known.contains(&suite),
            "`{suite}` is not a registered upstream suite and may not have expectations"
        );
        let file: ListFile = toml::from_str(text)?;
        let mut cases = BTreeMap::new();
        for Entry { id, status, reason } in file.case {
            anyhow::ensure!(
                id.suite().as_str() == suite,
                "case {id} belongs to suite `{}`, not `{suite}`",
                id.suite()
            );
            anyhow::ensure!(!id.local().is_empty(), "case id `{id}` has no local id");
            anyhow::ensure!(
                !id.is_reserved(),
                "{id} is a synthetic case of the referee and may not be listed"
            );
            anyhow::ensure!(!reason.trim().is_empty(), "{id} needs a reason");
            check_reason(status, &reason).map_err(|e| anyhow::anyhow!("{id}: {e}"))?;
            let duplicate = cases.insert(id.clone(), Expectation { status, reason });
            anyhow::ensure!(duplicate.is_none(), "{id} is listed twice");
        }
        Ok(Self { cases })
    }

    /// Every `(suite, path)` of a `<suite>.toml` in `dir`; a missing `dir` has none.
    pub fn list_files(dir: &Utf8Path) -> anyhow::Result<Vec<(String, Utf8PathBuf)>> {
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut files = Vec::new();
        for entry in dir
            .read_dir_utf8()
            .with_context(|| format!("listing {dir}"))?
        {
            let path = entry?.into_path();
            if let Some(suite) = path.file_name().and_then(|n| n.strip_suffix(".toml")) {
                files.push((suite.to_owned(), path));
            }
        }
        files.sort();
        Ok(files)
    }

    /// Loads every list in `dir`; each must belong to one of the `known` suites.
    pub fn load(dir: &Utf8Path, known: &[&str]) -> anyhow::Result<Self> {
        let mut all = Self::default();
        for (suite, path) in Self::list_files(dir)? {
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
            let list =
                Self::parse(&text, &suite, known).with_context(|| format!("parsing {path}"))?;
            all.cases.extend(list.cases);
        }
        Ok(all)
    }

    /// Writes the cases of `suite` to its file in `dir`.
    pub fn save_suite(&self, dir: &Utf8Path, suite: &str) -> anyhow::Result<()> {
        let file = ListFile {
            case: self
                .cases
                .iter()
                .filter(|(id, _)| id.suite().as_str() == suite)
                .map(|(id, e)| Entry {
                    id: id.clone(),
                    status: e.status,
                    reason: e.reason.clone(),
                })
                .collect(),
        };
        let path = dir.join(Self::file_name(suite));
        std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
        std::fs::write(&path, toml::to_string(&file)?).with_context(|| format!("writing {path}"))
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::{Expectation, Expectations, Expected};
    use crate::report::Outcome;

    const KNOWN: &[&str] = &["groq-suite", "studio-e2e"];

    fn entries(ids: &[&str]) -> Expectations {
        Expectations {
            cases: ids
                .iter()
                .map(|id| {
                    let expectation = Expectation {
                        status: Expected::Fail,
                        reason: "milestone: M1".to_owned(),
                    };
                    (id.parse().unwrap(), expectation)
                })
                .collect(),
        }
    }

    #[test]
    fn saves_one_file_per_suite_and_loads_them_all() {
        let dir = TempDir::new().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let all = entries(&["groq-suite:a", "groq-suite:b", "studio-e2e:x"]);
        all.save_suite(dir, "groq-suite").unwrap();
        all.save_suite(dir, "studio-e2e").unwrap();

        let text = std::fs::read_to_string(dir.join("groq-suite.toml")).unwrap();
        assert!(text.contains("status = \"fail\""), "{text}");
        assert!(!text.contains("studio-e2e"), "{text}");
        assert_eq!(Expectations::load(dir, KNOWN).unwrap(), all);
    }

    #[test]
    fn rejects_a_case_filed_under_another_suite() {
        let text = "[[case]]\nid = \"other:a\"\nstatus = \"fail\"\nreason = \"r\"\n";
        assert!(Expectations::parse(text, "groq-suite", KNOWN).is_err());
    }

    #[test]
    fn rejects_expectations_of_own_code_and_unknown_suites() {
        for suite in ["lint", "unit", "nope"] {
            let text = format!("[[case]]\nid = \"{suite}:a\"\nstatus = \"fail\"\nreason = \"r\"\n");
            let error = Expectations::parse(&text, suite, KNOWN).unwrap_err();
            assert!(error.to_string().contains("not a registered"), "{error}");
        }
        let dir = TempDir::new().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        std::fs::write(dir.join("unit.toml"), "").unwrap();
        assert!(Expectations::load(dir, KNOWN).is_err());
        assert!(!crate::suites::ids().contains(&"unit"));
    }

    #[test]
    fn rejects_reserved_empty_duplicate_and_unexplained_entries() {
        let entry = |id: &str, reason: &str| {
            format!("[[case]]\nid = \"{id}\"\nstatus = \"fail\"\nreason = \"{reason}\"\n")
        };
        let bad = [
            entry("groq-suite:runner-error", "r"),
            entry("groq-suite:not-wired", "r"),
            entry("groq-suite:", "r"),
            entry("groq-suite:a", " "),
            entry("groq-suite:a", "milestone: M1") + &entry("groq-suite:a", "milestone: M1"),
        ];
        for text in bad {
            assert!(
                Expectations::parse(&text, "groq-suite", KNOWN).is_err(),
                "{text}"
            );
        }
        let ok = entry("groq-suite:a", "milestone: M1");
        assert!(Expectations::parse(&ok, "groq-suite", KNOWN).is_ok());
    }

    #[test]
    fn reasons_name_a_milestone_or_the_upstream_skip_reason() {
        use super::check_reason;
        for good in ["milestone: M1", "milestone: M12"] {
            assert!(check_reason(Expected::Fail, good).is_ok(), "{good}");
            assert!(check_reason(Expected::Flaky, good).is_ok(), "{good}");
        }
        for bad in [
            "r",
            "milestone: M",
            "milestone: M2 (later)",
            "milestone: Mx",
            "out of scope: external iframe",
            "skipped upstream: flaky",
        ] {
            assert!(check_reason(Expected::Fail, bad).is_err(), "{bad}");
        }
        assert!(check_reason(Expected::Fail, "unpassable: document-actions").is_ok());
        assert!(check_reason(Expected::Flaky, "unpassable: document-actions").is_err());
        assert!(check_reason(Expected::Fail, "unpassable: hosted says no").is_err());
        assert!(check_reason(Expected::Skip, "requires GROQ ^0.1").is_ok());
        assert!(check_reason(Expected::Skip, "skipped upstream: not on firefox").is_ok());
        assert!(check_reason(Expected::Skip, " ").is_err());
        assert!(check_reason(Expected::Skip, "Out of scope: presentation").is_err());

        let text =
            "[[case]]\nid = \"groq-suite:a\"\nstatus = \"fail\"\nreason = \"out of scope\"\n";
        let error = Expectations::parse(text, "groq-suite", KNOWN).unwrap_err();
        assert!(error.to_string().contains("out of scope"), "{error}");
    }

    #[test]
    fn milestone_is_read_from_fail_and_flaky_entries_only() {
        use super::Expectation;
        use crate::expectations::Milestone;
        let entry = |status, reason: &str| Expectation {
            status,
            reason: reason.into(),
        };
        assert_eq!(
            entry(Expected::Fail, "milestone: M12").milestone(),
            Some(Milestone::Numbered(12))
        );
        assert_eq!(
            entry(Expected::Flaky, "milestone: M1").milestone(),
            Some(Milestone::Numbered(1))
        );
        assert_eq!(entry(Expected::Skip, "milestone: M1").milestone(), None);
        assert_eq!(entry(Expected::Fail, "milestone: Mx").milestone(), None);
        assert_eq!(
            entry(Expected::Fail, "milestone: Later").milestone(),
            Some(Milestone::Later)
        );
        assert_eq!(entry(Expected::Fail, "milestone: later").milestone(), None);
        let unpassable = entry(Expected::Fail, "unpassable: document-actions");
        assert_eq!(unpassable.milestone(), None);
        assert!(unpassable.is_unpassable());
        assert!(!entry(Expected::Fail, "milestone: M5").is_unpassable());
    }

    #[test]
    fn missing_directory_loads_empty() {
        let dir = TempDir::new().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let loaded = Expectations::load(&dir.join("absent"), KNOWN).unwrap();
        assert_eq!(loaded, entries(&[]));
    }

    #[test]
    fn statuses_match_outcomes() {
        let fail = Outcome::Fail {
            expected: None,
            actual: None,
            diff: String::new(),
        };
        let error = Outcome::Error {
            message: String::new(),
        };
        let skip = Outcome::Skip {
            reason: String::new(),
        };
        assert!(Expected::Fail.matches(&fail) && !Expected::Fail.matches(&error));
        assert!(!Expected::Fail.matches(&Outcome::Pass) && !Expected::Fail.matches(&skip));
        assert!(Expected::Skip.matches(&skip) && !Expected::Skip.matches(&fail));
        assert!(Expected::Flaky.matches(&Outcome::Flaky) && Expected::Flaky.matches(&fail));
        assert!(!Expected::Flaky.matches(&Outcome::Pass) && !Expected::Flaky.matches(&error));
    }
}

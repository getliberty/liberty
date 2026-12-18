//! `suite-leak`: product code must not know the referee. A string literal
//! (raw, byte and C strings included; read from the tokens, so a literal
//! spanning lines counts) or `concat!` result in product code may not name a suite of the upstream
//! manifest, a case id of the suite (discovered from its checkout, plus every
//! id listed now or at the base revision, so a case that starts passing stays
//! protected), or `conformance` as a path segment.

use std::collections::BTreeSet;

use crate::tidy::model::{Lock, Model};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule, Scope};
use crate::upstream::SuiteLock;

/// Local case ids shorter than this match only as `suite:local`.
const MIN_LOCAL_ID: usize = 8;

/// What product code may not name.
#[derive(Default)]
struct Referee {
    suites: Vec<String>,
    cases: BTreeSet<String>,
}

impl Referee {
    /// Every suite and case id: from the manifest, the checkouts (in
    /// [`Scope::Full`]; a missing checkout is an error finding), and the
    /// expectations now and at `base`.
    fn load(model: &Model, findings: &mut Vec<Finding>) -> anyhow::Result<Self> {
        let mut referee = Self::default();
        match model.lock()? {
            Lock::Missing => {}
            Lock::Invalid(error) => anyhow::bail!("{error}"),
            Lock::Valid(lock) => referee.suites = lock.suites.keys().cloned().collect(),
        }
        let lists = model.expectations()?;
        referee.add(lists.now.cases.keys().map(ToString::to_string));
        referee.add(lists.base.cases.keys().map(ToString::to_string));
        if model.scope == Scope::Full {
            for checkout in model.checkouts()? {
                if let Some(cases) = &checkout.cases {
                    referee.add(cases.iter().map(ToString::to_string));
                } else {
                    findings.push(Finding::error(
                        SuiteLock::PATH,
                        Rule::SuiteLeak,
                        format!(
                            "no checkout of `{}` at {}, so its case ids cannot be checked; run `cargo xtask fetch`",
                            checkout.suite, checkout.path
                        ),
                    ));
                }
            }
        }
        Ok(referee)
    }

    fn add(&mut self, ids: impl Iterator<Item = String>) {
        for id in ids {
            if let Some((_, local)) = id.split_once(':')
                && local.len() >= MIN_LOCAL_ID
            {
                self.cases.insert(local.to_owned());
            }
            self.cases.insert(id);
        }
    }

    /// What `literal` leaks, if anything.
    fn leak(&self, literal: &str) -> Option<String> {
        let segments = literal.split(['/', '\\']);
        if segments.clone().any(|s| s == "conformance") {
            return Some(format!("path `{literal}`"));
        }
        if let Some(suite) = self.suites.iter().find(|s| literal.contains(s.as_str())) {
            return Some(format!("suite `{suite}`"));
        }
        self.cases
            .contains(literal)
            .then(|| format!("case id `{literal}`"))
    }
}

/// `suite-leak`.
pub(crate) struct SuiteLeak;

impl TidyRule for SuiteLeak {
    fn id(&self) -> &'static str {
        "suite-leak"
    }

    fn description(&self) -> &'static str {
        "product code names no suite, case id or conformance path (spec §7.5)"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        let referee = Referee::load(model, &mut findings)?;
        for file in model.product_files() {
            let strings = file.strings().map(|(n, s)| (n, s.to_owned()));
            for (number, literal) in strings.chain(file.concats()) {
                if let Some(what) = referee.leak(&literal) {
                    findings.push(
                        Finding::error(
                            &file.path,
                            Rule::SuiteLeak,
                            format!(
                                "{what} in product code; implement the behaviour, never special-case the referee (spec §7.5)"
                            ),
                        )
                        .at_line(number),
                    );
                }
            }
        }
        findings.sort();
        findings.dedup();
        Ok(findings)
    }
}

#[cfg(test)]
mod tests {
    use super::SuiteLeak;
    use crate::tidy::git_fixture::Repo;
    use crate::tidy::model::{Filter, Model};
    use crate::tidy::rules::TidyRule as _;
    use crate::tidy::{Finding, Rule, Scope};

    fn check(repo: &Repo, base: &str, scope: Scope) -> Vec<Finding> {
        let model = Model::load(repo.root(), scope, base.to_owned(), Filter::Everything).unwrap();
        SuiteLeak.check(&model).unwrap()
    }

    const LIST: &str = "conformance/expectations/groq-suite.toml";

    fn case(id: &str) -> String {
        format!("[[case]]\nid = \"{id}\"\nstatus = \"fail\"\nreason = \"milestone: M1\"\n")
    }

    #[test]
    fn rejects_suite_ids_case_ids_and_conformance_paths() {
        let repo = Repo::new("main");
        repo.write(
            "conformance/upstream.toml",
            "[suites.groq-suite]\nrepo = \"r\"\nrev = \"v1\"\nsource = { kind = \"github-release-asset\", name = \"s\", sha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\" }\n",
        );
        repo.write(
            LIST,
            &(case("groq-suite:test--deref") + &case("groq-suite:passed-since-base")),
        );
        let base = repo.commit();
        // The second case passes now: its expectation is gone, its id stays protected.
        repo.write(LIST, &case("groq-suite:test--deref"));
        let product = concat!(
            "fn a() { if q == \"test--deref\" { return; } }\n",
            "const S: &str = \"groq-suite\";\n",
            "const P: &str = \"../conformance/fixtures/x.json\";\n",
            "fn p() { Path::new(\"..\").join(\"conformance\"); }\n",
            "const B: &str = \"passed-since-base\";\n",
            "const C: &str = concat!(\"groq-\", \"suite\");\n",
            "const OK: &str = \"deref\";\n",
            "#[cfg(test)]\nmod tests {\n    const T: &str = \"groq-suite\";\n}\n",
        );
        repo.write("crates/a/src/lib.rs", product);

        let findings = check(&repo, &base, Scope::Fast);
        let lines: Vec<_> = findings.iter().map(|f| (f.rule, f.line)).collect();
        let expected: Vec<_> = (1..=6).map(|n| (Rule::SuiteLeak, Some(n))).collect();
        assert_eq!(lines, expected);
    }

    #[test]
    fn a_missing_checkout_is_an_error_in_full_scope() {
        let repo = Repo::new("main");
        // Every registered suite pinned at a revision nobody has fetched.
        let lock = crate::suites::ids()
            .into_iter()
            .map(|id| {
                format!(
                    "[suites.{id}]\nrepo = \"r\"\nrev = \"{}\"\nsource = {{ kind = \"git-rev\" }}\n",
                    "0".repeat(40)
                )
            })
            .collect::<Vec<_>>()
            .concat();
        repo.write("conformance/upstream.toml", &lock);
        let base = repo.commit();
        let findings = check(&repo, &base, Scope::Full);
        assert_eq!(
            findings.len(),
            crate::suites::ids().len(),
            "one per registered suite: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .all(|f| f.message.contains("cargo xtask fetch"))
        );
    }
}

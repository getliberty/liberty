//! The baseline: findings that predate their rule, listed in
//! `.config/tidy-baseline.toml` as `(rule, path, count)`. Up to `count` errors
//! of that rule in that file are accepted. A lint-stage finding counts under
//! its lint (`rule = "clippy::<lint>"`), never under one shared `clippy` rule. The list only shrinks: a
//! count above today's number is an error (lower it), and an entry that is new
//! or higher than at the base revision is an error. One exception: the rows
//! of [`SEEDS`] (a new rule's first baseline, each with a decision).

use anyhow::Context as _;
use camino::Utf8Path;
use serde::Deserialize;

use super::model::{Files, History};
use super::ratchet::{self, Breach, Growth};
use super::{Finding, Rule};

/// The baseline file, relative to the workspace root.
pub const BASELINE_PATH: &str = ".config/tidy-baseline.toml";

/// Where a decision that records a seed lives.
const DECISIONS: &str = "docs/decisions/";

/// This file, where [`SEEDS`] lives.
const SEEDS_SOURCE: &str = "xtask/src/tidy/baseline.rs";

/// The rules whose baseline may be seeded from today's tree, each with the
/// decision that records why (an owner act). A row is honoured only in the
/// diff that adds it: once the base revision's table holds the row, the seed
/// is spent and growth is an error again. A rule that already has entries at
/// the base cannot be seeded. Add a row only together with a decision.
const SEEDS: &[(&str, &str)] = &[
    (
        "file-near-limit",
        "docs/decisions/2026-12-04-tidy-size-ratchets.md",
    ),
    (
        "fn-length",
        "docs/decisions/2026-12-04-tidy-size-ratchets.md",
    ),
    (
        "placeholder",
        "docs/decisions/2026-12-04-tidy-placeholder-stubs.md",
    ),
    (
        "near-duplicate",
        "docs/decisions/2026-12-18-near-duplicate-gate-with-jscpd.md",
    ),
];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct BaselineFile {
    #[serde(default)]
    finding: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    rule: String,
    path: String,
    count: usize,
}

type Counts = ratchet::Counts<(String, String)>;

fn parse(text: &str) -> anyhow::Result<Counts> {
    let file: BaselineFile = toml::from_str(text).context("parsing the tidy baseline")?;
    Ok(file
        .finding
        .into_iter()
        .map(|e| ((e.rule, e.path), e.count))
        .collect())
}

/// Removes the baselined errors from `findings` and adds the baseline's own
/// errors. Stale counts are judged only for the rules `judged` names (those
/// that ran completely). With a `base`, entries that grew versus it are errors.
pub fn apply_baseline(
    root: &Utf8Path,
    base: Option<&str>,
    findings: Vec<Finding>,
    judged: &dyn Fn(&str, &str) -> bool,
) -> anyhow::Result<Vec<Finding>> {
    apply_seeded(root, base, findings, judged, SEEDS)
}

/// [`apply_baseline`] with the seed table given (tests pass their own).
fn apply_seeded(
    root: &Utf8Path,
    base: Option<&str>,
    findings: Vec<Finding>,
    judged: &dyn Fn(&str, &str) -> bool,
    seeds: &[(&str, &str)],
) -> anyhow::Result<Vec<Finding>> {
    let path = root.join(BASELINE_PATH);
    let allowed = if path.exists() {
        parse(&std::fs::read_to_string(&path)?)?
    } else {
        Counts::new()
    };
    let mut actual = Counts::new();
    for f in findings.iter().filter(|f| f.is_error()) {
        *actual
            .entry((f.baseline_rule(), f.path.to_string()))
            .or_default() += f.units;
    }

    let mut out: Vec<Finding> = findings
        .into_iter()
        .filter(|f| {
            let key = (f.baseline_rule(), f.path.to_string());
            !f.is_error() || actual.get(&key) > allowed.get(&key)
        })
        .collect();
    let error = |message: String| Finding::error(BASELINE_PATH, Rule::Baseline, message);
    // An unlisted key's overflow is its findings, already in `out`.
    let breaches = ratchet::judge(&allowed, &actual, |(rule, file)| judged(rule, file));
    for breach in breaches {
        match breach {
            Breach::Over {
                key: (rule, file),
                found,
                allowed: count,
            } if allowed.contains_key(&(rule.clone(), file.clone())) => out.push(error(format!(
                "{rule} in {file}: {found} found, baseline allows {count}; fix the new ones (listed above)"
            ))),
            Breach::Over { .. } => {}
            Breach::Stale {
                key: (rule, file),
                found,
                allowed: count,
            } => out.push(error(format!(
                "{rule} in {file}: {found} left, baseline says {count}; lower `count` to {found} (remove the entry at 0)"
            ))),
        }
    }
    if let Some(base) = base {
        out.extend(grown_since(root, base, &allowed, seeds)?);
    }
    Ok(out)
}

/// `text` without any whitespace: tables compare the same however rustfmt
/// wraps them.
fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether the whitespace-free source `table` holds the row
/// `(seed, decision)`, with or without a trailing comma.
fn has_row(table: &str, seed: &str, decision: &str) -> bool {
    let row = format!("(\"{seed}\",\"{decision}\"");
    table.contains(&format!("{row})")) || table.contains(&format!("{row},)"))
}

/// The base revision has baseline entries but no [`SEEDS_SOURCE`], so which
/// seed rows were already used cannot be known.
#[derive(Debug)]
struct SeedTableMissing {
    base: String,
}

impl std::fmt::Display for SeedTableMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{SEEDS_SOURCE} does not exist at {} but the baseline there has entries: the seed table moved or was renamed; update `SEEDS_SOURCE` in the file that now holds the table, or run tidy against a base that has it",
            self.base
        )
    }
}

impl std::error::Error for SeedTableMissing {}

/// The baseline errors for entries of `allowed` that are new or higher than
/// at `base`, except for a rule in `seeds` (see [`SEEDS`]).
fn grown_since(
    root: &Utf8Path,
    base: &str,
    allowed: &Counts,
    seeds: &[(&str, &str)],
) -> anyhow::Result<Vec<Finding>> {
    let history = History::new(root);
    let Some(text) = history.file_at(base, BASELINE_PATH)? else {
        return Ok(Vec::new());
    };
    let mut before = parse(&text)?;
    if allowed.keys().any(|key| !before.contains_key(key)) {
        ratchet::rekey(&mut before, &Files::new(root), &history, base, |key| {
            &mut key.1
        })?;
    }
    // A row counts only in the diff that adds it: when the base revision's
    // own table does not hold it yet, and its decision is added in the diff.
    // The base's table must be readable when the base has entries: a moved
    // or renamed source must not make every row look new.
    let table_at_base = match history.file_at(base, SEEDS_SOURCE)? {
        Some(table) => squeeze(&table),
        None if before.is_empty() => String::new(),
        None => {
            return Err(SeedTableMissing {
                base: base.to_owned(),
            }
            .into());
        }
    };
    let added = history.added_files(base, DECISIONS)?;
    let seeded = |rule: &str| {
        seeds.iter().any(|&(seed, decision)| {
            seed == rule
                && decision.starts_with(DECISIONS)
                && added.iter().any(|path| path == decision)
                && !has_row(&table_at_base, seed, decision)
                && !before.keys().any(|(r, _)| r == rule)
        })
    };
    let unseeded: Counts = allowed
        .iter()
        .filter(|((rule, _), _)| !seeded(rule))
        .map(|(key, &count)| (key.clone(), count))
        .collect();
    Ok(ratchet::grown(&before, &unseeded)
        .into_iter()
        .map(|Growth { key: (rule, file), was, now }| {
            Finding::error(
                BASELINE_PATH,
                Rule::Baseline,
                format!("{rule} in {file}: baseline grew from {was} to {now}; fix the finding instead"),
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::git_fixture::Repo;
    use super::{BASELINE_PATH, SEEDS_SOURCE, apply_baseline, apply_seeded};
    use crate::tidy::{Finding, Rule};

    fn all(_: &str, _: &str) -> bool {
        true
    }

    fn none(_: &str, _: &str) -> bool {
        false
    }

    fn leak(path: &str) -> Finding {
        Finding::error(path, Rule::SuiteLeak, "x")
    }

    fn entry(count: usize) -> String {
        format!("[[finding]]\nrule = \"suite-leak\"\npath = \"a.rs\"\ncount = {count}\n")
    }

    #[test]
    fn baselined_errors_are_dropped_and_extra_ones_kept() {
        let repo = Repo::new("main");
        repo.write(BASELINE_PATH, &entry(2));
        let two = vec![leak("a.rs"), leak("a.rs"), leak("b.rs")];
        let out = apply_baseline(repo.root(), None, two, &all).unwrap();
        assert_eq!(out, vec![leak("b.rs")]);

        let three = vec![leak("a.rs"), leak("a.rs"), leak("a.rs")];
        let out = apply_baseline(repo.root(), None, three, &all).unwrap();
        assert_eq!(out.len(), 4, "three findings plus the overflow summary");
        assert!(
            out[3].message.contains("3 found, baseline allows 2"),
            "{out:?}"
        );
    }

    #[test]
    fn baseline_must_shrink_with_the_findings() {
        let repo = Repo::new("main");
        repo.write(BASELINE_PATH, &entry(2));
        let out = apply_baseline(repo.root(), None, vec![leak("a.rs")], &all).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].rule, Rule::Baseline);
        assert!(out[0].message.contains("lower `count` to 1"), "{out:?}");
        let fast = apply_baseline(repo.root(), None, vec![leak("a.rs")], &none).unwrap();
        assert_eq!(fast, vec![]);
    }

    #[test]
    fn lints_count_per_lint_so_one_cannot_pay_for_another() {
        let repo = Repo::new("main");
        repo.write(
            BASELINE_PATH,
            "[[finding]]\nrule = \"clippy::doc_markdown\"\npath = \"a.rs\"\ncount = 1\n",
        );
        let lint = |code: &str| Finding::lint("a.rs", code, "x");
        let same = vec![lint("clippy::doc_markdown")];
        assert_eq!(
            apply_baseline(repo.root(), None, same, &all).unwrap(),
            vec![]
        );
        // The baselined warning is fixed and a new lint appears: both are errors.
        let swapped = vec![lint("clippy::let_underscore_must_use")];
        let out = apply_baseline(repo.root(), None, swapped, &all).unwrap();
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(
            out[0].lint.as_deref(),
            Some("clippy::let_underscore_must_use")
        );
        assert!(out[1].message.contains("lower `count` to 0"), "{out:?}");
        assert_eq!(
            lint("unused_must_use").baseline_rule(),
            "rustc::unused_must_use"
        );
    }

    const DECISION: &str = "docs/decisions/x.md";

    /// A base with one `error-ok` entry; the working tree adds a `suite-leak`
    /// entry of 2 and the decision file. Returns the base and the findings.
    fn seeding_repo(table_at_base: &str) -> (Repo, String, Vec<Finding>) {
        let repo = Repo::new("main");
        let other = "[[finding]]\nrule = \"error-ok\"\npath = \"b.rs\"\ncount = 1\n";
        repo.write(BASELINE_PATH, other);
        repo.write(SEEDS_SOURCE, table_at_base);
        let base = repo.commit();
        repo.write(BASELINE_PATH, &format!("{other}\n{}", entry(2)));
        repo.write(DECISION, "why");
        repo.commit();
        let found = vec![
            leak("a.rs"),
            leak("a.rs"),
            Finding::error("b.rs", Rule::ErrorOptOut, "x"),
        ];
        (repo, base, found)
    }

    fn seeded(repo: &Repo, base: &str, found: &[Finding], seeds: &[(&str, &str)]) -> Vec<Finding> {
        apply_seeded(repo.root(), Some(base), found.to_vec(), &all, seeds).unwrap()
    }

    #[test]
    fn a_rule_in_the_seed_table_is_seeded_in_the_diff_that_adds_the_row() {
        let (repo, base, found) = seeding_repo("");
        assert_eq!(
            seeded(&repo, &base, &found, &[("suite-leak", DECISION)]),
            vec![]
        );
        let none = seeded(&repo, &base, &found, &[]);
        assert!(none[0].message.contains("grew from 0 to 2"), "{none:?}");
    }

    #[test]
    fn a_seed_row_already_at_the_base_is_spent_however_rustfmt_wraps_it() {
        // `suite-leak` has no entries at the base; its row is there already.
        for table in [
            format!("(\"suite-leak\", \"{DECISION}\")"),
            format!("    (\n        \"suite-leak\",\n        \"{DECISION}\",\n    ),\n"),
        ] {
            let (repo, base, found) = seeding_repo(&table);
            let out = seeded(&repo, &base, &found, &[("suite-leak", DECISION)]);
            assert!(out.iter().any(|f| f.message.contains("grew")), "{out:?}");
        }
    }

    #[test]
    fn a_decision_that_is_untracked_or_outside_docs_decisions_does_not_seed() {
        let (repo, base, found) = seeding_repo("");
        repo.write("docs/decisions/new.md", "why");
        let out = seeded(
            &repo,
            &base,
            &found,
            &[("suite-leak", "docs/decisions/new.md")],
        );
        assert!(!out.is_empty(), "untracked: {out:?}");
        repo.write("docs/other.md", "why");
        repo.commit();
        let out = seeded(&repo, &base, &found, &[("suite-leak", "docs/other.md")]);
        assert!(!out.is_empty(), "outside docs/decisions: {out:?}");
    }

    #[test]
    fn a_base_with_entries_but_no_seed_table_fails_closed() {
        let repo = Repo::new("main");
        repo.write(BASELINE_PATH, &entry(1));
        let base = repo.commit();
        repo.write(BASELINE_PATH, &entry(2));
        let two = vec![leak("a.rs"), leak("a.rs")];
        let error = apply_seeded(repo.root(), Some(&base), two, &all, &[]).unwrap_err();
        assert!(error.to_string().contains("seed table moved"), "{error}");
    }

    #[test]
    fn a_row_for_another_rule_or_a_rule_with_entries_seeds_nothing() {
        let (repo, base, found) = seeding_repo("");
        // The row names `error-ok`: `suite-leak` growth still fails.
        let out = seeded(&repo, &base, &found, &[("error-ok", DECISION)]);
        assert!(
            out.iter().any(|f| f.message.contains("suite-leak")),
            "{out:?}"
        );
        // `error-ok` has entries at the base, so its row cannot seed it.
        repo.write(
            BASELINE_PATH,
            "[[finding]]\nrule = \"error-ok\"\npath = \"b.rs\"\ncount = 3\n",
        );
        let grown = vec![Finding::error("b.rs", Rule::ErrorOptOut, "x"); 3];
        let out = seeded(&repo, &base, &grown, &[("error-ok", DECISION)]);
        assert!(
            out.iter().any(|f| f.message.contains("grew from 1 to 3")),
            "{out:?}"
        );
        // A row whose decision file is missing does not count either.
        let (repo, base, found) = seeding_repo("");
        let out = seeded(
            &repo,
            &base,
            &found,
            &[("suite-leak", "docs/decisions/none.md")],
        );
        assert!(!out.is_empty(), "{out:?}");
    }

    #[test]
    fn baseline_may_not_grow_versus_the_base() {
        let repo = Repo::new("main");
        repo.write(BASELINE_PATH, &entry(1));
        repo.write(SEEDS_SOURCE, "");
        let base = repo.commit();
        repo.write(BASELINE_PATH, &entry(2));
        let two = vec![leak("a.rs"), leak("a.rs")];
        let out = apply_baseline(repo.root(), Some(&base), two, &all).unwrap();
        assert_eq!(out.len(), 1);
        assert!(out[0].message.contains("grew from 1 to 2"), "{out:?}");
    }
}

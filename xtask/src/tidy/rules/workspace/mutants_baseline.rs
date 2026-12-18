//! `mutants-baseline`: `.config/mutants-baseline.toml` only shrinks versus
//! the base revision (the judgement is `crate::mutants::growth`, with tidy's
//! count ratchet). Seeding a target is sanctioned by a decision added since
//! the base that names it on a `Mutants-Seed:` line. Without the file at the
//! base there is nothing to compare; a file that does not parse is a finding.
//! An entry whose file or function no longer exists is a finding whatever the
//! base (a moved file leaves its old keys behind; a blessed full run drops
//! them).

use camino::Utf8Path;

use crate::mutants::{BASELINE_PATH, Baseline, growth, orphans, sanctioned};
use crate::tidy::model::Model;
use crate::tidy::rules::{Reach, TidyRule};
use crate::tidy::{Finding, Rule};

/// Where the decisions that sanction a seeding live.
const DECISIONS: &str = "docs/decisions/";

pub(crate) struct MutantsBaseline;

impl TidyRule for MutantsBaseline {
    fn id(&self) -> &'static str {
        "mutants-baseline"
    }

    fn description(&self) -> &'static str {
        "the surviving-mutant baseline only shrinks versus the base revision"
    }

    /// The file is judged whatever a run's paths are: a change elsewhere
    /// never makes it grow, but the check is one small file.
    fn reach(&self) -> Reach {
        Reach::Workspace
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let finding =
            |message: String| Finding::error(BASELINE_PATH, Rule::MutantsBaseline, message);
        let now = match model.files.text(Utf8Path::new(BASELINE_PATH))? {
            Some(text) => match Baseline::parse(&text) {
                Ok(baseline) => baseline,
                Err(error) => return Ok(vec![finding(format!("{error:#} (working tree)"))]),
            },
            None => Baseline::default(),
        };
        // Whatever the base: an entry outlives its file or function only by
        // mistake.
        let mut problems = orphans(&now, |file| {
            Ok(model
                .files
                .text(Utf8Path::new(file))?
                .map(|t| t.to_string()))
        })?;
        problems.extend(grown_since_base(model, &now)?);
        Ok(problems.into_iter().map(finding).collect())
    }
}

/// Why `now` is not a shrink of the base revision's baseline; nothing when
/// the base has none.
fn grown_since_base(model: &Model, now: &Baseline) -> anyhow::Result<Vec<String>> {
    let Some(before) = model.history.file_at(&model.base, BASELINE_PATH)? else {
        return Ok(Vec::new());
    };
    let mut before = match Baseline::parse(&before) {
        Ok(baseline) => baseline,
        Err(error) => return Ok(vec![format!("{error:#} ({})", model.base)]),
    };
    if now
        .allowed
        .keys()
        .any(|key| !before.allowed.contains_key(key))
    {
        crate::tidy::ratchet::rekey(
            &mut before.allowed,
            &model.files,
            &model.history,
            &model.base,
            |key| &mut key.file,
        )?;
    }
    let mut texts = Vec::new();
    for path in model.history.added_files(&model.base, DECISIONS)? {
        if let Some(text) = model.files.text(Utf8Path::new(&path))? {
            texts.push(text);
        }
    }
    Ok(match sanctioned(texts.iter().map(|t| &**t)) {
        Ok(ids) => growth(&before, now, &ids),
        Err(error) => vec![format!("{error:#} (in {DECISIONS})")],
    })
}

#[cfg(test)]
mod tests {
    use super::MutantsBaseline;
    use crate::mutants::BASELINE_PATH;
    use crate::tidy::git_fixture::Repo;
    use crate::tidy::model::{Filter, Model};
    use crate::tidy::rules::TidyRule as _;
    use crate::tidy::{Finding, Rule, Scope};

    const GRANTS: &str = "crates/liberty-auth/src/grants.rs";
    const SEQ: &str = "crates/liberty-store/src/log/sequencer.rs";

    fn file(seeded: &str, entries: &[(&str, usize)]) -> String {
        let survivors = entries.iter().map(|(path, count)| {
            format!("\n[[survivor]]\nfile = \"{path}\"\nfunction = \"f\"\ncount = {count}\n")
        });
        format!("seeded = [{seeded}]\n{}", survivors.collect::<String>())
    }

    fn findings(repo: &Repo, base: &str) -> Vec<Finding> {
        let model = Model::load(
            repo.root(),
            Scope::Fast,
            base.to_owned(),
            Filter::Everything,
        )
        .unwrap();
        MutantsBaseline.check(&model).unwrap()
    }

    /// A repository whose target files define the entries' function `f`.
    fn repo() -> Repo {
        let repo = Repo::new("main");
        for path in [GRANTS, SEQ] {
            repo.write(path, "fn f() {}\n");
        }
        repo
    }

    fn base_with(text: &str) -> (Repo, String) {
        let repo = repo();
        repo.write(BASELINE_PATH, text);
        let base = repo.commit();
        (repo, base)
    }

    fn workspace(repo: &Repo, prefix: &str, members: &[&str]) {
        repo.write("Cargo.toml", &format!("[workspace]\nmembers = [\"crates/*\"]\n[workspace.metadata.{prefix}.allowed-deps]\n"));
        for member in members {
            let name = format!("{prefix}-{member}");
            repo.write(
                &format!("crates/{name}/Cargo.toml"),
                &format!("[package]\nname = \"{name}\"\n"),
            );
        }
    }

    #[test]
    fn only_a_complete_package_prefix_move_preserves_both_ledgers() {
        use crate::tidy::{BASELINE_PATH as TIDY, apply_baseline, regenerate};

        let repo = Repo::new("main");
        let old = "crates/first-auth/src/grants.rs";
        let new = "crates/second-auth/src/grants.rs";
        let ledger = |path: &str, n: usize| {
            format!("[[finding]]\nrule = \"suite-leak\"\npath = \"{path}\"\ncount = {n}\n")
        };
        workspace(&repo, "first", &["auth", "store"]);
        repo.write("xtask/src/tidy/baseline.rs", "");
        repo.write(old, "fn f() {}");
        repo.write(TIDY, &ledger(old, 1));
        repo.write(BASELINE_PATH, &file("\"auth\"", &[(old, 1)]));
        let base = repo.commit();
        let tidy = || apply_baseline(repo.root(), Some(&base), vec![], &|_, _| false).unwrap();

        std::fs::remove_dir_all(repo.root().join("crates")).unwrap();
        workspace(&repo, "second", &["auth"]);
        repo.write(new, "fn f() {}");
        repo.write(TIDY, &ledger(new, 1));
        assert_eq!(tidy().len(), 1, "partial rename");
        workspace(&repo, "second", &["store"]);
        assert_eq!(tidy(), []);
        regenerate(repo.root()).unwrap();
        assert_eq!(findings(&repo, &base), []);
        repo.write(TIDY, &ledger(new, 2));
        repo.write(BASELINE_PATH, &file("\"auth\"", &[(new, 2)]));
        assert!(tidy()[0].message.contains("grew from 1 to 2"));
        assert!(
            findings(&repo, &base)[0]
                .message
                .contains("grew from 1 to 2")
        );

        let moved = "crates/second-auth/src/other.rs";
        repo.write(moved, "fn f() {}");
        repo.write(TIDY, &ledger(moved, 1));
        repo.write(BASELINE_PATH, &file("\"auth\"", &[(moved, 1)]));
        assert!(tidy()[0].message.contains("grew from 0 to 1"));
        assert!(
            findings(&repo, &base)[0]
                .message
                .contains("grew from 0 to 1")
        );
    }

    #[test]
    fn growth_versus_the_base_is_a_finding() {
        let (repo, base) = base_with(&file("\"auth\"", &[(GRANTS, 1)]));
        assert_eq!(findings(&repo, &base), []);
        repo.write(BASELINE_PATH, &file("\"auth\"", &[(GRANTS, 2)]));
        let found = findings(&repo, &base);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].rule, Rule::MutantsBaseline);
        assert!(found[0].message.contains("grew from 1 to 2"), "{found:?}");
    }

    #[test]
    fn a_deleted_baseline_is_a_finding() {
        let (repo, base) = base_with(&file("\"auth\"", &[(GRANTS, 1)]));
        std::fs::remove_file(repo.root().join(BASELINE_PATH)).unwrap();
        let found = findings(&repo, &base);
        assert!(
            found
                .iter()
                .any(|f| f.message.contains("no longer in `seeded`")),
            "{found:?}"
        );
    }

    #[test]
    fn without_the_file_at_the_base_there_is_nothing_to_compare() {
        let repo = repo();
        repo.write("README.md", "x");
        let base = repo.commit();
        repo.write(BASELINE_PATH, &file("\"auth\"", &[(GRANTS, 3)]));
        assert_eq!(findings(&repo, &base), []);
        // Entries outliving their file are judged without a base too.
        std::fs::remove_file(repo.root().join(GRANTS)).unwrap();
        let found = findings(&repo, &base);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("no longer exists"), "{found:?}");
    }

    #[test]
    fn a_baseline_that_does_not_parse_is_a_finding() {
        let (repo, base) = base_with(&file("\"auth\"", &[(GRANTS, 1)]));
        repo.write(
            BASELINE_PATH,
            "seeded = [\"auth\"]\n[[survivor]]\nline = 3\n",
        );
        let found = findings(&repo, &base);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("parsing"), "{found:?}");
    }

    #[test]
    fn seeding_passes_only_with_a_decision_added_since_the_base() {
        let (repo, base) = base_with(&file("\"auth\"", &[(GRANTS, 1)]));
        repo.write(
            BASELINE_PATH,
            &file("\"store-log\", \"auth\"", &[(GRANTS, 1), (SEQ, 4)]),
        );
        let found = findings(&repo, &base);
        assert!(
            found
                .iter()
                .any(|f| f.message.contains("Mutants-Seed: store-log")),
            "{found:?}"
        );
        repo.write(
            "docs/decisions/2026-12-06-seed.md",
            "# x\n\nMutants-Seed: store-log\n",
        );
        repo.commit();
        assert_eq!(findings(&repo, &base), []);
    }

    /// A moved file leaves its keys behind: they are findings that name the
    /// blessed run that drops them.
    #[test]
    fn an_entry_whose_file_is_gone_is_a_finding() {
        let (repo, base) = base_with(&file("\"auth\"", &[(GRANTS, 1)]));
        std::fs::remove_file(repo.root().join(GRANTS)).unwrap();
        let found = findings(&repo, &base);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].message.contains("the file no longer exists")
                && found[0]
                    .message
                    .contains("`cargo xtask mutants --module auth --bless`"),
            "{found:?}"
        );
    }
}

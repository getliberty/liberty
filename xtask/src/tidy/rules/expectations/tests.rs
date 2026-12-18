//! The integrator-revert tests (`revert`): each forged-trailer route of
//! review B2 S1 fails closed; a true revert of an integrated merge restores
//! exactly what that merge removed.

use super::revert::restorable;
use crate::tidy::git_fixture::Repo;
use crate::tidy::model::History;

const LIST: &str = "conformance/expectations/groq-suite.toml";
const KNOWN: &[&str] = &["groq-suite"];

fn entry(name: &str) -> String {
    format!("[[case]]\nid = \"groq-suite:{name}\"\nstatus = \"fail\"\nreason = \"milestone: M1\"\n")
}

fn entries(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| entry(name))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `main`: a list of `a` and `b`, then a bless commit removing both. A
/// `feature` branch starts there; returns (repo, bless commit = base).
fn blessed_main() -> (Repo, String) {
    let repo = Repo::new("main");
    repo.write(LIST, &entries(&["a", "b"]));
    repo.commit();
    repo.write(LIST, "");
    let bless = repo.commit();
    repo.git(&["checkout", "-q", "-b", "feature"]);
    (repo, bless)
}

fn revert_with(repo: &Repo, names: &[&str], trailers: &str) {
    repo.write(LIST, &entries(names));
    repo.commit_with(&format!("revert: cluster 7\n\n{trailers}"));
}

fn error(repo: &Repo, base: &str) -> String {
    format!(
        "{:#}",
        restorable(&History::new(repo.root()), base, KNOWN).unwrap_err()
    )
}

#[test]
fn a_full_revert_of_an_integrated_commit_restores_what_it_removed() {
    let (repo, bless) = blessed_main();
    assert!(
        restorable(&History::new(repo.root()), &bless, KNOWN)
            .unwrap()
            .cases
            .is_empty()
    );
    revert_with(&repo, &["a", "b"], &format!("Gardener-Revert: {bless}\n"));
    let restorable = restorable(&History::new(repo.root()), &bless, KNOWN).unwrap();
    let ids: Vec<String> = restorable.cases.keys().map(ToString::to_string).collect();
    assert_eq!(ids, ["groq-suite:a", "groq-suite:b"]);
}

#[test]
fn restoring_a_subset_is_refused() {
    let (repo, bless) = blessed_main();
    revert_with(&repo, &["a"], &format!("Gardener-Revert: {bless}\n"));
    let error = error(&repo, &bless);
    assert!(error.contains("not restored: [groq-suite:b]"), "{error}");
}

#[test]
fn restoring_more_than_was_removed_is_refused() {
    let (repo, bless) = blessed_main();
    revert_with(
        &repo,
        &["a", "b", "c"],
        &format!("Gardener-Revert: {bless}\n"),
    );
    let error = error(&repo, &bless);
    assert!(
        error.contains("not removed by it: [groq-suite:c]"),
        "{error}"
    );
}

#[test]
fn a_commit_of_the_branch_under_check_cannot_be_reverted() {
    // C1 adds c, C2 removes it, C3 re-adds it naming C2: c would be a net
    // addition over the base.
    let (repo, base) = blessed_main();
    repo.write(LIST, &entry("c"));
    repo.commit();
    repo.write(LIST, "");
    let c2 = repo.commit();
    revert_with(&repo, &["c"], &format!("Gardener-Revert: {c2}\n"));
    let laundered = error(&repo, &base);
    assert!(laundered.contains("verified reverts alone"), "{laundered}");

    // On a revert-only branch, a revert may not name another revert of the
    // same branch either.
    repo.git(&["reset", "-q", "--hard", &base]);
    revert_with(&repo, &["a", "b"], &format!("Gardener-Revert: {base}\n"));
    let first = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    revert_with(&repo, &[], &format!("Gardener-Revert: {first}\n"));
    let error = error(&repo, &base);
    assert!(
        error.contains("no commit on the first-parent chain"),
        "{error}"
    );
}

#[test]
fn a_commit_merged_in_from_a_side_branch_cannot_be_reverted() {
    let repo = Repo::new("main");
    repo.write(LIST, &entries(&["a", "b"]));
    repo.commit();
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write(LIST, &entry("b"));
    let side_bless = repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&[
        "-c",
        "user.name=tidy",
        "-c",
        "user.email=tidy@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "merge side",
        "side",
    ]);
    let merge = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write(LIST, &entries(&["a", "b"]));
    repo.commit_with(&format!("revert\n\nGardener-Revert: {side_bless}\n"));
    let error = error(&repo, &merge);
    assert!(
        error.contains("no commit on the first-parent chain"),
        "{error}"
    );

    // The merge itself is on main's first-parent chain: reverting it works.
    repo.git(&["reset", "-q", "--hard", &merge]);
    revert_with(&repo, &["a", "b"], &format!("Gardener-Revert: {merge}\n"));
    assert_eq!(
        restorable(&History::new(repo.root()), &merge, KNOWN)
            .unwrap()
            .cases
            .len(),
        1
    );
}

#[test]
fn two_trailers_in_one_commit_are_refused() {
    let (repo, bless) = blessed_main();
    revert_with(
        &repo,
        &["a", "b"],
        &format!("Gardener-Revert: {bless}\nGardener-Revert: {bless}\n"),
    );
    let error = error(&repo, &bless);
    assert!(error.contains("2 `Gardener-Revert` trailers"), "{error}");
}

#[test]
fn a_trailer_must_be_a_full_commit_id() {
    let (repo, bless) = blessed_main();
    let short = &bless[..12];
    for value in [
        short,
        "HEAD~1",
        "main",
        "--output=x",
        "0000000000000000000000000000000000000000",
    ] {
        repo.git(&["reset", "-q", "--hard", &bless]);
        revert_with(&repo, &["a", "b"], &format!("Gardener-Revert: {value}\n"));
        let error = error(&repo, &bless);
        let expected = if value.len() == 40 {
            "no commit on the first-parent chain"
        } else {
            "name the reverted commit by its full id"
        };
        assert!(error.contains(expected), "{value}: {error}");
    }
}

/// `main`: case `a` listed with `code.rs` v1; merge M fixes the code and
/// removes `a`. A `feature` branch starts there; returns (repo, M).
fn fixed_on_main() -> (Repo, String) {
    let repo = Repo::new("main");
    repo.write(LIST, &entry("a"));
    repo.write("code.rs", "v1\n");
    repo.commit();
    repo.write(LIST, "");
    repo.write("code.rs", "fixed\n");
    let fix = repo.commit();
    repo.git(&["checkout", "-q", "-b", "feature"]);
    (repo, fix)
}

#[test]
fn restoring_expectations_without_reverting_the_code_is_refused() {
    // An old bless plus unrelated code: re-add exactly what M removed and
    // regress elsewhere in the same commit, keeping M's code.
    let (repo, fix) = fixed_on_main();
    repo.write("other.rs", "regressed\n");
    revert_with(&repo, &["a"], &format!("Gardener-Revert: {fix}\n"));
    let error = error(&repo, &fix);
    assert!(error.contains("is not a revert of it"), "{error}");
}

#[test]
fn a_genuine_git_revert_restores_what_it_removed() {
    let (repo, fix) = fixed_on_main();
    repo.git(&["revert", "--no-commit", &fix]);
    repo.commit_with(&format!("revert: cluster 7\n\nGardener-Revert: {fix}\n"));
    let restorable = restorable(&History::new(repo.root()), &fix, KNOWN).unwrap();
    let ids: Vec<String> = restorable.cases.keys().map(ToString::to_string).collect();
    assert_eq!(ids, ["groq-suite:a"]);
}

#[test]
fn reapplying_the_code_after_a_revert_is_refused() {
    let (repo, fix) = fixed_on_main();
    repo.git(&["revert", "--no-commit", &fix]);
    repo.commit_with(&format!("revert: cluster 7\n\nGardener-Revert: {fix}\n"));
    // Launder: bring M's code back behind the restored entries.
    repo.write("code.rs", "fixed\n");
    let relaunder = repo.commit();
    let error = error(&repo, &fix);
    assert!(error.contains(&format!("commit {relaunder}")), "{error}");
    assert!(error.contains("verified reverts alone"), "{error}");
}

#[test]
fn stacked_genuine_reverts_pass() {
    let repo = Repo::new("main");
    repo.write(LIST, &entries(&["a", "b"]));
    repo.write("one.rs", "v1\n");
    repo.write("two.rs", "v1\n");
    repo.commit();
    repo.write(LIST, &entry("b"));
    repo.write("one.rs", "fixed\n");
    let first = repo.commit();
    repo.write(LIST, "");
    repo.write("two.rs", "fixed\n");
    let second = repo.commit();
    repo.git(&["checkout", "-q", "-b", "reverts"]);
    for merge in [&second, &first] {
        repo.git(&["revert", "--no-commit", merge]);
        repo.commit_with(&format!("revert\n\nGardener-Revert: {merge}\n"));
    }
    let restorable = restorable(&History::new(repo.root()), &second, KNOWN).unwrap();
    let ids: Vec<String> = restorable.cases.keys().map(ToString::to_string).collect();
    assert_eq!(ids, ["groq-suite:a", "groq-suite:b"]);
}

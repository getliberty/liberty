//! `prune` against throwaway repositories: never this machine's worktrees.

use camino::{Utf8Path, Utf8PathBuf};

use super::command::{plan, prune};
use super::verdict::{Keep, Verdict};
use crate::tidy::git_fixture::Repo;

/// A pid that no process has any more.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

/// The lock reason of the `locked` worktree: its owner is gone.
fn gone_reason() -> String {
    format!("claude agent (pid {})", dead_pid())
}

/// The lock reason of the `live` worktree: its owner (this test) runs.
fn live_reason() -> String {
    format!("claude agent (pid {})", std::process::id())
}

/// A repository on `main` with worktrees: `merged` (its branch is in
/// `main`), `ahead` (one commit `main` lacks), `dirty` (merged, with an
/// uncommitted file), `locked` (merged, locked by an agent that is gone),
/// `live` (merged, locked by an agent that runs) and `ignored` (merged,
/// holding an ignored file besides `target/`). Returns the `locked` reason.
fn fixture() -> (Repo, tempfile::TempDir, String) {
    let repo = Repo::new("main");
    repo.write("a.txt", "one\n");
    repo.write(".gitignore", "target/\nscratch/\n");
    repo.commit();
    let trees = tempfile::tempdir().unwrap();
    let at = |name: &str| trees.path().join(name).to_str().unwrap().to_owned();
    for name in ["merged", "ahead", "dirty", "locked", "live", "ignored"] {
        repo.git(&["worktree", "add", "-q", "-b", name, &at(name)]);
    }
    let ahead = Utf8PathBuf::from(at("ahead"));
    std::fs::write(ahead.join("b.txt"), "mine\n").unwrap();
    crate::process::output(repo.command().current_dir(&ahead).args(["add", "b.txt"])).unwrap();
    crate::process::output(
        repo.command()
            .current_dir(&ahead)
            .args(["commit", "-q", "-m", "ahead"]),
    )
    .unwrap();
    std::fs::write(Utf8PathBuf::from(at("dirty")).join("c.txt"), "wip\n").unwrap();
    let gone = gone_reason();
    repo.git(&["worktree", "lock", "--reason", &gone, &at("locked")]);
    repo.git(&["worktree", "lock", "--reason", &live_reason(), &at("live")]);
    let ignored = Utf8PathBuf::from(at("ignored"));
    std::fs::create_dir_all(ignored.join("scratch")).unwrap();
    std::fs::write(ignored.join("scratch/notes.md"), "keep me\n").unwrap();
    std::fs::create_dir_all(Utf8PathBuf::from(at("merged")).join("target/debug")).unwrap();
    std::fs::write(
        Utf8PathBuf::from(at("merged")).join("target/debug/x"),
        "build\n",
    )
    .unwrap();
    (repo, trees, gone)
}

fn verdict_of(judged: &[super::verdict::Judged], name: &str) -> Verdict {
    judged
        .iter()
        .find(|j| j.path.file_name() == Some(name))
        .unwrap_or_else(|| panic!("no worktree {name}"))
        .verdict
        .clone()
}

#[test]
fn head_is_relative_to_the_caller_and_never_the_candidate() {
    let (repo, _trees, _) = fixture();
    let judged = plan(repo.root(), &"HEAD".parse().unwrap(), false).unwrap();
    assert_eq!(verdict_of(&judged, "ahead"), Verdict::Keep(Keep::NotMerged));
    assert_eq!(verdict_of(&judged, "merged"), Verdict::Remove);
}

#[test]
fn only_merged_clean_unlocked_worktrees_are_planned_for_removal() {
    let (repo, _trees, gone) = fixture();
    let judged = plan(repo.root(), &"main".parse().unwrap(), false).unwrap();
    assert_eq!(judged[0].verdict, Verdict::Keep(Keep::Main));
    assert_eq!(
        verdict_of(&judged, "ignored"),
        Verdict::Keep(Keep::Ignored(vec!["scratch/".to_owned()]))
    );
    assert_eq!(verdict_of(&judged, "merged"), Verdict::Remove);
    assert_eq!(verdict_of(&judged, "ahead"), Verdict::Keep(Keep::NotMerged));
    assert_eq!(verdict_of(&judged, "dirty"), Verdict::Keep(Keep::Dirty(1)));
    assert_eq!(
        verdict_of(&judged, "locked"),
        Verdict::Keep(Keep::Locked(gone))
    );
    let unlocking = plan(repo.root(), &"main".parse().unwrap(), true).unwrap();
    assert_eq!(verdict_of(&unlocking, "locked"), Verdict::RemoveUnlocking);
    let live = verdict_of(&unlocking, "live");
    assert!(
        matches!(live, Verdict::Keep(Keep::LockOwnerLive { pid, .. }) if pid == std::process::id()),
        "{live:?}"
    );
}

#[test]
fn a_dry_run_removes_nothing_and_apply_removes_only_the_planned() {
    let (repo, trees, _) = fixture();
    let judged = plan(repo.root(), &"main".parse().unwrap(), true).unwrap();
    let mut downs: Vec<Utf8PathBuf> = Vec::new();
    let mut down = |path: &Utf8Path| {
        assert!(
            !path.exists(),
            "the testdb goes only after the worktree: {path}"
        );
        downs.push(path.to_owned());
        Ok(())
    };
    prune(repo.root(), &judged, false, &mut down).unwrap();
    assert!(trees.path().join("merged").exists());

    prune(repo.root(), &judged, true, &mut down).unwrap();
    for gone in ["merged", "locked"] {
        assert!(!trees.path().join(gone).exists(), "{gone}");
    }
    for kept in ["ahead", "dirty", "live", "ignored"] {
        assert!(trees.path().join(kept).exists(), "{kept}");
    }
    let mut names: Vec<_> = downs.iter().filter_map(|p| p.file_name()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["locked", "merged"],
        "each removed worktree's testdb goes too, a live-locked one's never"
    );
}

#[test]
fn a_worktree_a_process_works_in_is_kept() {
    let (repo, trees, _) = fixture();
    let merged = trees.path().join("merged");
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(&merged)
        .spawn()
        .unwrap();
    let judged = plan(repo.root(), &"main".parse().unwrap(), false);
    child.kill().unwrap();
    child.wait().unwrap();
    let verdict = verdict_of(&judged.unwrap(), "merged");
    assert!(
        matches!(verdict, Verdict::Keep(Keep::ProcessInside { .. })),
        "{verdict:?}"
    );
}

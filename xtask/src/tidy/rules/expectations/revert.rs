//! A commit since the base with the trailer `Gardener-Revert: <sha>`
//! reverts a merge, and may restore exactly the expectation entries that
//! `<sha>` removed: same ids, same statuses, all of them, nothing else.
//!
//! A trailer is honoured only when every check holds, else tidy stops with
//! an error naming the commit (security-relevant: a forged trailer would
//! let expectations grow):
//! - the value is a full 40-hex commit id (never a short sha, `HEAD~1` or a
//!   branch, and never a git option);
//! - `<sha>` is on the base's first-parent chain: an integrated merge of
//!   `main` (or `garden`), so neither a commit of the branch under check nor
//!   one merged in from a side branch;
//! - the reverting commit's own diff (against its first parent) adds back
//!   exactly the entries `<sha>`'s diff removed;
//! - the reverting commit is a real revert: its tree is what
//!   `git merge-tree --write-tree --merge-base=<sha> <commit>^1 <sha>^1`
//!   produces, so code and expectations are reverted together;
//! - a commit carries at most one trailer;
//! - the branch is revert-only: once any commit in `base..HEAD` carries a
//!   trailer, every commit there must be such a verified revert, so no later
//!   commit can re-apply the reverted code behind the restored entries.
//!   Reverts go on their own branch (the integrator's use).

use std::collections::{BTreeMap, HashSet};

use anyhow::Context as _;

use crate::expectations::{Expectations, Expected};
use crate::report::CaseId;
use crate::tidy::model::{History, lists_at};
use crate::upstream::CommitId;

/// The commit trailer naming the reverted commit.
pub(super) const TRAILER: &str = "Gardener-Revert";

/// Separates the commits of the trailer log.
const RECORD: char = '\x1e';
/// Separates a commit's id from its trailer values.
const FIELD: char = '\x1f';

/// The entries the `Gardener-Revert` commits in `base..HEAD` restore, after
/// checking each trailer (see the module docs).
pub(super) fn restorable(
    history: &History,
    base: &str,
    known: &[&str],
) -> anyhow::Result<Expectations> {
    let log = trailer_log(history, base)?;
    let commits = commits_with_trailers(&log)?;
    let mut restorable = Expectations::default();
    if commits.iter().all(|(_, values)| values.is_empty()) {
        return Ok(restorable);
    }
    let mut first_parent_chain: Option<HashSet<String>> = None;
    for (commit, values) in commits {
        let value = match values.as_slice() {
            [] => anyhow::bail!(
                "commit {commit} in {base}..HEAD carries no `{TRAILER}` trailer, but the branch \
                 restores expectations through one; a revert is honoured only on a branch of \
                 verified reverts alone: move other commits to their own branch"
            ),
            [value] => *value,
            _ => anyhow::bail!(
                "commit {commit} carries {} `{TRAILER}` trailers; a revert names exactly one commit",
                values.len()
            ),
        };
        let reverted = CommitId::parse(value).with_context(|| {
            format!(
                "`{TRAILER}: {value}` in commit {commit}: name the reverted commit by its full id"
            )
        })?;
        let chain = match &mut first_parent_chain {
            Some(chain) => chain,
            None => first_parent_chain.insert(first_parent_ids(history, base)?),
        };
        anyhow::ensure!(
            chain.contains(reverted.as_str()),
            "`{TRAILER}: {reverted}` in commit {commit} names no commit on the first-parent chain of \
             the base {base}; only a merge already integrated there can be reverted"
        );
        let removed = delta(history, &format!("{reverted}^1"), reverted.as_str(), known)?;
        let added = delta(history, commit, &format!("{commit}^1"), known)?;
        let (removed_statuses, added_statuses) = (statuses(&removed), statuses(&added));
        anyhow::ensure!(
            added_statuses == removed_statuses,
            "commit {commit} (`{TRAILER}: {reverted}`) must add back exactly the expectation \
             entries {reverted} removed; {}",
            mismatch(&removed_statuses, &added_statuses)
        );
        ensure_real_revert(history, commit, &reverted)?;
        restorable.cases.extend(removed.cases);
    }
    Ok(restorable)
}

/// The `git log` of `base..HEAD`, oldest first: one record per commit, its
/// id and its trailer values (see [`commits_with_trailers`]).
fn trailer_log(history: &History, base: &str) -> anyhow::Result<String> {
    let format =
        format!("--format={RECORD}%H{FIELD}%(trailers:key={TRAILER},valueonly,separator=%x1f)");
    history.git(&["log", "--reverse", &format, &format!("{base}..HEAD"), "--"])
}

/// Each commit of a [`trailer_log`] with its non-empty trailer values.
fn commits_with_trailers(log: &str) -> anyhow::Result<Vec<(&str, Vec<&str>)>> {
    let mut commits = Vec::new();
    for record in log.split(RECORD).filter(|record| !record.trim().is_empty()) {
        let (commit, trailers) = record
            .trim_end()
            .split_once(FIELD)
            .with_context(|| format!("unexpected `git log` record {record:?}"))?;
        let values: Vec<&str> = trailers
            .split(FIELD)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .collect();
        commits.push((commit, values));
    }
    Ok(commits)
}

/// Fails unless `commit` is exactly the revert of `reverted` onto its first
/// parent: its tree must be what reverting every change of `reverted`
/// (code and expectations together) produces. A commit that only restores
/// expectations, or reverts part of the change, is not a revert.
fn ensure_real_revert(history: &History, commit: &str, reverted: &CommitId) -> anyhow::Result<()> {
    let not_a_revert = || {
        format!(
            "commit {commit} carries `{TRAILER}: {reverted}` but is not a revert of it; \
             create it with `git revert {reverted}` (code and expectations together) and add the trailer"
        )
    };
    let merged = history
        .git(&[
            "merge-tree",
            "--write-tree",
            &format!("--merge-base={reverted}"),
            &format!("{commit}^1"),
            &format!("{reverted}^1"),
        ])
        .with_context(not_a_revert)?;
    let expected = merged
        .lines()
        .next()
        .context("`git merge-tree` printed no tree")?
        .trim();
    let actual = history.git(&["rev-parse", &format!("{commit}^{{tree}}")])?;
    anyhow::ensure!(expected == actual.trim(), not_a_revert());
    Ok(())
}

/// The full ids on `base`'s first-parent chain.
fn first_parent_ids(history: &History, base: &str) -> anyhow::Result<HashSet<String>> {
    let ids = history.git(&["rev-list", "--first-parent", base, "--"])?;
    Ok(ids.lines().map(str::to_owned).collect())
}

/// The entries of `new` that `old` lacks or lists with another status.
fn delta(history: &History, new: &str, old: &str, known: &[&str]) -> anyhow::Result<Expectations> {
    let new = lists_at(history, new, known)?;
    let old = lists_at(history, old, known)?;
    let mut delta = Expectations::default();
    delta
        .cases
        .extend(new.cases.into_iter().filter(|(id, entry)| {
            old.cases
                .get(id)
                .is_none_or(|before| before.status != entry.status)
        }));
    Ok(delta)
}

fn statuses(lists: &Expectations) -> BTreeMap<&CaseId, Expected> {
    lists
        .cases
        .iter()
        .map(|(id, entry)| (id, entry.status))
        .collect()
}

/// What differs between the entries a commit removed and those its revert
/// adds back, for the error message.
fn mismatch(removed: &BTreeMap<&CaseId, Expected>, added: &BTreeMap<&CaseId, Expected>) -> String {
    let missing: Vec<String> = removed
        .iter()
        .filter(|(id, status)| added.get(*id) != Some(*status))
        .map(|(id, _)| id.to_string())
        .collect();
    let extra: Vec<String> = added
        .iter()
        .filter(|(id, status)| removed.get(*id) != Some(*status))
        .map(|(id, _)| id.to_string())
        .collect();
    format!(
        "not restored: [{}]; not removed by it: [{}]",
        missing.join(", "),
        extra.join(", ")
    )
}

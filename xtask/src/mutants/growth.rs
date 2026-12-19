//! Whether the baseline only shrank versus the base revision: the judgement
//! behind the tidy rule `mutants-baseline`. Every entry that is new or higher
//! is growth, with one exception: seeding a target, in the change that adds
//! it to `seeded`, sanctioned by a decision added in the same change, and only
//! for files with no entries at the base (so moving a file to an unseeded
//! target in the table cannot re-seed it). A renamed function or file is a
//! new key, so its survivors are growth from 0: the check fails closed.

use std::collections::BTreeSet;

use anyhow::Context as _;
use clap::ValueEnum as _;

use super::baseline::{Baseline, Key};
use super::targets::{TargetId, owner};
use crate::tidy::ratchet::{self, Counts};

/// The line of a decision that sanctions seeding targets:
/// `Mutants-Seed: <target>, <target>`.
pub(crate) const SEED_LINE: &str = "Mutants-Seed:";

/// The targets the `Mutants-Seed:` lines of `decisions` (their texts) name;
/// an error for a name that is no target.
pub(crate) fn sanctioned<'a>(
    decisions: impl IntoIterator<Item = &'a str>,
) -> anyhow::Result<BTreeSet<TargetId>> {
    let mut ids = BTreeSet::new();
    for text in decisions {
        for line in text
            .lines()
            .filter_map(|l| l.trim().strip_prefix(SEED_LINE))
        {
            for name in line.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                let id = TargetId::from_str(name, false)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("`{SEED_LINE}` names `{name}`, which is no target"))?;
                ids.insert(id);
            }
        }
    }
    Ok(ids)
}

/// Why `now` (the working tree's baseline) is not a shrink of `before` (the
/// base revision's), given the targets a decision added since the base
/// sanctions seeding (`sanctioned`). Empty when it only shrank.
pub(crate) fn growth(
    before: &Baseline,
    now: &Baseline,
    sanctioned: &BTreeSet<TargetId>,
) -> Vec<String> {
    let mut problems: Vec<String> = before
        .seeded
        .difference(&now.seeded)
        .map(|id| format!("target {id} is no longer in `seeded`; a seeded target stays seeded"))
        .collect();
    let newly: BTreeSet<TargetId> = now.seeded.difference(&before.seeded).copied().collect();
    problems.extend(newly.difference(sanctioned).map(|id| {
        format!(
            "target {id} is seeded in this change without a decision: add a docs/decisions/ \
             file with the line `{SEED_LINE} {id}` (an owner-reviewed act)"
        )
    }));
    let files_at_base: BTreeSet<&str> = before.allowed.keys().map(|k| k.file.as_str()).collect();
    let exempt = |key: &Key| {
        !files_at_base.contains(key.file.as_str())
            && owner(&key.file).is_some_and(|id| newly.contains(&id) && sanctioned.contains(&id))
    };
    let judged: Counts<Key> = now
        .allowed
        .iter()
        .filter(|(key, _)| !exempt(key))
        .map(|(key, &count)| (key.clone(), count))
        .collect();
    problems.extend(
        ratchet::grown(&before.allowed, &judged)
            .into_iter()
            .map(|g| {
                format!(
                    "{}: grew from {} to {} surviving mutants; kill the new survivors instead \
             (a renamed function or file counts as new)",
                    g.key, g.was, g.now
                )
            }),
    );
    problems
}

/// Entries of `now` whose file or function is gone: a file `text_of` does
/// not find, or one with no `fn` named like the function's last segment
/// (`<impl Debug for X>::fmt` → `fmt`). A moved or renamed function leaves
/// such an entry behind, and its survivors then count as new under the new
/// key; a full blessed run of the target drops it. O(entries × file size).
pub(crate) fn orphans(
    now: &Baseline,
    mut text_of: impl FnMut(&str) -> anyhow::Result<Option<String>>,
) -> anyhow::Result<Vec<String>> {
    let mut problems = Vec::new();
    for key in now.allowed.keys() {
        let gone = match text_of(&key.file)? {
            None => "the file no longer exists",
            Some(text) if !key.function.as_deref().is_none_or(|f| defines(&text, f)) => {
                "the file defines no such function"
            }
            Some(_) => continue,
        };
        let target = owner(&key.file).map_or_else(|| "<target>".to_owned(), |id| id.to_string());
        problems.push(format!(
            "{key}: {gone}; kill its survivors under their new name, then rerun \
             `cargo xtask mutants --module {target} --bless` to drop the entry"
        ));
    }
    Ok(problems)
}

/// Whether `text` has a `fn` named like the last path segment of `function`.
fn defines(text: &str, function: &str) -> bool {
    let name = function.rsplit("::").next().unwrap_or(function);
    ["(", "<"]
        .iter()
        .any(|next| text.contains(&format!("fn {name}{next}")))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{growth, orphans, sanctioned};
    use crate::mutants::baseline::{Baseline, Key};
    use crate::mutants::targets::TargetId;

    const PLAN: &str = "crates/liberty-store/src/write/plan/planner.rs";
    const SEQ: &str = "crates/liberty-store/src/log/sequencer.rs";

    fn baseline(entries: &[(&str, &str, usize)], seeded: &[TargetId]) -> Baseline {
        Baseline {
            seeded: seeded.iter().copied().collect(),
            allowed: entries
                .iter()
                .map(|(file, function, count)| {
                    let key = Key {
                        file: (*file).to_owned(),
                        function: Some((*function).to_owned()),
                    };
                    (key, *count)
                })
                .collect(),
        }
    }

    fn ids(ids: &[TargetId]) -> BTreeSet<TargetId> {
        ids.iter().copied().collect()
    }

    #[test]
    fn a_shrink_passes_and_a_new_or_higher_entry_is_growth() {
        let before = baseline(&[(PLAN, "plan", 2)], &[TargetId::StoreWrite]);
        let shrunk = baseline(&[(PLAN, "plan", 1)], &[TargetId::StoreWrite]);
        assert_eq!(growth(&before, &shrunk, &ids(&[])), Vec::<String>::new());
        let grown = baseline(
            &[(PLAN, "plan", 3), (PLAN, "renamed", 1)],
            &[TargetId::StoreWrite],
        );
        let problems = growth(&before, &grown, &ids(&[]));
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems[1].contains("`renamed`: grew from 0 to 1"),
            "{problems:?}"
        );
    }

    #[test]
    fn seeding_needs_a_decision_and_covers_only_the_newly_seeded_target() {
        let before = baseline(&[(PLAN, "plan", 2)], &[TargetId::StoreWrite]);
        let seeding = baseline(
            &[(PLAN, "plan", 2), (SEQ, "next", 4)],
            &[TargetId::StoreWrite, TargetId::StoreLog],
        );
        let sanction = ids(&[TargetId::StoreLog]);
        assert_eq!(growth(&before, &seeding, &sanction), Vec::<String>::new());
        let problems = growth(&before, &seeding, &ids(&[]));
        assert!(
            problems
                .iter()
                .any(|p| p.contains("Mutants-Seed: store-log")),
            "{problems:?}"
        );
        // A sanction for store-log does not let store-write (seeded before) grow.
        let both = baseline(
            &[(PLAN, "plan", 3), (SEQ, "next", 4)],
            &[TargetId::StoreWrite, TargetId::StoreLog],
        );
        let problems = growth(&before, &both, &sanction);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("`plan`: grew from 2 to 3"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_file_with_entries_at_the_base_is_never_exempt() {
        // The file had entries (under a target seeded at the base); the
        // table later moves it to a target this change seeds.
        let before = baseline(&[(SEQ, "next", 1)], &[TargetId::StoreWrite]);
        let now = baseline(
            &[(SEQ, "next", 5)],
            &[TargetId::StoreWrite, TargetId::StoreLog],
        );
        let problems = growth(&before, &now, &ids(&[TargetId::StoreLog]));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("grew from 1 to 5"), "{problems:?}");
    }

    #[test]
    fn a_seeded_target_stays_seeded() {
        let before = baseline(&[], &[TargetId::StoreWrite]);
        let problems = growth(&before, &baseline(&[], &[]), &ids(&[]));
        assert!(
            problems[0].contains("no longer in `seeded`"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_decision_sanctions_the_targets_its_mutants_seed_line_names() {
        let text = "# x\n\nMutants-Seed: auth, store-scoping\nother text naming mutate\n";
        let named = sanctioned([text]).unwrap();
        assert_eq!(named, ids(&[TargetId::Auth, TargetId::StoreScoping]));
        let error = sanctioned(["Mutants-Seed: auth, nope\n"])
            .unwrap_err()
            .to_string();
        assert!(error.contains("`nope`"), "{error}");
        assert_eq!(sanctioned(["no seed line"]).unwrap(), ids(&[]));
    }

    #[test]
    fn an_entry_whose_file_or_function_is_gone_is_an_orphan() {
        let now = baseline(
            &[
                (PLAN, "<impl Debug for Plan>::fmt", 1),
                (PLAN, "Planner::gone", 1),
                (SEQ, "next", 1),
            ],
            &[TargetId::StoreWrite],
        );
        let problems = orphans(&now, |file| {
            Ok((file == PLAN).then(|| "impl Planner { fn fmt(&self) {} fn kept<T>() {} }".into()))
        })
        .unwrap();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems[1].contains("`Planner::gone`: the file defines no such function"),
            "{problems:?}"
        );
        assert!(
            problems[0].contains("sequencer.rs `next`: the file no longer exists")
                && problems[0].contains("--module store-log --bless"),
            "{problems:?}"
        );
    }
}

//! Diffs: runs of deleted, inserted and equal text.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::text::to_i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Delete,
    Equal,
    Insert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Diff {
    pub(crate) op: Op,
    pub(crate) text: Vec<u16>,
}

impl Diff {
    pub(crate) fn new(op: Op, text: Vec<u16>) -> Self {
        Self { op, text }
    }
}

/// The source text: equalities and deletions.
pub(crate) fn source_text(diffs: &[Diff]) -> Vec<u16> {
    text_without(diffs, Op::Insert)
}

/// The destination text: equalities and insertions.
pub(crate) fn destination_text(diffs: &[Diff]) -> Vec<u16> {
    text_without(diffs, Op::Delete)
}

/// The text of every diff but the `skipped` ones, in order. O(text).
fn text_without(diffs: &[Diff], skipped: Op) -> Vec<u16> {
    diffs
        .iter()
        .filter(|d| d.op != skipped)
        .flat_map(|d| d.text.iter().copied())
        .collect()
}

/// Maps a position in the source text to the destination text
/// (`xIndex`).
pub(crate) fn x_index(diffs: &[Diff], location: i64) -> i64 {
    let mut chars1 = 0;
    let mut chars2 = 0;
    let mut last_chars1 = 0;
    let mut last_chars2 = 0;
    let mut overshot = None;
    for diff in diffs {
        if diff.op != Op::Insert {
            chars1 += to_i64(diff.text.len());
        }
        if diff.op != Op::Delete {
            chars2 += to_i64(diff.text.len());
        }
        if chars1 > location {
            overshot = Some(diff.op);
            break;
        }
        last_chars1 = chars1;
        last_chars2 = chars2;
    }
    if overshot == Some(Op::Delete) {
        // The location was deleted.
        return last_chars2;
    }
    last_chars2 + (location - last_chars1)
}

/// The number of inserted, deleted or substituted characters.
pub(crate) fn levenshtein(diffs: &[Diff]) -> i64 {
    let mut leven = 0;
    let mut insertions = 0;
    let mut deletions = 0;
    for diff in diffs {
        let len = to_i64(diff.text.len());
        match diff.op {
            Op::Insert => insertions += len,
            Op::Delete => deletions += len,
            Op::Equal => {
                leven += insertions.max(deletions);
                insertions = 0;
                deletions = 0;
            }
        }
    }
    leven + insertions.max(deletions)
}

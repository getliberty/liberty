//! The diff entry point: strips the common affixes, then picks the
//! cheapest strategy for the middle (`diff`, `doDiff`, `computeDiff`).
//!
//! The original stops refining after a one-second wall-clock deadline and
//! settles for delete + insert where it stopped. This port does the same
//! after `max_text_diff_steps` steps ([`LIMITS`]) instead, a deliberate
//! deviation: the result no longer depends on the machine or its load. Ordinary patches stay far
//! below the budget, so their results are the original's.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::context::LIMITS;
use crate::dmp::diff::affix::{common_prefix, common_suffix};
use crate::dmp::diff::bisect::bisect;
use crate::dmp::diff::cleanup::cleanup_merge;
use crate::dmp::diff::half_match::half_match;
use crate::dmp::diff::model::{Diff, Op};
use crate::dmp::diff::surrogate::adjust_for_surrogate_pairs;
use crate::dmp::text::index_of;

/// What is left of `max_text_diff_steps` ([`LIMITS`]): steps of Myers'
/// algorithm one diff may take before it settles for delete + insert on
/// what is left.
pub(crate) struct Budget(pub(super) u64);

impl Budget {
    /// Spends `steps`; `false` once the budget is gone.
    pub(crate) fn spend(&mut self, steps: u64) -> bool {
        self.0 = self.0.saturating_sub(steps);
        self.0 > 0
    }
}

/// The character-level diff of two texts (line mode off).
pub(crate) fn diff(text1: &[u16], text2: &[u16]) -> Vec<Diff> {
    diff_within(text1, text2, LIMITS.max_text_diff_steps)
}

/// [`diff`] with a budget of `steps`.
pub(crate) fn diff_within(text1: &[u16], text2: &[u16], steps: u64) -> Vec<Diff> {
    let mut diffs = do_diff(text1, text2, &mut Budget(steps));
    adjust_for_surrogate_pairs(&mut diffs);
    diffs
}

pub(crate) fn do_diff(text1: &[u16], text2: &[u16], budget: &mut Budget) -> Vec<Diff> {
    if text1 == text2 {
        return if text1.is_empty() {
            Vec::new()
        } else {
            vec![Diff::new(Op::Equal, text1.to_vec())]
        };
    }
    let prefix = common_prefix(text1, text2);
    let (common_start, text1, text2) = (&text1[..prefix], &text1[prefix..], &text2[prefix..]);
    let suffix = common_suffix(text1, text2);
    let common_end = &text1[text1.len() - suffix..];
    let text1 = &text1[..text1.len() - suffix];
    let text2 = &text2[..text2.len() - suffix];

    let mut diffs = compute(text1, text2, budget);
    if !common_start.is_empty() {
        diffs.insert(0, Diff::new(Op::Equal, common_start.to_vec()));
    }
    if !common_end.is_empty() {
        diffs.push(Diff::new(Op::Equal, common_end.to_vec()));
    }
    cleanup_merge(diffs)
}

/// Diffs two texts that share no prefix or suffix.
fn compute(text1: &[u16], text2: &[u16], budget: &mut Budget) -> Vec<Diff> {
    if text1.is_empty() {
        return vec![Diff::new(Op::Insert, text2.to_vec())];
    }
    if text2.is_empty() {
        return vec![Diff::new(Op::Delete, text1.to_vec())];
    }
    let first_longer = text1.len() > text2.len();
    let (long, short) = if first_longer {
        (text1, text2)
    } else {
        (text2, text1)
    };
    if let Some(i) = index_of(long, short, 0) {
        // The shorter text is inside the longer one.
        let edge = if first_longer { Op::Delete } else { Op::Insert };
        return vec![
            Diff::new(edge, long[..i].to_vec()),
            Diff::new(Op::Equal, short.to_vec()),
            Diff::new(edge, long[i + short.len()..].to_vec()),
        ];
    }
    if short.len() == 1 {
        // After the previous check the character cannot be an equality.
        return vec![
            Diff::new(Op::Delete, text1.to_vec()),
            Diff::new(Op::Insert, text2.to_vec()),
        ];
    }
    if let Some(found) = half_match(text1, text2) {
        let mut diffs = do_diff(&found.text1_a, &found.text2_a, budget);
        diffs.push(Diff::new(Op::Equal, found.common));
        diffs.extend(do_diff(&found.text1_b, &found.text2_b, budget));
        return diffs;
    }
    bisect(text1, text2, budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmp::diff::model::{destination_text, source_text};

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn an_exhausted_budget_settles_for_delete_and_insert() {
        // No common affix and no half match: only bisection finds the
        // shared letters.
        let (a, b) = (units("abcd1234"), units("1a2b3c4d"));
        let full = diff(&a, &b);
        assert!(full.len() > 2, "{full:?}");
        let starved = diff_within(&a, &b, 1);
        let ops: Vec<Op> = starved.iter().map(|d| d.op).collect();
        assert_eq!(ops, [Op::Delete, Op::Insert]);
        for diffs in [full, starved] {
            assert_eq!(source_text(&diffs), a);
            assert_eq!(destination_text(&diffs), b);
        }
    }

    #[test]
    fn large_unrelated_texts_stay_within_the_budget() {
        let a: Vec<u16> = (0..20_000_u16).map(|i| i % 251).collect();
        let b: Vec<u16> = (0..20_000_u16).map(|i| i % 241 + 300).collect();
        let diffs = diff(&a, &b);
        assert_eq!(source_text(&diffs), a);
        assert_eq!(destination_text(&diffs), b);
    }
}

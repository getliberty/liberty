//! Pads the text and the outer patches so that edits at the very start or
//! end of the text have context to match (`addPadding`).
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::diff::{Diff, Op};
use crate::dmp::patch::DmpPatch;
use crate::dmp::text::to_i64;

/// Shifts all patches by `margin`, extends the first and last patch with
/// padding context and returns the padding (`\u{1}\u{2}...`).
pub(crate) fn add_padding(patches: &mut [DmpPatch], margin: usize) -> Vec<u16> {
    // Units 1, 2, …, saturating at U+FFFF past 65 535 units.
    let padding: Vec<u16> = (1..=u16::MAX)
        .chain(std::iter::repeat(u16::MAX))
        .take(margin)
        .collect();
    let pad = to_i64(margin);
    for patch in patches.iter_mut() {
        patch.start1 += pad;
        patch.start2 += pad;
    }

    if let Some(first) = patches.first_mut() {
        match first.diffs.first_mut() {
            Some(diff) if diff.op == Op::Equal => {
                if margin > diff.text.len() {
                    let extra = margin - diff.text.len();
                    let mut text = padding[diff.text.len()..].to_vec();
                    text.extend_from_slice(&diff.text);
                    diff.text = text;
                    let extra = to_i64(extra);
                    first.start1 -= extra;
                    first.start2 -= extra;
                    first.length1 += extra;
                    first.length2 += extra;
                }
            }
            _ => {
                first.diffs.insert(0, Diff::new(Op::Equal, padding.clone()));
                first.start1 -= pad;
                first.start2 -= pad;
                first.length1 += pad;
                first.length2 += pad;
            }
        }
    }

    if let Some(last) = patches.last_mut() {
        match last.diffs.last_mut() {
            Some(diff) if diff.op == Op::Equal => {
                if margin > diff.text.len() {
                    let extra = margin - diff.text.len();
                    diff.text.extend_from_slice(&padding[..extra]);
                    let extra = to_i64(extra);
                    last.length1 += extra;
                    last.length2 += extra;
                }
            }
            _ => {
                last.diffs.push(Diff::new(Op::Equal, padding.clone()));
                last.length1 += pad;
                last.length2 += pad;
            }
        }
    }
    padding
}

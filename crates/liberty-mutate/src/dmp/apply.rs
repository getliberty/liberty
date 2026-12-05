//! Applies patches to a text, fuzzily (`applyPatches` of
//! `@sanity/diff-match-patch`, with `allowExceedingIndices`).
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::bitap::{MAX_BITS, find};
use crate::dmp::diff::{
    Diff, Op, cleanup_semantic_lossless, destination_text, diff, levenshtein, source_text, x_index,
};
use crate::dmp::padding::add_padding;
use crate::dmp::patch::DmpPatch;
use crate::dmp::split_max::split_max;
use crate::dmp::text::{len_i64, span, to_i64, to_string, units};
use crate::dmp::utf8::adjust_indices_to_ucs2;

/// Context around each patch.
const MARGIN: usize = 4;
/// How close a large deletion's content must be to the expected content
/// (0.0 = perfection, 1.0 = very loose).
const DELETE_THRESHOLD: f64 = 0.4;

/// Applies `patches` to `text`. Patches whose context cannot be found are
/// skipped, as in the original.
///
/// The result is JavaScript text and may in rare cases hold an unpaired
/// surrogate (when a patch splits a pair); such units become U+FFFD.
pub(crate) fn apply_patches(patches: &[DmpPatch], text: &str) -> String {
    if patches.is_empty() {
        return text.to_owned();
    }
    let base = units(text);
    let mut patches = patches.to_vec();
    adjust_indices_to_ucs2(&mut patches, &base);
    let padding = add_padding(&mut patches, MARGIN);
    let mut text = padding.clone();
    text.extend_from_slice(&base);
    text.extend_from_slice(&padding);
    split_max(&mut patches, MARGIN);

    let max_bits = to_i64(MAX_BITS);
    // How far the previous patch landed from where it was expected.
    let mut delta: i64 = 0;
    for patch in &patches {
        let expected = patch.start2.saturating_add(delta);
        let text1 = source_text(&patch.diffs);
        let text1_len = len_i64(&text1);
        let Some((start_loc, end_loc)) = locate(&text, &text1, expected) else {
            delta = delta.saturating_sub(patch.length2.saturating_sub(patch.length1));
            continue;
        };
        let start = to_i64(start_loc);
        delta = start - expected;
        let found = match end_loc {
            None => span(&text, start, start + text1_len),
            Some(end) => span(&text, start, to_i64(end) + max_bits),
        };
        if text[found.clone()] == text1[..] {
            // A perfect match: splice in the replacement.
            let replaced = span(&text, start, start + text1_len);
            text.splice(replaced, destination_text(&patch.diffs));
            continue;
        }
        // An imperfect match: map positions through a diff of the two.
        let diffs = diff(&text1, &text[found]);
        if text1.len() > MAX_BITS
            && crate::jsnum::from_i64(levenshtein(&diffs)) / crate::jsnum::from_i64(text1_len)
                > DELETE_THRESHOLD
        {
            // The ends match, but the content is unacceptably different.
            continue;
        }
        apply_mapped(&mut text, patch, start, &cleanup_semantic_lossless(diffs));
    }
    let pad = len_i64(&padding);
    to_string(&text[span(&text, pad, len_i64(&text) - pad)])
}

/// Where the source text `text1` of a patch expected at `expected` is in
/// `text`: its start, and for a text longer than [`MAX_BITS`] (only a
/// monster delete) the start of its last `MAX_BITS` units, both ends
/// matched separately.
fn locate(text: &[u16], text1: &[u16], expected: i64) -> Option<(usize, Option<usize>)> {
    if text1.len() <= MAX_BITS {
        return find(text, text1, expected).map(|start| (start, None));
    }
    let head = &text1[..MAX_BITS];
    let tail = &text1[text1.len() - MAX_BITS..];
    let start = find(text, head, expected)?;
    let tail_expected = expected.saturating_add(len_i64(text1) - to_i64(MAX_BITS));
    match find(text, tail, tail_expected) {
        Some(end) if start < end => Some((start, Some(end))),
        _ => None,
    }
}

/// Applies the edits of `patch` to `text` at `start`, mapping each position
/// of the patch's source text through `diffs` (the source against what was
/// found there).
fn apply_mapped(text: &mut Vec<u16>, patch: &DmpPatch, start: i64, diffs: &[Diff]) {
    let mut index1: i64 = 0;
    let mut index2: i64 = 0;
    for edit in &patch.diffs {
        if edit.op != Op::Equal {
            index2 = x_index(diffs, index1);
        }
        match edit.op {
            Op::Insert => {
                let at = span(text, 0, start + index2).end;
                text.splice(at..at, edit.text.iter().copied());
            }
            Op::Delete => {
                let resume = x_index(diffs, index1 + len_i64(&edit.text));
                let from = span(text, 0, start + index2).end;
                let to = span(text, 0, start + resume).end.max(from);
                text.splice(from..to, std::iter::empty());
            }
            Op::Equal => {}
        }
        if edit.op != Op::Delete {
            index1 += len_i64(&edit.text);
        }
    }
}

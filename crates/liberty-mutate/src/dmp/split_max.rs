//! Breaks patches whose source is longer than Bitap can match into
//! smaller ones with overlapping context (`splitMax`).
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::bitap::MAX_BITS;
use crate::dmp::diff::{Diff, Op, destination_text, source_text};
use crate::dmp::patch::DmpPatch;
use crate::dmp::text::{len_i64, to_i64, to_usize};

pub(crate) fn split_max(patches: &mut Vec<DmpPatch>, margin: usize) {
    let patch_size = to_i64(MAX_BITS);
    let margin_i = to_i64(margin);
    let mut x = 0;
    while x < patches.len() {
        if patches[x].length1 <= patch_size {
            x += 1;
            continue;
        }
        let mut big = patches.remove(x);
        let mut start1 = big.start1;
        let mut start2 = big.start2;
        let mut pre_context: Vec<u16> = Vec::new();
        let mut insert_at = x;
        while !big.diffs.is_empty() {
            let context_len = len_i64(&pre_context);
            let mut patch = DmpPatch::new(start1 - context_len, start2 - context_len);
            if !pre_context.is_empty() {
                patch.length1 = context_len;
                patch.length2 = context_len;
                patch.diffs.push(Diff::new(Op::Equal, pre_context.clone()));
            }
            let changed = take_diffs(&mut patch, &mut big, (&mut start1, &mut start2), margin_i);
            // The head context of the next patch.
            let destination = destination_text(&patch.diffs);
            pre_context = destination[destination.len().saturating_sub(margin)..].to_vec();
            append_post_context(&mut patch, &big, margin);
            if changed {
                patches.insert(insert_at, patch);
                insert_at += 1;
            }
        }
        x = insert_at;
    }
}

/// Moves diffs from the front of `big` into `patch` while its source fits
/// in [`MAX_BITS`] less `margin`, advancing the starts `(start1, start2)`
/// past them; whether it took any insertion or deletion (a patch of
/// context alone is dropped).
fn take_diffs(
    patch: &mut DmpPatch,
    big: &mut DmpPatch,
    (start1, start2): (&mut i64, &mut i64),
    margin: i64,
) -> bool {
    let patch_size = to_i64(MAX_BITS);
    let mut changed = false;
    while !big.diffs.is_empty() && patch.length1 < patch_size - margin {
        let op = big.diffs[0].op;
        let text_len = len_i64(&big.diffs[0].text);
        if op == Op::Insert {
            // Insertions are harmless.
            patch.length2 += text_len;
            *start2 += text_len;
            patch.diffs.push(big.diffs.remove(0));
            changed = true;
        } else if op == Op::Delete
            && patch.diffs.len() == 1
            && patch.diffs[0].op == Op::Equal
            && text_len > 2 * patch_size
        {
            // A large deletion passes in one chunk.
            patch.length1 += text_len;
            *start1 += text_len;
            changed = true;
            patch.diffs.push(big.diffs.remove(0));
        } else {
            // Deletion or equality: take only as much as fits.
            let take = to_usize(patch_size - patch.length1 - margin);
            let source = &big.diffs[0].text;
            let piece: Vec<u16> = source[..take.min(source.len())].to_vec();
            let piece_len = len_i64(&piece);
            patch.length1 += piece_len;
            *start1 += piece_len;
            if op == Op::Equal {
                patch.length2 += piece_len;
                *start2 += piece_len;
            } else {
                changed = true;
            }
            if piece.len() == big.diffs[0].text.len() {
                big.diffs.remove(0);
            } else {
                big.diffs[0].text.drain(..piece.len());
            }
            patch.diffs.push(Diff::new(op, piece));
        }
    }
    changed
}

/// Appends the first `margin` units of what is left of `big`'s source to
/// `patch` as its tail context.
fn append_post_context(patch: &mut DmpPatch, big: &DmpPatch, margin: usize) {
    let source = source_text(&big.diffs);
    let post_context: Vec<u16> = source[..margin.min(source.len())].to_vec();
    if !post_context.is_empty() {
        let post_len = len_i64(&post_context);
        patch.length1 += post_len;
        patch.length2 += post_len;
        match patch.diffs.last_mut() {
            Some(last) if last.op == Op::Equal => last.text.extend(post_context),
            _ => patch.diffs.push(Diff::new(Op::Equal, post_context)),
        }
    }
}

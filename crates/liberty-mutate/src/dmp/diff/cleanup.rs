//! Diff normalization: merging runs (`cleanupMerge`) and aligning edits to
//! word and line boundaries (`cleanupSemanticLossless`).
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::diff::affix::{common_prefix, common_suffix};
use crate::dmp::diff::model::{Diff, Op};

/// Merges adjacent runs of the same kind, factors common affixes out of
/// edit pairs and slides single edits over neighbouring equalities.
pub(crate) fn cleanup_merge(diffs: Vec<Diff>) -> Vec<Diff> {
    let mut diffs = diffs;
    loop {
        diffs = merge_runs(diffs);
        if !shift_single_edits(&mut diffs) {
            return diffs;
        }
    }
}

fn concat(a: &[u16], b: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    out
}

fn merge_runs(mut diffs: Vec<Diff>) -> Vec<Diff> {
    // A dummy equality at the end flushes the last run.
    diffs.push(Diff::new(Op::Equal, Vec::new()));
    let mut pointer = 0;
    let mut count_delete = 0;
    let mut count_insert = 0;
    let mut text_delete: Vec<u16> = Vec::new();
    let mut text_insert: Vec<u16> = Vec::new();
    while pointer < diffs.len() {
        match diffs[pointer].op {
            Op::Insert => {
                count_insert += 1;
                text_insert.extend_from_slice(&diffs[pointer].text);
                pointer += 1;
            }
            Op::Delete => {
                count_delete += 1;
                text_delete.extend_from_slice(&diffs[pointer].text);
                pointer += 1;
            }
            Op::Equal => {
                let run = count_delete + count_insert;
                if run > 1 {
                    if count_delete != 0 && count_insert != 0 {
                        pointer = factor_affixes(
                            &mut diffs,
                            (pointer, run),
                            &mut text_insert,
                            &mut text_delete,
                        );
                    }
                    pointer = replace_run(
                        &mut diffs,
                        pointer - run..pointer,
                        &mut text_delete,
                        &mut text_insert,
                    ) + 1;
                } else if pointer != 0 && diffs[pointer - 1].op == Op::Equal {
                    let merged = diffs.remove(pointer).text;
                    diffs[pointer - 1].text.extend(merged);
                } else {
                    pointer += 1;
                }
                count_insert = 0;
                count_delete = 0;
                text_delete.clear();
                text_insert.clear();
            }
        }
    }
    if diffs.last().is_some_and(|d| d.text.is_empty()) {
        diffs.pop();
    }
    diffs
}

/// Moves the common prefix of a run's inserted and deleted texts into the
/// equality before the run (a new one at the start when there is none) and
/// their common suffix into the equality at `pointer`, which ends the run
/// of `run` edits. Returns where that equality now is.
fn factor_affixes(
    diffs: &mut Vec<Diff>,
    (mut pointer, run): (usize, usize),
    text_insert: &mut Vec<u16>,
    text_delete: &mut Vec<u16>,
) -> usize {
    let prefix = common_prefix(text_insert, text_delete);
    if prefix != 0 {
        let before = pointer - run;
        if before > 0 && diffs[before - 1].op == Op::Equal {
            diffs[before - 1]
                .text
                .extend_from_slice(&text_insert[..prefix]);
        } else {
            diffs.insert(0, Diff::new(Op::Equal, text_insert[..prefix].to_vec()));
            pointer += 1;
        }
        text_insert.drain(..prefix);
        text_delete.drain(..prefix);
    }
    let suffix = common_suffix(text_insert, text_delete);
    if suffix != 0 {
        let cut = text_insert.len() - suffix;
        diffs[pointer].text = concat(&text_insert[cut..], &diffs[pointer].text);
        text_insert.truncate(cut);
        text_delete.truncate(text_delete.len() - suffix);
    }
    pointer
}

/// Replaces the edits at `run` with one deletion of `text_delete` and one
/// insertion of `text_insert` (each only when not empty); returns the index
/// after them.
fn replace_run(
    diffs: &mut Vec<Diff>,
    run: std::ops::Range<usize>,
    text_delete: &mut Vec<u16>,
    text_insert: &mut Vec<u16>,
) -> usize {
    let mut pointer = run.start;
    diffs.drain(run);
    if !text_delete.is_empty() {
        diffs.insert(pointer, Diff::new(Op::Delete, std::mem::take(text_delete)));
        pointer += 1;
    }
    if !text_insert.is_empty() {
        diffs.insert(pointer, Diff::new(Op::Insert, std::mem::take(text_insert)));
        pointer += 1;
    }
    pointer
}

/// `A<ins>BA</ins>C` becomes `<ins>AB</ins>AC`; returns whether anything
/// moved.
fn shift_single_edits(diffs: &mut Vec<Diff>) -> bool {
    let mut changed = false;
    let mut pointer = 1;
    while pointer + 1 < diffs.len() {
        if diffs[pointer - 1].op == Op::Equal && diffs[pointer + 1].op == Op::Equal {
            let prev = diffs[pointer - 1].text.clone();
            let edit = diffs[pointer].text.clone();
            let next = diffs[pointer + 1].text.clone();
            if edit.ends_with(&prev) {
                diffs[pointer].text = concat(&prev, &edit[..edit.len() - prev.len()]);
                diffs[pointer + 1].text = concat(&prev, &next);
                diffs.remove(pointer - 1);
                changed = true;
            } else if edit.starts_with(&next) {
                diffs[pointer - 1].text.extend_from_slice(&next);
                diffs[pointer].text = concat(&edit[next.len()..], &next);
                diffs.remove(pointer + 1);
                changed = true;
            }
        }
        pointer += 1;
    }
    changed
}

/// Slides single edits between equalities to the most natural boundary
/// (blank lines, then line breaks, sentence ends, spaces, punctuation).
pub(crate) fn cleanup_semantic_lossless(mut diffs: Vec<Diff>) -> Vec<Diff> {
    let mut pointer: usize = 1;
    while pointer + 1 < diffs.len() {
        if diffs[pointer - 1].op == Op::Equal && diffs[pointer + 1].op == Op::Equal {
            let mut equality1 = diffs[pointer - 1].text.clone();
            let mut edit = diffs[pointer].text.clone();
            let mut equality2 = diffs[pointer + 1].text.clone();

            // Shift the edit as far left as possible.
            let offset = common_suffix(&equality1, &edit);
            if offset > 0 {
                let common = edit[edit.len() - offset..].to_vec();
                equality1.truncate(equality1.len() - offset);
                edit = concat(&common, &edit[..edit.len() - offset]);
                equality2 = concat(&common, &equality2);
            }

            // Step right one unit at a time, keeping the best scoring split.
            let mut best = (equality1.clone(), edit.clone(), equality2.clone());
            let mut best_score = score(&equality1, &edit) + score(&edit, &equality2);
            while !edit.is_empty() && edit.first() == equality2.first() {
                equality1.push(edit[0]);
                edit.remove(0);
                edit.push(equality2.remove(0));
                let current = score(&equality1, &edit) + score(&edit, &equality2);
                // `>=` prefers trailing over leading whitespace on edits.
                if current >= best_score {
                    best_score = current;
                    best = (equality1.clone(), edit.clone(), equality2.clone());
                }
            }

            if diffs[pointer - 1].text != best.0 {
                let (best1, best_edit, best2) = best;
                if best1.is_empty() {
                    diffs.remove(pointer - 1);
                    pointer -= 1;
                } else {
                    diffs[pointer - 1].text = best1;
                }
                diffs[pointer].text = best_edit;
                if best2.is_empty() {
                    diffs.remove(pointer + 1);
                    // At the very start the original would step before the
                    // first element and throw; this revisits it instead.
                    pointer = pointer.saturating_sub(1);
                } else {
                    diffs[pointer + 1].text = best2;
                }
            }
        }
        pointer += 1;
    }
    diffs
}

const LF: u16 = 0x0A;
const CR: u16 = 0x0D;

/// How natural a split between `one` and `two` is, from 6 (best) to 0.
fn score(one: &[u16], two: &[u16]) -> u8 {
    let (Some(&char1), Some(&char2)) = (one.last(), two.first()) else {
        // Edges are the best.
        return 6;
    };
    let non_alphanumeric1 = !is_ascii_alphanumeric(char1);
    let non_alphanumeric2 = !is_ascii_alphanumeric(char2);
    let whitespace1 = non_alphanumeric1 && is_whitespace(char1);
    let whitespace2 = non_alphanumeric2 && is_whitespace(char2);
    let line_break1 = whitespace1 && (char1 == CR || char1 == LF);
    let line_break2 = whitespace2 && (char2 == CR || char2 == LF);
    let blank_line1 = line_break1 && (one.ends_with(&[LF, LF]) || one.ends_with(&[LF, CR, LF]));
    let blank_line2 = line_break2 && starts_with_blank_line(two);
    if blank_line1 || blank_line2 {
        5
    } else if line_break1 || line_break2 {
        4
    } else if non_alphanumeric1 && !whitespace1 && whitespace2 {
        3
    } else if whitespace1 || whitespace2 {
        2
    } else {
        u8::from(non_alphanumeric1 || non_alphanumeric2)
    }
}

/// `/^\r?\n\r?\n/`
fn starts_with_blank_line(text: &[u16]) -> bool {
    let rest = text.strip_prefix(&[CR]).unwrap_or(text);
    let Some(rest) = rest.strip_prefix(&[LF]) else {
        return false;
    };
    let rest = rest.strip_prefix(&[CR]).unwrap_or(rest);
    rest.starts_with(&[LF])
}

fn is_ascii_alphanumeric(unit: u16) -> bool {
    u8::try_from(unit).is_ok_and(|b| b.is_ascii_alphanumeric())
}

fn is_whitespace(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(crate::jsnum::is_js_whitespace)
}

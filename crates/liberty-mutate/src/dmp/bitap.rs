//! Fuzzy location of a pattern near an expected position: `match` and the
//! Bitap algorithm, with JavaScript's 32-bit integer arithmetic.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use std::collections::HashMap;

use crate::dmp::text::{index_of, last_index_of, len_i64, to_i64, to_usize};
use crate::jsnum;

/// At what point no match is declared (0.0 = perfection, 1.0 = very loose).
const THRESHOLD: f64 = 0.5;
/// How far from the expected location a match may be (a match this many
/// units away adds 1.0 to the score).
const DISTANCE: f64 = 1000.0;
/// The longest pattern Bitap handles.
pub(crate) const MAX_BITS: usize = 32;

/// The best match of `pattern` in `text` near `search_location`.
pub(crate) fn find(text: &[u16], pattern: &[u16], search_location: i64) -> Option<usize> {
    let loc = search_location.clamp(0, len_i64(text));
    if text == pattern {
        return Some(0);
    }
    if text.is_empty() {
        return None;
    }
    let at = to_usize(loc);
    if text.get(at..at + pattern.len()) == Some(pattern) {
        // A perfect match at the perfect spot (including the empty pattern).
        return Some(at);
    }
    bitap(text, pattern, loc)
}

/// Bit `j` of row `d` (`j` a 1-based text position): the matches of the
/// pattern's prefixes ending at unit `j - 1` with at most `d` errors, from
/// the row being built (`rd`, `j + 1` already set) and the row of `d - 1`
/// errors (`last_rd`). Int32 arithmetic, as in JavaScript.
fn row_bits(
    text: &[u16],
    alphabet: &HashMap<u16, i32>,
    (j, d): (i64, i64),
    rd: &[i32],
    last_rd: &[i32],
) -> i32 {
    let char_match = text
        .get(to_usize(j - 1))
        .filter(|_| j >= 1)
        .and_then(|unit| alphabet.get(unit))
        .copied()
        .unwrap_or(0);
    let shifted = (read(rd, j + 1).wrapping_shl(1) | 1) & char_match;
    if d == 0 {
        shifted
    } else {
        let previous = read(last_rd, j + 1) | read(last_rd, j);
        shifted | (previous.wrapping_shl(1) | 1) | read(last_rd, j + 1)
    }
}

/// Slot `i` of a row; 0 outside it, as JavaScript reads `undefined | 0`.
fn read(v: &[i32], i: i64) -> i32 {
    v.get(to_usize(i)).copied().filter(|_| i >= 0).unwrap_or(0)
}

/// [`THRESHOLD`], lowered to the score of an exact match of `pattern` near
/// `loc` when there is one (a speedup: no worse match can win).
fn exact_threshold(text: &[u16], pattern: &[u16], loc: i64) -> f64 {
    let exact_score = |at: usize| score(0, to_i64(at), loc, pattern.len());
    let mut threshold = THRESHOLD;
    if let Some(exact) = index_of(text, pattern, loc) {
        threshold = threshold.min(exact_score(exact));
        if let Some(exact) = last_index_of(text, pattern, loc + to_i64(pattern.len())) {
            threshold = threshold.min(exact_score(exact));
        }
    }
    threshold
}

/// How far from `loc` a match with this many errors may be: the binary
/// search below `bin_max` for the last distance `within` accepts.
fn reach(mut bin_max: i64, within: impl Fn(i64) -> bool) -> i64 {
    let mut bin_min = 0;
    let mut bin_mid = bin_max;
    while bin_min < bin_mid {
        if within(bin_mid) {
            bin_min = bin_mid;
        } else {
            bin_max = bin_mid;
        }
        bin_mid = (bin_max - bin_min) / 2 + bin_min;
    }
    bin_mid
}

fn score(errors: i64, x: i64, loc: i64, pattern_len: usize) -> f64 {
    let accuracy = jsnum::from_i64(errors) / jsnum::from_usize(pattern_len);
    let proximity = jsnum::from_i64((loc - x).abs());
    accuracy + proximity / DISTANCE
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a shift amount: JS `<<` and `wrapping_shl` both use it mod 32, which truncation keeps"
)]
fn alphabet(pattern: &[u16]) -> HashMap<u16, i32> {
    let mut s = HashMap::new();
    let len = pattern.len();
    for (i, unit) in pattern.iter().enumerate() {
        let bit = 1_i32.wrapping_shl((len - i - 1) as u32);
        *s.entry(*unit).or_insert(0) |= bit;
    }
    s
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "shift amounts: JS `<<` takes ToUint32 mod 32, exactly what `as u32` then `wrapping_shl` do"
)]
fn bitap(text: &[u16], pattern: &[u16], loc: i64) -> Option<usize> {
    if pattern.len() > MAX_BITS || pattern.is_empty() {
        return None;
    }
    let s = alphabet(pattern);
    let pattern_len = to_i64(pattern.len());
    let text_len = len_i64(text);
    let score_at = |e: i64, x: i64| score(e, x, loc, pattern.len());

    let mut threshold = exact_threshold(text, pattern, loc);

    let match_mask = 1_i32.wrapping_shl((pattern_len - 1) as u32);
    let mut best_loc: i64 = -1;
    let mut bin_max = pattern_len + text_len;
    let mut last_rd: Vec<i32> = Vec::new();
    for d in 0..pattern_len {
        let bin_mid = reach(bin_max, |x| score_at(d, loc + x) <= threshold);
        bin_max = bin_mid;
        let mut start = (loc - bin_mid + 1).max(1);
        let finish = (loc + bin_mid).min(text_len) + pattern_len;

        let mut rd = vec![0_i32; to_usize(finish + 2)];
        let d_bits = d as u32;
        if let Some(slot) = rd.get_mut(to_usize(finish + 1)) {
            // `(1 << d) - 1` wraps to int32 like JS bitwise operators.
            *slot = 1_i32.wrapping_shl(d_bits).wrapping_sub(1);
        }
        let mut j = finish;
        while j >= start {
            let value = row_bits(text, &s, (j, d), &rd, &last_rd);
            if let Some(slot) = rd.get_mut(to_usize(j)) {
                *slot = value;
            }
            if value & match_mask != 0 {
                let candidate = score_at(d, j - 1);
                if candidate <= threshold {
                    threshold = candidate;
                    best_loc = j - 1;
                    if best_loc > loc {
                        // Don't stray further from `loc` than this match.
                        start = (2 * loc - best_loc).max(1);
                    } else {
                        // Already past `loc`: it only gets worse.
                        break;
                    }
                }
            }
            j -= 1;
        }
        if score_at(d + 1, loc) > threshold {
            // No hope for a better match with more errors.
            break;
        }
        last_rd = rd;
    }
    usize::try_from(best_loc).ok()
}

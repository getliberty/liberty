//! The half-match speedup: when both texts share a run at least half as
//! long as the longer text, split the problem around it.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::diff::affix::{common_prefix, common_suffix};
use crate::dmp::text::index_of;

pub(crate) struct HalfMatch {
    pub(crate) text1_a: Vec<u16>,
    pub(crate) text1_b: Vec<u16>,
    pub(crate) text2_a: Vec<u16>,
    pub(crate) text2_b: Vec<u16>,
    pub(crate) common: Vec<u16>,
}

/// `[long prefix, long suffix, short prefix, short suffix, common]`
type Split = [Vec<u16>; 5];

pub(crate) fn half_match(text1: &[u16], text2: &[u16]) -> Option<HalfMatch> {
    let first_longer = text1.len() > text2.len();
    let (long, short) = if first_longer {
        (text1, text2)
    } else {
        (text2, text1)
    };
    if long.len() < 4 || short.len() * 2 < long.len() {
        return None;
    }
    // Seeds at the second and the third quarter.
    let first = half_match_at(long, short, long.len().div_ceil(4));
    let second = half_match_at(long, short, long.len().div_ceil(2));
    let [long_a, long_b, short_a, short_b, common] = match (first, second) {
        (Some(a), Some(b)) => {
            if a[4].len() > b[4].len() {
                a
            } else {
                b
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    Some(if first_longer {
        HalfMatch {
            text1_a: long_a,
            text1_b: long_b,
            text2_a: short_a,
            text2_b: short_b,
            common,
        }
    } else {
        HalfMatch {
            text1_a: short_a,
            text1_b: short_b,
            text2_a: long_a,
            text2_b: long_b,
            common,
        }
    })
}

/// Grows the quarter-length seed of `long` at `i` into the longest run it
/// shares with `short`.
fn half_match_at(long: &[u16], short: &[u16], i: usize) -> Option<Split> {
    let seed_end = (i + long.len() / 4).min(long.len());
    let seed = &long[i.min(long.len())..seed_end];
    let mut best: Option<Split> = None;
    let mut best_len = 0;
    let mut from = 0;
    while let Some(j) = index_of(short, seed, from) {
        let prefix = common_prefix(&long[i..], &short[j..]);
        let suffix = common_suffix(&long[..i], &short[..j]);
        if best_len < suffix + prefix {
            best_len = suffix + prefix;
            best = Some([
                long[..i - suffix].to_vec(),
                long[i + prefix..].to_vec(),
                short[..j - suffix].to_vec(),
                short[j + prefix..].to_vec(),
                short[j - suffix..j + prefix].to_vec(),
            ]);
        }
        from = crate::dmp::text::to_i64(j + 1);
    }
    best.filter(|split| split[4].len() * 2 >= long.len())
}

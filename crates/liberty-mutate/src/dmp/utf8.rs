//! Sanity's diff-match-patch fork counts patch offsets in UTF-8 bytes;
//! applying them to a JS string needs UTF-16 positions. These are the
//! conversions of `@sanity/diff-match-patch`'s `utf8Indices`.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::patch::DmpPatch;
use crate::dmp::text::to_i64;

/// The UTF-8 length of a code point (lone surrogates count 3).
fn utf8_len(code_point: u32) -> i64 {
    match code_point {
        0..=0x7F => 1,
        0x80..=0x7FF => 2,
        0x800..=0xFFFF => 3,
        _ => 4,
    }
}

/// `codePointAt`: the code point at `i`, combining a surrogate pair.
fn code_point_at(text: &[u16], i: usize) -> Option<u32> {
    let unit = *text.get(i)?;
    if (0xD800..=0xDBFF).contains(&unit)
        && let Some(&low) = text.get(i + 1)
        && (0xDC00..=0xDFFF).contains(&low)
    {
        let high = u32::from(unit) - 0xD800;
        return Some(0x10000 + (high << 10) + (u32::from(low) - 0xDC00));
    }
    Some(u32::from(unit))
}

/// The number of UTF-8 bytes of a UTF-16 string.
pub(crate) fn count_utf8_bytes(text: &[u16]) -> i64 {
    let mut bytes = 0;
    let mut i = 0;
    while let Some(code_point) = code_point_at(text, i) {
        i += if code_point > 0xFFFF { 2 } else { 1 };
        bytes += utf8_len(code_point);
    }
    bytes
}

/// Converts the UTF-8 start offsets of `patches` into UTF-16 positions in
/// `base`. Offsets that fall inside a character, or past the end, resolve
/// to the next boundary (the `allowExceedingIndices` mode `@sanity/mutator`
/// uses).
pub(crate) fn adjust_indices_to_ucs2(patches: &mut [DmpPatch], base: &[u16]) {
    let mut byte_offset: i64 = 0;
    let mut idx: usize = 0;
    let mut advance_to = |target: i64| -> i64 {
        while byte_offset < target {
            let Some(code_point) = code_point_at(base, idx) else {
                break;
            };
            byte_offset += utf8_len(code_point);
            idx += if code_point > 0xFFFF { 2 } else { 1 };
        }
        to_i64(idx)
    };
    for patch in patches {
        patch.start1 = advance_to(patch.start1);
        patch.start2 = advance_to(patch.start2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmp::text::units;

    #[test]
    fn counts_bytes_like_javascript() {
        assert_eq!(count_utf8_bytes(&units("a\u{e9}\u{4e2d}\u{1F600}")), 10);
        assert_eq!(count_utf8_bytes(&[0xD800, 0x61]), 4);
    }
}

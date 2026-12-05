//! JavaScript string operations on UTF-16 code units.
//!
//! diff-match-patch runs on JS strings, so every position, length and
//! comparison here is in UTF-16 code units, exactly as in the original.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

/// The range `String.prototype.substring(start, end)` covers: both ends
/// clamped to the text, swapped when reversed.
pub(crate) fn span(text: &[u16], start: i64, end: i64) -> std::ops::Range<usize> {
    let len = len_i64(text);
    let a = start.clamp(0, len);
    let b = end.clamp(0, len);
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    to_usize(from)..to_usize(to)
}

/// `indexOf(pattern, from)`.
pub(crate) fn index_of(text: &[u16], pattern: &[u16], from: i64) -> Option<usize> {
    let start = to_usize(from.clamp(0, len_i64(text)));
    if pattern.is_empty() {
        return Some(start);
    }
    if pattern.len() > text.len() {
        return None;
    }
    (start..=text.len() - pattern.len()).find(|&i| text[i..].starts_with(pattern))
}

/// `lastIndexOf(pattern, from)`.
pub(crate) fn last_index_of(text: &[u16], pattern: &[u16], from: i64) -> Option<usize> {
    if pattern.len() > text.len() {
        return None;
    }
    let start = to_usize(from.clamp(0, len_i64(text))).min(text.len() - pattern.len());
    (0..=start).rev().find(|&i| text[i..].starts_with(pattern))
}

/// A length as `i64`.
pub(crate) fn len_i64(text: &[u16]) -> i64 {
    to_i64(text.len())
}

/// A non-negative position as `usize` (negative values become 0, as an
/// out-of-range JS index reads nothing).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0 or more; positions come from slice lengths, so they fit a usize"
)]
pub(crate) fn to_usize(n: i64) -> usize {
    n.max(0) as usize
}

/// A position as `i64`.
#[expect(
    clippy::cast_possible_wrap,
    reason = "positions are slice lengths or indices, at most `isize::MAX`"
)]
pub(crate) fn to_i64(n: usize) -> i64 {
    n as i64
}

/// UTF-16 code units of `s`.
pub(crate) fn units(s: &str) -> Vec<u16> {
    if s.is_ascii() {
        // One unit per byte; a plain widening loop the compiler vectorizes.
        return s.bytes().map(u16::from).collect();
    }
    s.encode_utf16().collect()
}

/// A Rust string of UTF-16 code units; unpaired surrogates become U+FFFD.
pub(crate) fn to_string(units: &[u16]) -> String {
    if units.iter().all(|&u| u < 0x80) {
        // ASCII: every unit is one byte.
        let bytes: Vec<u8> = units.iter().map(|&u| u.min(0x7F) as u8).collect();
        if let Ok(text) = String::from_utf8(bytes) {
            return text;
        }
    }
    String::from_utf16_lossy(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_clamps_and_swaps() {
        let text = units("abcdef");
        assert_eq!(span(&text, 4, 2), 2..4);
        assert_eq!(span(&text, -3, 2), 0..2);
        assert_eq!(span(&text, 4, 99), 4..6);
        assert_eq!(to_string(&units("a\u{e9}\u{1F600}")), "a\u{e9}\u{1F600}");
        assert_eq!(to_string(&[0x61, 0xD800]), "a\u{FFFD}");
    }

    #[test]
    fn searches_like_javascript() {
        let text = units("abcabc");
        assert_eq!(index_of(&text, &units("bc"), 2), Some(4));
        assert_eq!(index_of(&text, &units(""), 99), Some(6));
        assert_eq!(last_index_of(&text, &units("bc"), 3), Some(1));
        assert_eq!(last_index_of(&text, &units("bc"), 99), Some(4));
        assert_eq!(index_of(&text, &units("x"), 0), None);
    }
}

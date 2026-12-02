//! JavaScript string order: UTF-16 code units, the order of `<` and the
//! default `sort()` in JavaScript, so of mendoza-js's key order, groq-js's
//! string order and `@sanity/mutator`'s comparisons. The one home of it in
//! Rust; its SQL form is `liberty_sql.utf16_order_bytes` (store migration
//! 0040), property-tested equal to [`compare_utf16`].

use std::cmp::Ordering;

/// Whether byte order is UTF-16 order for `key` against any other string:
/// it has no character at or above U+E000 (lead byte `0xEE` or higher), the
/// only ones whose UTF-16 order differs from their code-point order. Where
/// two strings first differ, `key`'s byte is then below `0xEE`, and the
/// remap of [`compare_utf16`] moves only bytes above it. O(length).
pub fn bytes_sort_like_utf16(key: &str) -> bool {
    // `is_ascii` is word-at-a-time: the common case, checked first.
    key.is_ascii() || key.bytes().all(|byte| byte < 0xEE)
}

/// UTF-16 code-unit order of `a` and `b`.
///
/// Code-point order (UTF-8 byte order) differs from it only where a
/// character at or above U+10000 (UTF-8 lead byte `0xF0`..`0xF4`, a
/// surrogate pair in UTF-16, `0xD800`..`0xDFFF`) meets one in
/// U+E000..U+FFFF (lead byte `0xEE`/`0xEF`): UTF-16 puts the astral one
/// first. Valid UTF-8 never holds `0xF5`/`0xF6` and holds `0xEE`/`0xEF`
/// only as lead bytes, so mapping those two to `0xF5`/`0xF6` makes byte
/// order UTF-16 order. The strings share every byte before their first
/// difference, so both differing bytes sit at the same position of a
/// character: two lead bytes (the only case the map changes) or two
/// continuation bytes after one shared lead byte (same UTF-16 length, so
/// byte order already holds). Only the first differing byte is remapped.
///
/// O(length of the common prefix), compared 8 bytes at a time; no
/// allocation.
pub fn compare_utf16(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    // `get(i)` is always `Some`: `first_difference` returns an index below
    // both lengths.
    match first_difference(a, b).and_then(|i| Some((*a.get(i)?, *b.get(i)?))) {
        Some((x, y)) => utf16_rank(x).cmp(&utf16_rank(y)),
        None => a.len().cmp(&b.len()),
    }
}

/// The index of the first byte where `a` and `b` differ, `None` when one is
/// a prefix of the other. Word at a time: the lowest set bit of the XOR of
/// two little-endian words is in the first differing byte.
fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let ((a_words, _), (b_words, _)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let mut offset = 0;
    for (x, y) in a_words.iter().zip(b_words) {
        let difference = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if difference != 0 {
            // At most 63 / 8 = 7: the byte within the word.
            return Some(offset + (difference.trailing_zeros() / 8) as usize);
        }
        offset += 8;
    }
    // Never `None`: `offset` counts only words both slices hold in full.
    let (a, b) = (a.get(offset..)?, b.get(offset..)?);
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .map(|i| offset + i)
}

/// A UTF-8 byte with the lead bytes of U+E000..U+FFFF moved above those of
/// astral characters (see [`compare_utf16`]).
const fn utf16_rank(byte: u8) -> u8 {
    match byte {
        0xEE => 0xF5,
        0xEF => 0xF6,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Equal, Greater, Less};

    use super::{bytes_sort_like_utf16, compare_utf16};

    proptest::proptest! {
        #[test]
        fn compare_utf16_is_the_order_of_utf16_code_units(a in text(), b in text()) {
            proptest::prop_assert_eq!(
                compare_utf16(&a, &b),
                a.encode_utf16().cmp(b.encode_utf16())
            );
        }

        #[test]
        fn a_byte_ordered_key_orders_by_bytes(a in text(), b in text()) {
            if bytes_sort_like_utf16(&a) {
                proptest::prop_assert_eq!(a.as_bytes().cmp(b.as_bytes()), compare_utf16(&a, &b));
            }
        }
    }

    /// Strings dense in the characters where UTF-8 and UTF-16 order differ,
    /// long enough to cross the 8-byte words.
    fn text() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let chars = prop_oneof![
            proptest::char::range('a', 'b'),
            proptest::char::range('\u{7FF}', '\u{800}'),
            proptest::char::range('\u{D7FF}', '\u{E000}'),
            proptest::char::range('\u{FFFE}', '\u{10000}'),
            proptest::char::range('\u{1F600}', '\u{1F601}'),
            Just('\u{10FFFF}'),
            any::<char>(),
        ];
        proptest::collection::vec(chars, 0..24).prop_map(String::from_iter)
    }

    #[test]
    fn compare_utf16_at_word_boundaries() {
        assert_eq!(compare_utf16("", ""), Equal);
        assert_eq!(compare_utf16("", "a"), Less);
        assert_eq!(compare_utf16("abcdefgh", "abcdefgh"), Equal);
        assert_eq!(compare_utf16("abcdefgh", "abcdefghi"), Less);
        assert_eq!(
            compare_utf16("abcdefg\u{FFFD}", "abcdefg\u{1F600}"),
            Greater
        );
        assert_eq!(
            compare_utf16("abcdefgh\u{FFFD}", "abcdefgh\u{1F600}"),
            Greater
        );
        assert_eq!(
            compare_utf16("\u{1F600}\u{1F600}a", "\u{1F600}\u{1F600}b"),
            Less
        );
    }
}

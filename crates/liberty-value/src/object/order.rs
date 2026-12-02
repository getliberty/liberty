//! Object keys in UTF-16 code-unit order: the order JavaScript sorts
//! strings in, which mendoza uses to index object fields.

use crate::string::{bytes_sort_like_utf16, compare_utf16};
use crate::{Str, Value};

/// Objects up to this many keys are ordered without allocating.
const INLINE: usize = 32;

/// Entry positions of an object, keys in UTF-16 code-unit order
/// ([`crate::Object::keys_utf16_order`]).
///
/// O(n log n) comparisons. Up to 32 keys, none containing a character at
/// or above U+E000 (every Sanity field name), it sorts inline by an 8-byte
/// big-endian key prefix and compares whole keys only on a tie: no
/// allocation. Otherwise it sorts a `Vec` of positions.
#[derive(Clone, Debug)]
pub struct KeysUtf16Order(Order);

#[derive(Clone, Debug)]
enum Order {
    Inline {
        positions: [u8; INLINE],
        len: usize,
        next: usize,
    },
    Heap(std::vec::IntoIter<usize>),
}

impl KeysUtf16Order {
    pub(super) fn of(entries: &[(Str, Value)]) -> Self {
        let key = |i: usize| entries.get(i).map_or("", |(k, _)| k.as_str());
        if entries.len() <= INLINE {
            // Prefix above, position below: one integer sort, no closure.
            // One pass over the keys, which also checks byte order holds.
            let mut ranked = [0_u128; INLINE];
            let mut byte_order = true;
            for (slot, (i, (k, _))) in ranked.iter_mut().zip((0_u8..).zip(entries)) {
                let k = k.as_str();
                byte_order &= bytes_sort_like_utf16(k);
                *slot = (u128::from(prefix(k)) << 8) | u128::from(i);
            }
            if byte_order {
                return Self::ranked(&mut ranked[..entries.len()], key);
            }
        }
        let mut positions: Vec<usize> = (0..entries.len()).collect();
        positions.sort_unstable_by(|a, b| compare_utf16(key(*a), key(*b)));
        Self(Order::Heap(positions.into_iter()))
    }

    /// The order of up to [`INLINE`] ranked prefixes (prefix above, position
    /// in the low byte) of keys that sort in byte order.
    fn ranked<'k>(used: &mut [u128], key: impl Fn(usize) -> &'k str) -> Self {
        used.sort_unstable();
        // Keys sharing a prefix came out by position: order each such
        // run by whole key (rare: keys alike in their first 8 bytes).
        let tied = used.windows(2).any(|pair| pair[0] >> 8 == pair[1] >> 8);
        let mut start = 0;
        while tied && start < used.len() {
            let run = used[start..]
                .iter()
                .take_while(|r| *r >> 8 == used[start] >> 8)
                .count();
            if run > 1 {
                used[start..start + run]
                    .sort_unstable_by(|a, b| key(low(*a).into()).cmp(key(low(*b).into())));
            }
            start += run;
        }
        let mut positions = [0_u8; INLINE];
        for (slot, ranked) in positions.iter_mut().zip(used.iter()) {
            *slot = low(*ranked);
        }
        Self(Order::Inline {
            positions,
            len: used.len(),
            next: 0,
        })
    }
}

impl KeysUtf16Order {
    /// The entry position of the key `rank` places after the next one
    /// (`rank` 0: what [`Iterator::next`] returns next), without
    /// consuming anything: random access into the order. O(1).
    pub fn get(&self, rank: usize) -> Option<usize> {
        match &self.0 {
            Order::Inline {
                positions,
                len,
                next,
            } => {
                let at = next.checked_add(rank).filter(|at| at < len)?;
                positions.get(at).copied().map(usize::from)
            }
            Order::Heap(positions) => positions.as_slice().get(rank).copied(),
        }
    }
}

impl Iterator for KeysUtf16Order {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        match &mut self.0 {
            Order::Inline {
                positions,
                len,
                next,
            } => {
                if *next >= *len {
                    return None;
                }
                let position = positions.get(*next).copied();
                *next += 1;
                position.map(usize::from)
            }
            Order::Heap(positions) => positions.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = match &self.0 {
            Order::Inline { len, next, .. } => len - next,
            Order::Heap(positions) => positions.len(),
        };
        (left, Some(left))
    }
}

impl ExactSizeIterator for KeysUtf16Order {}

/// The first 8 bytes of `key`, big-endian, zero-padded: comparing these
/// compares the keys' prefixes in byte order.
fn prefix(key: &str) -> u64 {
    let bytes = key.as_bytes();
    if let Some(&head) = bytes.first_chunk::<8>() {
        return u64::from_be_bytes(head);
    }
    let mut padded = [0_u8; 8];
    for (slot, byte) in padded.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    u64::from_be_bytes(padded)
}

/// The entry position in the low byte of a ranked prefix.
fn low(ranked: u128) -> u8 {
    ranked.to_le_bytes()[0]
}

#[cfg(test)]
mod tests {
    use crate::{Object, Str, Value, compare_utf16};

    fn order(keys: &[&str]) -> Vec<String> {
        let object: Object = keys.iter().map(|k| (Str::from(*k), Value::Null)).collect();
        let positions = object.keys_utf16_order();
        positions
            .filter_map(|i| object.get_index(i).map(|(k, _)| k.to_string()))
            .collect()
    }

    #[test]
    fn get_gives_random_access_into_the_rest() {
        for n in [5, 40] {
            let keys: Vec<String> = (0..n).rev().map(|i| format!("key {i:02}")).collect();
            let object: Object = keys.iter().map(|k| (Str::from(k), Value::Null)).collect();
            let mut order = object.keys_utf16_order();
            let all: Vec<usize> = order.clone().collect();
            assert_eq!(order.get(n - 1), all.last().copied());
            assert_eq!(order.get(n), None);
            order.next();
            assert_eq!(order.get(0), all.get(1).copied());
            assert_eq!(order.get(n - 1), None);
        }
    }

    #[test]
    fn ties_in_the_first_8_bytes_sort_by_whole_key() {
        assert_eq!(
            order(&["prefix_b", "prefix_ab", "prefix_a", "prefix_", "prefix_a\0"]),
            ["prefix_", "prefix_a", "prefix_a\0", "prefix_ab", "prefix_b"]
        );
    }

    #[test]
    fn sorts_small_objects_by_key() {
        assert_eq!(
            order(&["title", "_type", "_id", "body", "titles", "a"]),
            ["_id", "_type", "a", "body", "title", "titles"]
        );
    }

    #[test]
    fn sorts_supplementary_characters_before_the_private_use_area() {
        // U+1F680 is a surrogate pair in UTF-16 (0xD83D…), so it sorts
        // before U+E000, though its code point is larger.
        assert_eq!(order(&["\u{E000}", "\u{1F680}"]), ["\u{1F680}", "\u{E000}"]);
        assert!(compare_utf16("\u{1F680}", "\u{FFFF}").is_lt());
    }

    #[test]
    fn sorts_large_objects_the_same_way() {
        let keys: Vec<String> = (0..50).rev().map(|i| format!("k{i:02}")).collect();
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let mut expected = keys.clone();
        expected.sort();
        assert_eq!(order(&refs), expected);
    }

    #[test]
    fn breaks_prefix_ties_on_the_whole_key() {
        assert_eq!(
            order(&["abcdefghZ", "abcdefgh", "abcdefghA"]),
            ["abcdefgh", "abcdefghA", "abcdefghZ"]
        );
    }
}

//! The `in` operator: array membership, path matching and ranges.

use std::cmp::Ordering;
use std::hash::BuildHasherDefault;
use std::sync::Arc;

use foldhash::fast::RandomState;

use super::equality::{ByHash, EqKey, Equality, legacy_equal};
use super::{equal, partial_compare};
use crate::value::Value;

/// Whether a range includes its end value: `a..b` does, `a...b` does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeEnd {
    /// `a..b`.
    Inclusive,
    /// `a...b`.
    Exclusive,
}

/// `left in right` where `right` is not a range literal.
///
/// - array: whether any element is [`equal`] to `left`;
/// - path: whether `left`, a string or a path, is a path the pattern
///   matches (null when `left` is neither). A path on the left matches by
///   its text: the GROQ suite expects `path("a.b") in path("a.*")` to be
///   `true` and `path("b.a.b") in path("a.*")` to be `false`. GROQ spec
///   §9.6 has no path case at all and groq-js (`operators.ts:77-84`) gives
///   null for a non-string left side, as the suite requires;
/// - anything else: null.
pub(crate) fn contains(left: &Value, right: &Value) -> Value {
    match right {
        Value::Array(items) => Value::Bool(items.iter().any(|item| equal(left, item))),
        Value::Path(pattern) => match left {
            Value::String(path) => Value::Bool(pattern.matches(path)),
            Value::Path(path) => Value::Bool(pattern.matches(path.as_str())),
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::Array(_)
            | Value::Object(_)
            | Value::DateTime(_) => Value::Null,
        },
        _ => Value::Null,
    }
}

/// Legacy GROQ (`0.1`) `left in right`: array membership uses [`legacy_equal`], so null is in no
/// array; paths are as in [`contains`].
pub(crate) fn legacy_contains(left: &Value, right: &Value) -> Value {
    match right {
        Value::Array(items) => Value::Bool(items.iter().any(|item| legacy_equal(left, item))),
        _ => contains(left, right),
    }
}

/// An array's elements hashed by their equality keys, so `left in items`
/// is one hash and one key comparison instead of a scan: `O(M)` expected
/// to build over `M` elements (hashing [`Self::cost`] bytes), at most
/// `O(min(|left|, longest element))` per probe, `M` map entries of memory
/// ([`Self::ENTRY_BYTES`] each). Keys are hashed the one way equality keys
/// are ([`EqKey::hashed`]).
#[derive(Debug)]
pub(crate) struct MemberSet {
    items: Arc<[Value]>,
    equality: Equality,
    hasher: RandomState,
    /// The position of the first element with each key, by the key's hash.
    first: ByHash<u32>,
    /// The longest key text of an element: a longer `left` is in no set.
    longest: usize,
}

impl MemberSet {
    /// Bytes one element's entry holds at most: its `(hash, position)`
    /// slot in a Swiss table at most 7/8 full and doubling as it grows
    /// (counted twice) and its control byte.
    pub(crate) const ENTRY_BYTES: u64 = (2 * (size_of::<(u64, u32)>() + 1)) as u64;

    /// The bytes building the set of `items` hashes. `O(M)`, no hashing.
    pub(crate) fn cost(items: &[Value], equality: Equality) -> u64 {
        let bytes = items.iter().filter_map(|item| equality.key(item));
        bytes.map(|key| key.hash_bytes() as u64).sum()
    }

    /// The set of `items` under `equality`; `None` when two different keys
    /// share a hash (a probe could then miss an element: the caller scans
    /// instead) or past `u32` positions.
    pub(crate) fn build(items: Arc<[Value]>, equality: Equality) -> Option<Self> {
        let hasher = RandomState::default();
        let mut first =
            ByHash::with_capacity_and_hasher(items.len(), BuildHasherDefault::default());
        let mut longest = 0;
        for (position, item) in items.iter().enumerate() {
            let Some(key) = equality.key(item) else {
                continue;
            };
            let position = u32::try_from(position).ok()?;
            let (hash, _) = key.hashed(&hasher);
            let seen = *first.entry(hash).or_insert(position);
            if equality.key(&items[seen as usize]) != Some(key) {
                return None;
            }
            if let EqKey::String(text) = key {
                longest = longest.max(text.len());
            }
        }
        Some(Self {
            items,
            equality,
            hasher,
            first,
            longest,
        })
    }

    /// The address of the array this is the set of. The set holds the
    /// array, so no other array has this address while the set lives.
    pub(crate) fn address(&self) -> usize {
        Arc::as_ptr(&self.items).addr()
    }

    pub(crate) fn equality(&self) -> Equality {
        self.equality
    }

    /// The longest key text of an element (bytes).
    pub(crate) fn longest(&self) -> usize {
        self.longest
    }

    /// Whether an element is equal to `left`: what a scan with
    /// [`Equality::equal`] answers. A text longer than every element's is
    /// answered without hashing it, so a probe hashes at most
    /// `min(|left|, longest element)` bytes.
    pub(crate) fn contains(&self, left: &Value) -> bool {
        self.equality
            .key(left)
            .is_some_and(|key| self.contains_key(key))
    }

    /// Probe an already borrowed key, e.g. a document's `_ref` string.
    pub(crate) fn contains_key(&self, key: EqKey<'_>) -> bool {
        if let EqKey::String(text) = key
            && text.len() > self.longest
        {
            return false;
        }
        let (hash, _) = key.hashed(&self.hasher);
        self.first
            .get(&hash)
            .is_some_and(|&at| self.equality.key(&self.items[at as usize]) == Some(key))
    }
}

/// `value in start..end` (or `start...end`), spec §In operator.
///
/// Null when `value` cannot be compared with both endpoints; otherwise
/// whether `start <= value` and `value` is below (or, inclusive, at) `end`.
pub fn in_range(value: &Value, start: &Value, end: &Value, range_end: RangeEnd) -> Value {
    let (Some(from_start), Some(to_end)) =
        (partial_compare(value, start), partial_compare(value, end))
    else {
        return Value::Null;
    };
    let below_end = match range_end {
        RangeEnd::Inclusive => to_end != Ordering::Greater,
        RangeEnd::Exclusive => to_end == Ordering::Less,
    };
    Value::Bool(from_start != Ordering::Less && below_end)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::{Equality, MemberSet, RangeEnd, contains, in_range, legacy_contains};
    use crate::value::{DateTime, Value};

    fn v(json: serde_json::Value) -> Value {
        Value::from(json)
    }

    #[test]
    fn arrays_test_membership_by_equality() {
        assert_eq!(contains(&v(json!(1)), &v(json!([1, 2]))), v(json!(true)));
        assert_eq!(contains(&v(json!(3)), &v(json!([1, 2]))), v(json!(false)));
        assert_eq!(contains(&v(json!("1")), &v(json!([1, 2]))), v(json!(false)));
        assert_eq!(
            contains(&v(json!(null)), &v(json!([1, null]))),
            v(json!(true))
        );
        assert_eq!(contains(&v(json!(null)), &v(json!([]))), v(json!(false)));
        assert_eq!(contains(&v(json!([1])), &v(json!([[1]]))), v(json!(false)));
        assert_eq!(contains(&v(json!({})), &v(json!([{}]))), v(json!(false)));
    }

    #[test]
    fn datetimes_are_members_by_instant() {
        let a = DateTime::parse("2020-01-01T12:00:00Z").map_or(Value::Null, Value::from);
        let b = DateTime::parse("2020-01-01T13:00:00+01:00").map_or(Value::Null, Value::from);
        assert_eq!(contains(&a, &Value::from(vec![b])), v(json!(true)));
    }

    #[test]
    fn paths_match_string_paths() {
        assert_eq!(
            contains(&v(json!("a.b")), &Value::path("a.*")),
            v(json!(true))
        );
        assert_eq!(
            contains(&v(json!("a.b.c")), &Value::path("a.*")),
            v(json!(false))
        );
        assert_eq!(
            contains(&v(json!("drafts.x")), &Value::path("drafts.**")),
            v(json!(true))
        );
        assert_eq!(contains(&v(json!(1)), &Value::path("a.*")), Value::Null);
    }

    #[test]
    fn paths_match_paths_by_their_text() {
        assert_eq!(
            contains(&Value::path("a.b"), &Value::path("a.*")),
            v(json!(true))
        );
        assert_eq!(
            contains(&Value::path("a"), &Value::path("a.*")),
            v(json!(false))
        );
        assert_eq!(
            contains(&Value::path("b.a.b"), &Value::path("a.*")),
            v(json!(false))
        );
        assert_eq!(
            contains(&Value::path("a.b.c.c"), &Value::path("a.**")),
            v(json!(true))
        );
    }

    #[test]
    fn other_right_hand_sides_are_null() {
        for right in [
            json!(null),
            json!(1),
            json!("abc"),
            json!({"a": 1}),
            json!(true),
        ] {
            assert_eq!(
                contains(&v(json!("a")), &v(right.clone())),
                Value::Null,
                "{right}"
            );
        }
    }

    #[test]
    fn inclusive_ranges_include_both_ends() {
        let (one, three) = (v(json!(1)), v(json!(3)));
        assert_eq!(
            in_range(&v(json!(1)), &one, &three, RangeEnd::Inclusive),
            v(json!(true))
        );
        assert_eq!(
            in_range(&v(json!(2.5)), &one, &three, RangeEnd::Inclusive),
            v(json!(true))
        );
        assert_eq!(
            in_range(&v(json!(3)), &one, &three, RangeEnd::Inclusive),
            v(json!(true))
        );
        assert_eq!(
            in_range(&v(json!(0)), &one, &three, RangeEnd::Inclusive),
            v(json!(false))
        );
        assert_eq!(
            in_range(&v(json!(4)), &one, &three, RangeEnd::Inclusive),
            v(json!(false))
        );
    }

    #[test]
    fn exclusive_ranges_exclude_the_end() {
        let (one, three) = (v(json!(1)), v(json!(3)));
        assert_eq!(
            in_range(&v(json!(1)), &one, &three, RangeEnd::Exclusive),
            v(json!(true))
        );
        assert_eq!(
            in_range(&v(json!(3)), &one, &three, RangeEnd::Exclusive),
            v(json!(false))
        );
    }

    #[test]
    fn reversed_ranges_are_empty() {
        let (two, minus_one) = (v(json!(2)), v(json!(-1)));
        assert_eq!(
            in_range(&v(json!(0)), &two, &minus_one, RangeEnd::Inclusive),
            v(json!(false))
        );
    }

    #[test]
    fn ranges_work_on_strings_and_booleans() {
        let (a, c) = (v(json!("a")), v(json!("c")));
        assert_eq!(
            in_range(&v(json!("b")), &a, &c, RangeEnd::Inclusive),
            v(json!(true))
        );
        assert_eq!(
            in_range(&v(json!("cc")), &a, &c, RangeEnd::Inclusive),
            v(json!(false))
        );
        let (f, t) = (v(json!(false)), v(json!(true)));
        assert_eq!(
            in_range(&v(json!(true)), &f, &t, RangeEnd::Exclusive),
            v(json!(false))
        );
    }

    #[test]
    fn incomparable_ranges_are_null() {
        let (one, three) = (v(json!(1)), v(json!(3)));
        assert_eq!(
            in_range(&v(json!("2")), &one, &three, RangeEnd::Inclusive),
            Value::Null
        );
        assert_eq!(
            in_range(&v(json!(2)), &one, &v(json!("3")), RangeEnd::Inclusive),
            Value::Null
        );
        assert_eq!(
            in_range(&v(json!(null)), &one, &three, RangeEnd::Inclusive),
            Value::Null
        );
        assert_eq!(
            in_range(&v(json!([2])), &one, &three, RangeEnd::Inclusive),
            Value::Null
        );
    }

    /// Values from a small domain, so arrays hold equal values of every
    /// kind: `0` and `-0`, one instant at two offsets, a string and a
    /// path of the same text, and values equal to nothing.
    fn member_value() -> impl Strategy<Value = Value> {
        let datetime = |text: &str| DateTime::parse(text).map_or(Value::Null, Value::from);
        prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            prop::sample::select(vec![0.0, -0.0, 1.0, 1.5, -2.0, 1e300, f64::MIN_POSITIVE])
                .prop_map(Value::from),
            "[ab.]{0,3}".prop_map(|text| Value::from(text.as_str())),
            "[ab.]{1,3}".prop_map(|text| Value::path(&text)),
            Just(datetime("2020-01-01T12:00:00Z")),
            Just(datetime("2020-01-01T13:00:00+01:00")),
            Just(datetime("2020-01-01T12:00:00.001Z")),
            Just(v(json!([1]))),
            Just(v(json!({}))),
        ]
    }

    proptest! {
        #[test]
        fn a_member_set_answers_as_the_scan(
            items in prop::collection::vec(member_value(), 0..24),
            left in member_value(),
        ) {
            for equality in [Equality::Groq, Equality::Legacy] {
                let scan = items.iter().any(|item| equality.equal(&left, item));
                let set = MemberSet::build(items.clone().into(), equality);
                prop_assert_eq!(set.map(|set| set.contains(&left)), Some(scan));
            }
        }
    }

    #[test]
    fn legacy_null_is_in_no_array() {
        assert_eq!(
            legacy_contains(&Value::Null, &v(json!([1, null]))),
            Value::Bool(false)
        );
        assert_eq!(
            legacy_contains(&v(json!(1)), &v(json!([1, null]))),
            Value::Bool(true)
        );
        assert_eq!(
            legacy_contains(&Value::path("a.b"), &Value::path("a.*")),
            Value::Bool(true)
        );
    }
}

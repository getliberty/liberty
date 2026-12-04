//! Equality (`==`, `!=`, `in` on arrays).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, Hasher};
use std::sync::Arc;

use foldhash::fast::RandomState;

use super::partial_compare;
use crate::value::Value;

/// GROQ equality (spec §Equality).
///
/// Only values of the same simple type are ever equal: null, booleans,
/// numbers, strings and datetimes (compared as instants). Arrays, objects and
/// paths are never equal to anything, not even to themselves, and values of
/// different types are simply unequal. The result is never null.
///
/// Strings are equal when their UTF-16 code units are (groq-js compares
/// JavaScript strings). UTF-8 and UTF-16 both encode each code point in
/// exactly one way, so two strings have equal code units exactly when they
/// have equal bytes: a shared `Arc`, then length, then `memcmp`, all
/// without the ordering scan of [`partial_compare`]. O(length) worst case,
/// O(1) for a shared or different-length string.
pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(a), Value::String(b)) => Arc::ptr_eq(a, b) || a == b,
        _ => partial_compare(a, b) == Some(Ordering::Equal),
    }
}

/// Legacy GROQ (`0.1`) `==`: null equals nothing, not even null; a path equals a path or a
/// string with the same text; everything else is [`equal`]. `!=` is its
/// negation.
pub(crate) fn legacy_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::Path(a), Value::Path(b)) => a.as_str() == b.as_str(),
        (Value::Path(path), Value::String(text)) | (Value::String(text), Value::Path(path)) => {
            path.as_str() == &**text
        }
        _ => equal(a, b),
    }
}

/// The hash key of a value GROQ `==` can find equal to another value: two
/// keys are equal exactly when [`equal`](crate::semantics::equal) holds for
/// their values (a test checks this). Arrays, objects and paths equal
/// nothing, not even themselves, so they have no key.
///
/// Used by `array::unique`, `array::intersects` and any other hash-based
/// dedup or membership over GROQ equality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EqKey<'v> {
    Null,
    Bool(bool),
    /// The bits of the number, with `-0` folded into `0` (`0 == -0`).
    /// Numbers are finite, so there is no `NaN` to break reflexivity.
    Number(u64),
    String(&'v str),
    /// Milliseconds since the epoch: datetimes compare as instants.
    DateTime(i64),
}

impl<'v> EqKey<'v> {
    pub(crate) fn of(value: &'v Value) -> Option<Self> {
        match value {
            Value::Null => Some(Self::Null),
            Value::Bool(b) => Some(Self::Bool(*b)),
            Value::Number(n) => Some(Self::Number(if *n == 0.0 { 0 } else { n.to_bits() })),
            Value::String(text) => Some(Self::String(text)),
            Value::DateTime(instant) => Some(Self::DateTime(instant.millis())),
            Value::Array(_) | Value::Object(_) | Value::Path(_) => None,
        }
    }
}

impl EqKey<'_> {
    /// The bytes hashing this key reads: a text's length, else one word.
    /// `O(1)`.
    pub(crate) fn hash_bytes(self) -> usize {
        match self {
            Self::String(text) => text.len(),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::DateTime(_) => 8,
        }
    }

    /// This key's hash under `hasher` (foldhash, seeded at random: keys
    /// are user data, and a fixed seed would let them be written to
    /// collide) and the bytes hashing it read, for the caller to charge.
    /// The one way equality keys are hashed (`eval::join`'s indexes,
    /// `MemberSet`). `O(hash_bytes)`.
    pub(crate) fn hashed(self, hasher: &RandomState) -> (u64, usize) {
        (hasher.hash_one(self), self.hash_bytes())
    }
}

/// A map from a key's seeded hash ([`EqKey::hashed`]): the hash is the
/// map's hash, never hashed again (std's `HashMap`, a Swiss table).
pub(crate) type ByHash<V> = HashMap<u64, V, BuildHasherDefault<Prehashed>>;

/// The [`Hasher`] of [`ByHash`]: passes a `u64` through.
#[derive(Default)]
pub(crate) struct Prehashed(u64);

impl Hasher for Prehashed {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write_u64(&mut self, hash: u64) {
        self.0 = hash;
    }

    /// Only `u64` keys are hashed; anything else is folded in, so the
    /// hasher stays total.
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(byte);
        }
    }
}

/// Which `==` an operator tests with, fixed by lowering (`Operator`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Equality {
    /// GROQ 1.x: [`equal`].
    Groq,
    /// Legacy GROQ `0.1`: [`legacy_equal`].
    Legacy,
}

impl Equality {
    pub(crate) fn equal(self, a: &Value, b: &Value) -> bool {
        match self {
            Self::Groq => equal(a, b),
            Self::Legacy => legacy_equal(a, b),
        }
    }

    /// The hash key of `value` under this equality: two keys are equal
    /// exactly when [`Self::equal`] holds (a property test checks this).
    /// Legacy keys a path by its text, as a string, and gives null no key.
    pub(crate) fn key(self, value: &Value) -> Option<EqKey<'_>> {
        match (self, value) {
            (Self::Legacy, Value::Null) => None,
            (Self::Legacy, Value::Path(path)) => Some(EqKey::String(path.as_str())),
            _ => EqKey::of(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Equality, equal, legacy_equal};
    use crate::value::{DateTime, Object, Value};

    fn datetime(text: &str) -> Value {
        DateTime::parse(text).map_or(Value::Null, Value::from)
    }

    #[test]
    fn simple_values_compare_by_content() {
        assert!(equal(&Value::Null, &Value::Null));
        assert!(equal(&Value::from(true), &Value::from(true)));
        assert!(!equal(&Value::from(true), &Value::from(false)));
        assert!(equal(&Value::from(1.0), &Value::from(1.0)));
        assert!(equal(&Value::from(0.0), &Value::from(-0.0)));
        assert!(!equal(&Value::from(1.0), &Value::from(1.000_000_1)));
        assert!(equal(&Value::from("abc"), &Value::from("abc")));
        assert!(!equal(&Value::from("abc"), &Value::from("ABC")));
    }

    #[test]
    fn datetimes_compare_as_instants() {
        assert!(equal(
            &datetime("2020-01-01T13:00:00+01:00"),
            &datetime("2020-01-01T12:00:00Z")
        ));
        assert!(!equal(
            &datetime("2006-01-02T15:04:08Z"),
            &datetime("2006-01-02T15:04:05Z")
        ));
    }

    #[test]
    fn different_types_are_unequal() {
        assert!(!equal(&Value::from(1.0), &Value::from("1")));
        assert!(!equal(&Value::from(1.0), &Value::from(true)));
        assert!(!equal(&Value::from(1.0), &Value::Null));
        assert!(!equal(&Value::Null, &Value::from(false)));
        assert!(!equal(
            &datetime("2020-01-01T12:00:00Z"),
            &Value::from("2020-01-01T12:00:00Z")
        ));
    }

    #[test]
    fn composites_and_paths_are_never_equal() {
        let array = Value::from(vec![Value::from(1.0)]);
        let object = Value::object(Object::new());
        let path = Value::path("a.b");
        assert!(!equal(&array, &array));
        assert!(!equal(&Value::from(Vec::new()), &Value::from(Vec::new())));
        assert!(!equal(&object, &object));
        assert!(!equal(&path, &path));
    }

    fn samples() -> Vec<Value> {
        vec![
            Value::Null,
            Value::from(true),
            Value::from(false),
            Value::from(0.0),
            Value::from(-0.0),
            Value::from(1.0),
            Value::from(1.5),
            Value::from("1"),
            Value::from(""),
            datetime("2020-01-01T12:00:00Z"),
            datetime("2020-01-01T13:00:00+01:00"),
            datetime("2020-01-01T12:00:00.001Z"),
            Value::array(vec![Value::from(1.0)]),
            Value::object(Object::new()),
            Value::path("a.*"),
        ]
    }

    #[test]
    fn primitive_keys_agree_with_groq_equality() {
        let mut samples = samples();
        samples.extend([Value::from("a.*"), Value::path("a.*"), Value::path("b")]);
        for equality in [Equality::Groq, Equality::Legacy] {
            for a in &samples {
                for b in &samples {
                    let same_key = equality.key(a).is_some_and(|k| equality.key(b) == Some(k));
                    assert_eq!(same_key, equality.equal(a, b), "{equality:?} {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn legacy_null_equals_nothing_and_paths_compare_by_text() {
        assert!(!legacy_equal(&Value::Null, &Value::Null));
        assert!(!legacy_equal(&Value::Null, &Value::from(1.0)));
        assert!(legacy_equal(&Value::path("a.b"), &Value::path("a.b")));
        assert!(!legacy_equal(&Value::path("a.b"), &Value::path("a.c")));
        assert!(legacy_equal(&Value::from("a.b"), &Value::path("a.b")));
        assert!(legacy_equal(&Value::from("x"), &Value::from("x")));
        assert!(!legacy_equal(
            &Value::array(vec![Value::from(1.0)]),
            &Value::array(vec![Value::from(1.0)])
        ));
    }
}

//! Partial comparison (`<`, `<=`, `>`, `>=`, ranges).

use std::cmp::Ordering;

use liberty_value::compare_utf16;

use crate::value::Value;

/// GROQ partial comparison (spec §Partial comparison).
///
/// Numbers, strings, booleans (`false < true`) and datetimes (as instants)
/// compare with values of the same type. Strings compare as groq-js
/// compares JavaScript strings: by UTF-16 code unit
/// ([`compare_utf16`]), so U+1F600 sorts before U+FFFD. Every other pair is
/// incomparable and yields `None`.
pub fn partial_compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.partial_cmp(b),
        (Value::String(a), Value::String(b)) => Some(compare_utf16(a, b)),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        (Value::DateTime(a), Value::DateTime(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

/// [`partial_compare`] with strings by Unicode code point: the string order
/// of legacy GROQ (`0.1`), which has no groq-js referee.
pub(crate) fn code_point_compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        _ => partial_compare(a, b),
    }
}

/// Legacy GROQ (`0.1`) ordering for `<`, `<=`, `>` and `>=`: like
/// [`partial_compare`], except that strings collate: compared ignoring
/// case first, then a lowercase letter sorts before its uppercase form
/// (the suite's `"a" < "A"`, the reverse of code point order). The caller
/// turns an incomparable pair into `false`, never null. `O(len)`, no
/// allocation.
pub(crate) fn legacy_compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::String(a), Value::String(b)) => Some(collate(a, b)),
        _ => code_point_compare(a, b),
    }
}

fn collate(a: &str, b: &str) -> Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
        .then_with(|| {
            a.chars()
                .map(char::is_uppercase)
                .cmp(b.chars().map(char::is_uppercase))
        })
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Equal, Greater, Less};

    use super::{legacy_compare, partial_compare};
    use crate::value::{DateTime, Object, Value};

    fn datetime(text: &str) -> Value {
        DateTime::parse(text).map_or(Value::Null, Value::from)
    }

    #[test]
    fn numbers_compare_numerically() {
        assert_eq!(
            partial_compare(&Value::from(1.0), &Value::from(2.0)),
            Some(Less)
        );
        assert_eq!(
            partial_compare(&Value::from(2.0), &Value::from(1.5)),
            Some(Greater)
        );
        assert_eq!(
            partial_compare(&Value::from(-0.0), &Value::from(0.0)),
            Some(Equal)
        );
    }

    #[test]
    fn strings_compare_by_utf16_code_unit() {
        assert_eq!(
            partial_compare(&Value::from("a"), &Value::from("z")),
            Some(Less)
        );
        assert_eq!(
            partial_compare(&Value::from("Z"), &Value::from("a")),
            Some(Less)
        );
        assert_eq!(
            partial_compare(&Value::from("ab"), &Value::from("a")),
            Some(Greater)
        );
        assert_eq!(
            partial_compare(&Value::from(""), &Value::from("")),
            Some(Equal)
        );
        // groq-js compares JavaScript strings: UTF-16 code units. U+1F600 is
        // the surrogate pair D83D DE00, so it sorts before U+E000..U+FFFF
        // although its code point is larger.
        let s = |text: &str| Value::from(text);
        assert_eq!(
            partial_compare(&s("\u{FFFD}"), &s("\u{1F600}")),
            Some(Greater)
        );
        assert_eq!(
            partial_compare(&s("\u{ff5e}"), &s("\u{1f600}")),
            Some(Greater)
        );
        assert_eq!(
            partial_compare(&s("\u{E000}"), &s("\u{10000}")),
            Some(Greater)
        );
        // Below U+E000 code point order and UTF-16 order agree.
        assert_eq!(partial_compare(&s("\u{D7FF}"), &s("\u{1F600}")), Some(Less));
        assert_eq!(partial_compare(&s("é"), &s("\u{1F600}")), Some(Less));
        // Mixed BMP and astral after an equal prefix; a prefix sorts first.
        assert_eq!(
            partial_compare(&s("ab\u{1F600}x"), &s("ab\u{FFFF}")),
            Some(Less)
        );
        assert_eq!(
            partial_compare(&s("ab\u{1F600}"), &s("ab\u{1F600}x")),
            Some(Less)
        );
        assert_eq!(
            partial_compare(&s("\u{1F600}"), &s("\u{1F600}")),
            Some(Equal)
        );
        assert_eq!(partial_compare(&s(""), &s("\u{FFFD}")), Some(Less));
        assert_eq!(partial_compare(&s("\u{1F600}"), &s("")), Some(Greater));
    }

    #[test]
    fn comparison_operators_use_utf16_order() {
        use crate::semantics::{BinaryOp, binary};
        let (bmp, astral) = (Value::from("\u{FFFD}"), Value::from("\u{1F600}"));
        let cases = [
            (BinaryOp::Less, false),
            (BinaryOp::LessOrEqual, false),
            (BinaryOp::Greater, true),
            (BinaryOp::GreaterOrEqual, true),
        ];
        for (op, expected) in cases {
            assert_eq!(binary(op, &bmp, &astral), Value::Bool(expected), "{op:?}");
        }
    }

    proptest::proptest! {
        #[test]
        fn strings_order_like_their_utf16_code_units(a in string(), b in string()) {
            let expected = a.encode_utf16().cmp(b.encode_utf16());
            proptest::prop_assert_eq!(
                partial_compare(&Value::from(a.as_str()), &Value::from(b.as_str())),
                Some(expected)
            );
        }
    }

    /// Strings dense in the characters where UTF-8 and UTF-16 order differ.
    fn string() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let chars = prop_oneof![
            proptest::char::range('a', 'c'),
            proptest::char::range('\u{D7FE}', '\u{D7FF}'),
            proptest::char::range('\u{E000}', '\u{E001}'),
            proptest::char::range('\u{FFFE}', '\u{FFFF}'),
            proptest::char::range('\u{10000}', '\u{10001}'),
            proptest::char::range('\u{1F600}', '\u{1F601}'),
            Just('\u{10FFFF}'),
            any::<char>(),
        ];
        proptest::collection::vec(chars, 0..12).prop_map(String::from_iter)
    }

    #[test]
    fn booleans_order_false_first() {
        assert_eq!(
            partial_compare(&Value::from(false), &Value::from(true)),
            Some(Less)
        );
        assert_eq!(
            partial_compare(&Value::from(true), &Value::from(true)),
            Some(Equal)
        );
    }

    #[test]
    fn datetimes_compare_as_instants() {
        assert_eq!(
            partial_compare(
                &datetime("2006-01-02T15:04:08Z"),
                &datetime("2006-01-02T15:04:05Z")
            ),
            Some(Greater)
        );
        assert_eq!(
            partial_compare(
                &datetime("2020-01-01T13:00:00+01:00"),
                &datetime("2020-01-01T12:00:00Z")
            ),
            Some(Equal)
        );
    }

    #[test]
    fn everything_else_is_incomparable() {
        let cases = [
            (Value::from(2.0), Value::from("1")),
            (Value::from(1.0), Value::from(true)),
            (Value::Null, Value::Null),
            (Value::from(1.0), Value::Null),
            (Value::from(Vec::new()), Value::from(Vec::new())),
            (Value::object(Object::new()), Value::object(Object::new())),
            (Value::path("a"), Value::path("a")),
            (
                datetime("2020-01-01T12:00:00Z"),
                Value::from("2020-01-01T12:00:00Z"),
            ),
        ];
        for (a, b) in cases {
            assert_eq!(partial_compare(&a, &b), None, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn legacy_strings_collate_lowercase_first() {
        let s = |text: &str| Value::from(text);
        assert_eq!(legacy_compare(&s("a"), &s("A")), Some(Less));
        assert_eq!(legacy_compare(&s("A"), &s("a")), Some(Greater));
        assert_eq!(legacy_compare(&s("aa"), &s("aA")), Some(Less));
        assert_eq!(legacy_compare(&s("B"), &s("a")), Some(Greater));
        assert_eq!(legacy_compare(&s("abc"), &s("string")), Some(Less));
        assert_eq!(legacy_compare(&s("x"), &s("x")), Some(Equal));
    }

    #[test]
    fn legacy_compares_other_types_like_groq_1() {
        assert_eq!(
            legacy_compare(&Value::from(1.0), &Value::from(2.0)),
            Some(Less)
        );
        assert_eq!(legacy_compare(&Value::from(1.0), &Value::Null), None);
        assert_eq!(legacy_compare(&Value::Null, &Value::Null), None);
    }
}

//! Total order, used by `order()`.

use std::cmp::Ordering;

use super::comparison::code_point_compare;
use super::partial_compare;
use crate::value::Value;

/// An `order()` direction: `asc` (the default) or `desc`. One type for the
/// syntax tree, the IR and the pushdown contract ([`crate::OrderKey`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub enum Direction {
    #[default]
    Asc,
    Desc,
}

impl Direction {
    /// `ordering` (ascending) in this direction.
    pub fn apply(self, ordering: Ordering) -> Ordering {
        match self {
            Self::Asc => ordering,
            Self::Desc => ordering.reverse(),
        }
    }

    /// The keyword: `asc` or `desc`.
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// GROQ total comparison (spec §Total comparison).
///
/// Orders by type first (datetime < number < string < boolean < everything
/// else), then by [`partial_compare`] within a type. Values it cannot tell
/// apart (null, arrays, objects, paths) are `Equal`, so a stable sort keeps
/// their input order. This is a total preorder.
pub fn total_compare(a: &Value, b: &Value) -> Ordering {
    type_rank(a)
        .cmp(&type_rank(b))
        .then_with(|| partial_compare(a, b).unwrap_or(Ordering::Equal))
}

/// The total order an `order()` sorts by, chosen at lowering from the GROQ
/// version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OrderRules {
    /// GROQ 1.x: [`total_compare`].
    Modern,
    /// Legacy GROQ: types
    /// rank null < boolean < string < number (datetimes and everything else
    /// after, unverified); strings by code point.
    Legacy,
}

impl OrderRules {
    pub(crate) fn compare(self, a: &Value, b: &Value) -> Ordering {
        match self {
            Self::Modern => total_compare(a, b),
            Self::Legacy => legacy_rank(a)
                .cmp(&legacy_rank(b))
                .then_with(|| code_point_compare(a, b).unwrap_or(Ordering::Equal)),
        }
    }
}

fn legacy_rank(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::String(_) => 2,
        Value::Number(_) => 3,
        Value::DateTime(_) => 4,
        Value::Array(_) | Value::Object(_) | Value::Path(_) => 5,
    }
}

fn type_rank(value: &Value) -> u8 {
    match value {
        Value::DateTime(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Bool(_) => 4,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Equal, Greater, Less};

    use super::{OrderRules, total_compare};
    use crate::value::{DateTime, Object, Value};

    #[test]
    fn orders_types_datetime_number_string_boolean_rest() {
        let instant = DateTime::parse("2020-01-01T00:00:00Z").map_or(Value::Null, Value::from);
        let ascending = [
            instant,
            Value::from(-5.0),
            Value::from(10.0),
            Value::from(""),
            Value::from("a"),
            Value::from(false),
            Value::from(true),
            Value::Null,
        ];
        for (i, a) in ascending.iter().enumerate() {
            for (j, b) in ascending.iter().enumerate() {
                assert_eq!(total_compare(a, b), i.cmp(&j), "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn other_types_are_mutually_equal() {
        let others = [
            Value::Null,
            Value::from(vec![Value::from(1.0)]),
            Value::object(Object::new()),
            Value::path("a"),
        ];
        for a in &others {
            for b in &others {
                assert_eq!(total_compare(a, b), Equal);
            }
            assert_eq!(total_compare(&Value::from(true), a), Less);
            assert_eq!(total_compare(a, &Value::from(1.0)), Greater);
        }
    }

    #[test]
    fn legacy_orders_null_boolean_string_number() {
        let ascending = [
            Value::Null,
            Value::from(false),
            Value::from(true),
            Value::from("Aa"),
            Value::from("aA"),
            Value::from(-4.0),
            Value::from(20.4),
        ];
        for (i, a) in ascending.iter().enumerate() {
            for (j, b) in ascending.iter().enumerate() {
                assert_eq!(
                    OrderRules::Legacy.compare(a, b),
                    i.cmp(&j),
                    "{a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn strings_sort_in_utf16_order() {
        let ascending = [
            "",
            "a",
            "\u{D7FF}",
            "\u{1F600}",
            "\u{1F600}a",
            "\u{E000}",
            "\u{FFFD}",
        ];
        for (i, a) in ascending.iter().enumerate() {
            for (j, b) in ascending.iter().enumerate() {
                let (a, b) = (Value::from(*a), Value::from(*b));
                assert_eq!(total_compare(&a, &b), i.cmp(&j), "{a:?} vs {b:?}");
            }
        }
        let mut values: Vec<Value> = ascending.iter().rev().map(|s| Value::from(*s)).collect();
        values.sort_by(total_compare);
        let expected: Vec<Value> = ascending.iter().map(|s| Value::from(*s)).collect();
        assert_eq!(values, expected);
    }

    #[test]
    fn legacy_strings_keep_code_point_order() {
        let (bmp, astral) = (Value::from("\u{FFFD}"), Value::from("\u{1F600}"));
        assert_eq!(OrderRules::Legacy.compare(&bmp, &astral), Less);
        assert_eq!(OrderRules::Modern.compare(&bmp, &astral), Greater);
    }

    #[test]
    fn sorting_is_stable_for_equal_values() {
        let first = Value::from(vec![Value::from("first")]);
        let second = Value::Null;
        let mut values = vec![
            first.clone(),
            Value::from(2.0),
            second.clone(),
            Value::from(1.0),
        ];
        values.sort_by(total_compare);
        assert_eq!(values, [Value::from(1.0), Value::from(2.0), first, second]);
    }
}

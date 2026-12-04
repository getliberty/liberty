//! Arithmetic, concatenation and merging (`+ - * / % **`, unary `+ -`).
//!
//! Every operator is defined for a fixed set of operand types and yields
//! null for any other combination (null propagation), and for results that
//! are not finite numbers or not representable datetimes.

use crate::value::{DateTime, Value};

/// `left + right`: numbers add, strings and arrays concatenate, objects
/// merge (right wins, keeping the left attribute order), and a datetime plus
/// a number of seconds (either side) is a datetime. Spec §Binary plus ("if
/// left is a number and right is a datetime") and groq-js `operators.ts`
/// both define `number + datetime`.
pub(crate) fn add(left: &Value, right: &Value) -> Value {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => Value::number(a + b),
        (Value::String(a), Value::String(b)) => {
            let mut joined = String::with_capacity(a.len() + b.len());
            joined.push_str(a);
            joined.push_str(b);
            Value::string(joined)
        }
        (Value::Array(a), Value::Array(b)) => {
            Value::Array(a.iter().chain(b.iter()).cloned().collect())
        }
        (Value::Object(a), Value::Object(b)) => {
            let mut merged = (**a).clone();
            merged.extend(b.iter().map(|(name, value)| (name.clone(), value.clone())));
            Value::object(merged)
        }
        (Value::DateTime(instant), Value::Number(seconds))
        | (Value::Number(seconds), Value::DateTime(instant)) => shifted(*instant, *seconds),
        _ => Value::Null,
    }
}

/// `left - right`: numbers subtract, a datetime minus a datetime is their
/// distance in seconds, and a datetime minus a number of seconds is a
/// datetime.
pub(crate) fn subtract(left: &Value, right: &Value) -> Value {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => Value::number(a - b),
        (Value::DateTime(a), Value::DateTime(b)) => Value::number(a.seconds_since(*b)),
        (Value::DateTime(instant), Value::Number(seconds)) => shifted(*instant, -seconds),
        _ => Value::Null,
    }
}

/// Legacy GROQ (`0.1`) `left + right`: two integers add as 64-bit integers that wrap
/// on overflow; a datetime plus a number of seconds is the moved instant
/// as Go prints it (a string, see [`DateTime::go_string`]); everything else
/// is [`add`].
pub(crate) fn legacy_add(left: &Value, right: &Value) -> Value {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => int64(*a, *b, a + b),
        (Value::DateTime(instant), Value::Number(seconds))
        | (Value::Number(seconds), Value::DateTime(instant)) => go_time(*instant, *seconds),
        _ => add(left, right),
    }
}

/// Legacy GROQ (`0.1`) `left - right`: like [`legacy_add`]; a datetime
/// minus a datetime is [`subtract`]'s number of seconds.
pub(crate) fn legacy_subtract(left: &Value, right: &Value) -> Value {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => int64(*a, *b, a - b),
        (Value::DateTime(instant), Value::Number(seconds)) => go_time(*instant, -seconds),
        _ => subtract(left, right),
    }
}

/// 2^63 and 2^64, exactly representable.
const TWO_63: f64 = 9_223_372_036_854_775_808.0;
const TWO_64: f64 = 18_446_744_073_709_551_616.0;

/// `result` of an operation on `a` and `b`, wrapped into the 64-bit
/// integer range when both operands are integers (two's complement, as Go
/// `int64` arithmetic does). Values beyond 2^53 are already rounded by
/// the `f64` they are stored in, so the wrap is exact only up to that.
fn int64(a: f64, b: f64, result: f64) -> Value {
    let integers = a.fract() == 0.0 && b.fract() == 0.0;
    if integers && result >= TWO_63 {
        Value::number(result - TWO_64)
    } else if integers && result < -TWO_63 {
        Value::number(result + TWO_64)
    } else {
        Value::number(result)
    }
}

fn go_time(instant: DateTime, seconds: f64) -> Value {
    instant
        .add_seconds(seconds)
        .map_or(Value::Null, |moved| Value::string(moved.go_string()))
}

/// `left * right` on numbers.
pub(crate) fn multiply(left: &Value, right: &Value) -> Value {
    numeric(left, right, |a, b| a * b)
}

/// `left / right` on numbers; division by zero is null.
pub(crate) fn divide(left: &Value, right: &Value) -> Value {
    numeric(left, right, |a, b| a / b)
}

/// `left % right` on numbers: the remainder with the sign of the dividend,
/// like JavaScript.
pub(crate) fn remainder(left: &Value, right: &Value) -> Value {
    numeric(left, right, |a, b| a % b)
}

/// `left ** right` on numbers.
pub(crate) fn power(left: &Value, right: &Value) -> Value {
    numeric(left, right, f64::powf)
}

/// Unary `-` on a number.
pub(crate) fn negate(value: &Value) -> Value {
    match value {
        Value::Number(n) => Value::number(-n),
        _ => Value::Null,
    }
}

/// Unary `+` on a number.
pub(crate) fn plus(value: &Value) -> Value {
    match value {
        Value::Number(n) => Value::number(*n),
        _ => Value::Null,
    }
}

fn numeric(left: &Value, right: &Value, op: impl FnOnce(f64, f64) -> f64) -> Value {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => Value::number(op(*a, *b)),
        _ => Value::Null,
    }
}

fn shifted(instant: DateTime, seconds: f64) -> Value {
    instant
        .add_seconds(seconds)
        .map_or(Value::Null, Value::DateTime)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        add, divide, legacy_add, legacy_subtract, multiply, negate, plus, power, remainder,
        subtract,
    };
    use crate::value::{DateTime, Value};

    fn v(json: serde_json::Value) -> Value {
        Value::from(json)
    }

    fn datetime(text: &str) -> Value {
        DateTime::parse(text).map_or(Value::Null, Value::from)
    }

    #[test]
    fn adds_numbers_strings_arrays_and_objects() {
        assert_eq!(add(&v(json!(1)), &v(json!(2))), v(json!(3)));
        assert_eq!(
            add(&v(json!(0.1)), &v(json!(0.2))),
            v(json!(0.300_000_000_000_000_04))
        );
        assert_eq!(add(&v(json!("ab")), &v(json!("cd"))), v(json!("abcd")));
        assert_eq!(add(&v(json!([1, 2])), &v(json!([3]))), v(json!([1, 2, 3])));
        assert_eq!(add(&v(json!([])), &v(json!([]))), v(json!([])));
        let merged = add(&v(json!({"a": 1, "b": 2})), &v(json!({"c": 3, "a": 4})));
        assert_eq!(merged.to_json(), json!({"a": 4, "b": 2, "c": 3}));
        let keys: Vec<String> = merged
            .as_object()
            .map_or_else(Vec::new, |o| o.keys().map(ToString::to_string).collect());
        assert_eq!(keys, ["a", "b", "c"]);
    }

    #[test]
    fn mismatched_operands_propagate_null() {
        let mismatched = [
            (json!(1), json!("1")),
            (json!("a"), json!(1)),
            (json!(1), json!(null)),
            (json!(null), json!(null)),
            (json!([1]), json!({"a": 1})),
            (json!(true), json!(true)),
            (json!([1]), json!("a")),
        ];
        for (a, b) in mismatched {
            assert_eq!(add(&v(a.clone()), &v(b.clone())), Value::Null, "{a} + {b}");
            assert_eq!(
                subtract(&v(a.clone()), &v(b.clone())),
                Value::Null,
                "{a} - {b}"
            );
            assert_eq!(
                multiply(&v(a.clone()), &v(b.clone())),
                Value::Null,
                "{a} * {b}"
            );
            assert_eq!(
                divide(&v(a.clone()), &v(b.clone())),
                Value::Null,
                "{a} / {b}"
            );
            assert_eq!(
                remainder(&v(a.clone()), &v(b.clone())),
                Value::Null,
                "{a} % {b}"
            );
            assert_eq!(
                power(&v(a.clone()), &v(b.clone())),
                Value::Null,
                "{a} ** {b}"
            );
        }
        assert_eq!(subtract(&v(json!("ab")), &v(json!("b"))), Value::Null);
        assert_eq!(multiply(&v(json!("ab")), &v(json!(2))), Value::Null);
    }

    #[test]
    fn exact_integer_powers_match_javascript() {
        // Expected texts are JavaScript's `String(a ** b)` (node 22).
        for (base, exponent, expected) in [
            (3.0, 20.0, "3486784401"),
            (10.0, 21.0, "1e+21"),
            (2.0, 53.0, "9007199254740992"),
            (7.0, 23.0, "27368747340080914000"),
            (2.0, 0.5, "1.4142135623730951"),
            (10.0, -7.0, "1e-7"),
        ] {
            let result = power(&Value::Number(base), &Value::Number(exponent));
            let text = result
                .as_number()
                .map(|n| liberty_value::NumberText::new().string(n).to_owned());
            assert_eq!(text.as_deref(), Some(expected), "{base} ** {exponent}");
        }
    }

    #[test]
    fn numeric_operators_follow_ieee_754() {
        assert_eq!(subtract(&v(json!(3)), &v(json!(5))), v(json!(-2)));
        assert_eq!(multiply(&v(json!(3)), &v(json!(1.5))), v(json!(4.5)));
        assert_eq!(divide(&v(json!(1)), &v(json!(4))), v(json!(0.25)));
        assert_eq!(remainder(&v(json!(7)), &v(json!(3))), v(json!(1)));
        assert_eq!(remainder(&v(json!(-7)), &v(json!(3))), v(json!(-1)));
        assert_eq!(remainder(&v(json!(5.5)), &v(json!(2))), v(json!(1.5)));
        assert_eq!(power(&v(json!(2)), &v(json!(10))), v(json!(1024)));
        assert_eq!(power(&v(json!(4)), &v(json!(0.5))), v(json!(2)));
        assert_eq!(power(&v(json!(2)), &v(json!(-1))), v(json!(0.5)));
    }

    #[test]
    fn non_finite_results_are_null() {
        assert_eq!(divide(&v(json!(1)), &v(json!(0))), Value::Null);
        assert_eq!(divide(&v(json!(0)), &v(json!(0))), Value::Null);
        assert_eq!(remainder(&v(json!(1)), &v(json!(0))), Value::Null);
        assert_eq!(power(&v(json!(-8)), &v(json!(0.5))), Value::Null);
        assert_eq!(power(&v(json!(10)), &v(json!(400))), Value::Null);
        assert_eq!(multiply(&v(json!(1e300)), &v(json!(1e300))), Value::Null);
        assert_eq!(add(&v(json!(1.7e308)), &v(json!(1.7e308))), Value::Null);
    }

    #[test]
    fn datetimes_shift_by_seconds() {
        let base = datetime("2006-01-02T15:04:08Z");
        assert_eq!(add(&base, &v(json!(1))), datetime("2006-01-02T15:04:09Z"));
        assert_eq!(add(&v(json!(1)), &base), datetime("2006-01-02T15:04:09Z"));
        assert_eq!(add(&base, &v(json!(0))), base);
        assert_eq!(
            subtract(&base, &v(json!(1))),
            datetime("2006-01-02T15:04:07Z")
        );
        assert_eq!(
            subtract(&base, &v(json!(-0.5))),
            datetime("2006-01-02T15:04:08.5Z")
        );
        assert_eq!(add(&base, &v(json!(1e300))), Value::Null);
        assert_eq!(subtract(&v(json!(1)), &base), Value::Null);
        assert_eq!(add(&base, &base), Value::Null);
    }

    #[test]
    fn datetime_differences_are_seconds() {
        let a = datetime("2006-01-02T15:04:08Z");
        let b = datetime("2006-01-02T15:04:07Z");
        assert_eq!(subtract(&a, &b), v(json!(1)));
        assert_eq!(subtract(&b, &a), v(json!(-1)));
        assert_eq!(subtract(&a, &a), v(json!(0)));
    }

    #[test]
    fn unary_operators_only_accept_numbers() {
        assert_eq!(negate(&v(json!(2))), v(json!(-2)));
        assert_eq!(plus(&v(json!(2))), v(json!(2)));
        assert_eq!(negate(&v(json!("2"))), Value::Null);
        assert_eq!(plus(&v(json!(null))), Value::Null);
        assert_eq!(negate(&v(json!([1]))), Value::Null);
    }

    #[test]
    fn legacy_integers_wrap_like_int64() {
        let max = Value::from(9_223_372_036_854_775_807.0);
        assert_eq!(
            legacy_add(&max, &Value::from(1.0)),
            Value::from(-9_223_372_036_854_775_808.0)
        );
        assert_eq!(
            legacy_add(&Value::from(1.5), &Value::from(2.0)),
            Value::from(3.5)
        );
        assert_eq!(
            legacy_subtract(
                &Value::from(-9_223_372_036_854_775_808.0),
                &Value::from(1.0)
            ),
            Value::from(-9_223_372_036_854_775_808.0),
            "f64 rounding keeps the sum at -2^63, inside the range"
        );
        assert_eq!(
            legacy_add(&Value::from("a"), &Value::from("b")),
            Value::from("ab")
        );
    }

    #[test]
    fn legacy_datetime_arithmetic_is_go_text() {
        let instant = DateTime::parse("2006-01-02T15:04:08Z").map_or(Value::Null, Value::from);
        assert_eq!(
            legacy_add(&Value::from(1.0), &instant),
            Value::from("2006-01-02 15:04:09 +0000 UTC")
        );
        assert_eq!(
            legacy_subtract(&instant, &Value::from(1.0)),
            Value::from("2006-01-02 15:04:07 +0000 UTC")
        );
        assert_eq!(legacy_subtract(&instant, &instant), Value::from(0.0));
    }
}

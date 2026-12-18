//! JSON equality the way the suite defines it: numbers compare as `f64`.

use serde_json::Value;

/// Whether `expected` and `actual` are the same JSON value.
///
/// Numbers are compared as `f64` with exact equality (so `1` equals `1.0`);
/// arrays are ordered; objects ignore key order.
pub(super) fn json_equal(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| json_equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| json_equal(a, b)))
        }
        _ => expected == actual,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::json_equal;

    #[test]
    fn integers_equal_floats_of_the_same_value() {
        assert!(json_equal(&json!(1), &json!(1.0)));
        assert!(!json_equal(&json!(1), &json!(1.5)));
    }

    #[test]
    fn nested_numbers_use_float_comparison() {
        assert!(json_equal(&json!({"a": [1, 2]}), &json!({"a": [1.0, 2.0]})));
    }

    #[test]
    fn object_key_order_is_ignored_but_array_order_is_not() {
        assert!(json_equal(
            &json!({"a": 1, "b": 2}),
            &json!({"b": 2, "a": 1})
        ));
        assert!(!json_equal(&json!([1, 2]), &json!([2, 1])));
    }

    #[test]
    fn differing_types_are_unequal() {
        assert!(!json_equal(&json!(null), &json!(false)));
        assert!(!json_equal(&json!("1"), &json!(1)));
    }
}

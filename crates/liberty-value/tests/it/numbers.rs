//! Number text: `JSON.stringify` output for every kind of double.

use liberty_value::{JsFormatter, NumberText, Value};
use serde::Serialize as _;

/// `(number, what JSON.stringify writes)`, from running `JSON.stringify` in
/// Node 24.0.
const CASES: &[(f64, &str)] = &[
    (0.0, "0"),
    (-0.0, "0"),
    (1.0, "1"),
    (-1.0, "-1"),
    (100.0, "100"),
    (1.5, "1.5"),
    (-1.5, "-1.5"),
    (0.1, "0.1"),
    (0.1 + 0.2, "0.30000000000000004"),
    (9_007_199_254_740_991.0, "9007199254740991"),
    (9_007_199_254_740_992.0, "9007199254740992"),
    (1_152_921_504_606_846_976.0, "1152921504606847000"),
    (1e20, "100000000000000000000"),
    (1e21, "1e+21"),
    (123_456_789_012_345_680_000.0, "123456789012345680000"),
    (1e-6, "0.000001"),
    (1e-7, "1e-7"),
    (-2.5e-8, "-2.5e-8"),
    (1.23e-18, "1.23e-18"),
    (5e-324, "5e-324"),
    (f64::MAX, "1.7976931348623157e+308"),
    (f64::MIN, "-1.7976931348623157e+308"),
    (f64::NAN, "null"),
    (f64::INFINITY, "null"),
    (f64::NEG_INFINITY, "null"),
];

#[test]
fn writes_numbers_as_json_stringify_does() {
    for &(n, expected) in CASES {
        assert_eq!(Value::Number(n).to_json_string(), expected, "{n:e}");
    }
}

#[test]
fn writes_the_same_numbers_through_serde_with_the_js_formatter() {
    for &(n, expected) in CASES {
        let mut out = Vec::new();
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, JsFormatter);
        Value::Number(n).serialize(&mut serializer).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), expected, "{n:e}");
    }
}

#[test]
fn number_text_writes_json_and_string_forms_from_one_reused_buffer() {
    let mut text = NumberText::new();
    for &(n, expected) in CASES {
        assert_eq!(text.json(n), expected, "{n:e}");
        if n.is_finite() {
            // `String(n)` and `JSON.stringify(n)` agree on finite numbers.
            assert_eq!(text.string(n), expected, "{n:e}");
        }
    }
}

#[test]
fn writes_safe_integers_without_a_fraction_through_plain_serde_json() {
    let value = crate::parse("[3, -0, 9007199254740991, 2.5]");
    assert_eq!(
        serde_json::to_string(&value).unwrap(),
        "[3,0,9007199254740991,2.5]"
    );
}

#[test]
fn rewrites_parsed_number_text_as_javascript_would() {
    let cases = [
        ("1E21", "1e+21"),
        ("1.0", "1"),
        ("-0.0", "0"),
        ("0.0000001", "1e-7"),
        ("100e-2", "1"),
        ("9007199254740993", "9007199254740992"),
        ("1.7976931348623157e308", "1.7976931348623157e+308"),
        ("0.1e1", "1"),
    ];
    for (text, expected) in cases {
        assert_eq!(crate::parse(text).to_json_string(), expected, "{text}");
    }
}

#[test]
fn rejects_numbers_beyond_the_double_range() {
    // `JSON.parse` makes these Infinity; serde_json refuses them. An accepted
    // difference.
    assert!("1e400".parse::<Value>().is_err());
}
